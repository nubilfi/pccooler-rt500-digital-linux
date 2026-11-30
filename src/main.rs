//! `pccooler-rt500` is a Linux userspace driver for PCCooler RT500 Digital
//!
//! Quick start:
//!
//! ```sh
//! # list matching HID devices (needs read access to /dev/hidraw*)
//! pccooler-rt500 list
//! # show CPU sensor + send one 45 C test packet
//! pccooler-rt500 temp --test 45
//! # live daemon (CPU temp every 2 s)
//! sudo pccooler-rt500 daemon --interval 2
//! ```

mod hid;
mod hwmon;
mod protocol;

use std::{
    fs,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};

use protocol::{DigitOrder, REPORT_LEN, TempPacketOptions};

#[derive(Parser)]
#[command(
    name = "pccooler-rt500",
    version,
    about = "Linux driver for PCCooler RT500 Digital (CPS-Digital)"
)]
struct Cli {
    /// hidraw node to (default: auto-detect first match)
    #[arg(long, global = true)]
    device: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List matching USB HID devices (VID 1A2C, PIDs 444D/4185/4887)
    List,
    /// List hwmon temperature inputs and the auto-picked CPU sensor
    Sensors,
    /// Send the 07 01..07 04 init sequence
    Init,
    /// Send one live-temperature packet (default: read CPU sensor)
    Temp(TempArgs),
    /// Run the temperature daemon (init once, then temp loop)
    Daemon(DaemonArgs),
    /// Send a raw hex feature report (for reverse-engineering)
    Raw(RawArgs),
    /// Read one 07 feature report back (HIDIOCGFEATURE)
    Probe,
    /// Dump HID identity + report descriptor (diagnose keyboard/cooler mixups)
    Diag,
}

#[derive(Parser)]
struct RawArgs {
    /// Hex bytes like "07 ff ff 05 04 00", short inputs are
    /// zero-padded to 65 bytes, long inputs are rejected
    hex: String,
}

#[derive(Clone, Copy, ValueEnum)]
enum DigitArg {
    /// `[3]=hundreds,[4]=tens,[5]=ones`
    #[value(name = "hundreds-tens")]
    HundredsTens,
    /// `[3]=ones,[4]=tens,[5]=hundreds` (alternate)
    #[value(name = "ones-tens")]
    OnesTens,
}

#[derive(Parser)]
struct TempArgs {
    /// Use this temperature instead of reading hwmon
    #[arg(long)]
    test: Option<i32>,
    /// Display Fahrenheit
    #[arg(long)]
    fahrenheit: bool,
    /// Digit order inside the 07 FF packet (default: hundreds-tens)
    #[arg(long, value_enum, default_value = "hundreds-tens")]
    digit_order: DigitArg,
    /// Skip the 07 01..07 04 init sequence first
    #[arg(long, default_value_t = false)]
    no_init: bool,
}

#[derive(Parser)]
struct DaemonArgs {
    #[arg(long, default_value_t = 2)]
    interval: u64,
    #[arg(long)]
    fahrenheit: bool,
    #[arg(long, value_enum, default_value = "hundreds-tens")]
    digit_order: DigitArg,
    /// Skip the 07 01..07 04 init sequence (temp packets only)
    #[arg(long, default_value_t = false)]
    no_init: bool,
    /// Re-send the init sequence every N seconds (0 = only at startup)
    /// The panel firmware appears to blank/stop responding after ~10 min
    /// without an init refresh on some units
    #[arg(long, default_value_t = 0)]
    reinit_every: u64,
    /// Run once and exit (for systemd testing)
    #[arg(long, default_value_t = false)]
    once: bool,
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.cmd {
        Cmd::List => cmd_list(),
        Cmd::Sensors => cmd_sensors(),
        Cmd::Init => {
            let mut dev = open_selected(cli.device.as_deref())?;
            cmd_init(&mut dev)
        }
        Cmd::Temp(a) => cmd_temp(cli.device.as_deref(), a),
        Cmd::Daemon(a) => cmd_daemon(cli.device.as_deref(), a),
        Cmd::Raw(a) => cmd_raw(cli.device.as_deref(), a),
        Cmd::Probe => cmd_probe(cli.device.as_deref()),
        Cmd::Diag => cmd_diag(cli.device.as_deref()),
    }
}

/// Score a candidate for auto-selection, an interface that advertises it must
/// always win over a keyboard/mouse interface that happens to share the same VID/PID
fn usage_score(d: &hid::FoundDevice) -> u8 {
    match d.vendor_usage {
        Some(true) => 2,
        Some(false) => 1,
        None => 0,
    }
}

fn best_match(found: &[hid::FoundDevice]) -> &hid::FoundDevice {
    let mut best = &found[0];
    let mut best_score = usage_score(best);

    for d in &found[1..] {
        let score = usage_score(d);
        if score > best_score {
            best = d;
            best_score = score;
        }
    }

    best
}

fn open_selected(override_: Option<&Path>) -> Result<hidraw::Device> {
    Ok(open_selected_path(override_)?.1)
}

/// Like [`open_selected`], but also returns the node path so the daemon can report/reopen it after a USB reset
fn open_selected_path(override_: Option<&Path>) -> Result<(PathBuf, hidraw::Device)> {
    if let Some(p) = override_ {
        let dev = hid::open(p)?;
        return Ok((p.to_path_buf(), dev));
    }

    let found = hid::enumerate()?;

    if found.is_empty() {
        anyhow::bail!(
            "no CPS-Digital device found (VID 1A2C, PIDs 444D/4185/4887).\n\
             Is the cooler 9-pin USB cable connected? Try `list` with sudo\n\
             or install 99-pccooler-rt500.rules."
        );
    }

    let chosen = best_match(&found);

    if found.len() > 1 {
        eprintln!("note: multiple matches, using {}", chosen.hidraw.display());

        for d in &found {
            eprintln!(
                "  {} {} {:04X}:{:04X} vendor_usage={:?} keyboard={} {}",
                if std::ptr::eq(d, chosen) { "->" } else { "  " },
                d.hidraw.display(),
                d.vid,
                d.pid,
                d.vendor_usage,
                d.keyboard_usage,
                d.name
            );
        }
    } else {
        println!("using {} ({})", chosen.hidraw.display(), chosen.name);
    }

    if chosen.vendor_usage != Some(true) {
        eprintln!(
            "warning: {} does not advertise the 0xFF01/0x0001 vendor.",
            chosen.hidraw.display()
        );

        if chosen.keyboard_usage {
            anyhow::bail!(
                "refusing to auto-select a keyboard interface ({}).\n\
                 If that node really is the cooler, pass --device {}.",
                chosen.hidraw.display(),
                chosen.hidraw.display()
            );
        }
    }

    let dev = hid::open(&chosen.hidraw)?;
    Ok((chosen.hidraw.clone(), dev))
}

fn cmd_list() -> Result<()> {
    let devs = hid::enumerate()?;

    if devs.is_empty() {
        println!("no CPS-Digital devices found.");
        println!("hint: check the 9-pin USB cable, then `sudo pccooler-rt500 list`.");
        return Ok(());
    }

    for d in devs {
        println!(
            "{}  {:04X}:{:04X}  name={:?}  phys={:?}  vendor_usage_ff01={:?}  keyboard={}",
            d.hidraw.display(),
            d.vid,
            d.pid,
            d.name,
            d.phys,
            d.vendor_usage,
            d.keyboard_usage
        );
    }
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn print_diag(d: &hid::FoundDevice, descriptor: &[u8]) {
    println!(
        "{}  {:04X}:{:04X}  name={:?}",
        d.hidraw.display(),
        d.vid,
        d.pid,
        d.name
    );

    println!("  phys: {}", d.phys);
    println!("  vendor_usage_ff01: {:?}", d.vendor_usage);
    println!("  keyboard_usage: {}", d.keyboard_usage);

    if let Some(name) = d.hidraw.file_name().and_then(|n| n.to_str()) {
        let uevent = format!("/sys/class/hidraw/{name}/device/uevent");

        if let Ok(text) = fs::read_to_string(&uevent) {
            for line in text.lines() {
                println!("  {line}");
            }
        }
    }

    println!("  report descriptor ({} bytes):", descriptor.len());

    for chunk in descriptor.chunks(16) {
        println!("    {}", hex(chunk));
    }
}

fn cmd_diag(dev_path: Option<&Path>) -> Result<()> {
    if let Some(p) = dev_path {
        let (d, descriptor) = hid::inspect_any(p)?;
        print_diag(&d, &descriptor);
        return Ok(());
    }

    let nodes = hid::nodes()?;

    if nodes.is_empty() {
        println!("no /dev/hidraw* nodes found.");
        return Ok(());
    }

    for (i, node) in nodes.iter().enumerate() {
        if i > 0 {
            println!();
        }
        match hid::inspect_any(node) {
            Ok((d, descriptor)) => print_diag(&d, &descriptor),
            Err(e) => eprintln!("warning: cannot inspect {}: {e:#}", node.display()),
        }
    }
    Ok(())
}

fn cmd_sensors() -> Result<()> {
    let inputs = hwmon::list_inputs();

    if inputs.is_empty() {
        println!("no hwmon temp inputs found.");
        return Ok(());
    }

    let picked = hwmon::pick_cpu_input(&inputs);

    for t in &inputs {
        let mark = if Some(&t.path) == picked.as_ref().map(|p| &p.path) {
            "  <-- picked"
        } else {
            ""
        };

        let val = hwmon::read_input(&t.path)
            .map(|v| format!("{v} C"))
            .unwrap_or("?".into());

        println!("{} [{}] {:?} = {val}{mark}", t.hwmon, t.chip, t.label);
    }

    Ok(())
}

fn cmd_init(dev: &mut hidraw::Device) -> Result<()> {
    for (i, pkt) in protocol::build_init_packets().iter().enumerate() {
        hid::send_feature_report(dev, pkt)
            .with_context(|| format!("init packet {} failed", i + 1))?;

        println!("sent init 07 {:02X}", pkt[1]);

        thread::sleep(Duration::from_millis(50));
    }

    Ok(())
}

fn temp_options(fahrenheit: bool, order: DigitArg) -> (TempPacketOptions, bool) {
    let opts = TempPacketOptions {
        digit_order: match order {
            DigitArg::OnesTens => DigitOrder::OnesTensHundreds,
            DigitArg::HundredsTens => DigitOrder::HundredsTensOnes,
        },
        prefix: 0xFF,
    };

    (opts, fahrenheit)
}

fn resolve_temp(test: Option<i32>, fahrenheit: bool) -> Result<i32> {
    if let Some(t) = test {
        return Ok(if fahrenheit {
            (t as f32 * 1.8 + 32.0) as i32
        } else {
            t
        });
    }

    let (sensor, c) = hwmon::read_cpu_temp()?;

    println!(
        "sensor {} [{}] {:?} = {c} C",
        sensor.hwmon, sensor.chip, sensor.label
    );

    Ok(if fahrenheit {
        (c as f32 * 1.8 + 32.0) as i32
    } else {
        c
    })
}

fn cmd_temp(dev_path: Option<&std::path::Path>, a: TempArgs) -> Result<()> {
    let mut dev = open_selected(dev_path)?;

    if !a.no_init {
        cmd_init(&mut dev)?;
    }

    let (opts, _) = temp_options(a.fahrenheit, a.digit_order);

    // resolve_temp already converted, so clamp here via builder
    let raw = resolve_temp(a.test, false)?;
    let display = match (a.test, a.fahrenheit) {
        (Some(t), true) => t,
        // NOTE: modify this formula to correct the fahrenheit output
        (_, true) => (raw as f32 * 1.8 + 32.0) as i32,
        (_, false) => raw,
    };
    let pkt = protocol::build_temp_packet_with_options(display, opts);

    hid::send_feature_report(&mut dev, &pkt)?;

    println!("sent temp packet: {:02X?}", &pkt[0..8]);
    Ok(())
}

fn cmd_daemon(dev_path: Option<&std::path::Path>, a: DaemonArgs) -> Result<()> {
    let override_path = dev_path.map(Path::to_path_buf);
    let (opts, _) = temp_options(a.fahrenheit, a.digit_order);
    let mut session: Option<(PathBuf, hidraw::Device)> = None;
    let mut connect_failures = 0u32;
    let mut send_failures = 0u32;
    let mut last_init = Instant::now();

    loop {
        if session.is_none() {
            match open_selected_path(override_path.as_deref()) {
                Ok((path, mut dev)) => {
                    if !a.no_init
                        && let Err(e) = cmd_init(&mut dev)
                    {
                        eprintln!("init failed: {e:#}, retrying");
                        connect_failures += 1;
                        if a.once {
                            break;
                        }
                        thread::sleep(Duration::from_secs(2));
                        continue;
                    }

                    println!("connected to {}", path.display());

                    session = Some((path, dev));
                    connect_failures = 0;
                    send_failures = 0;
                    last_init = Instant::now();
                }
                Err(e) => {
                    connect_failures += 1;

                    if connect_failures <= 3 || connect_failures.is_multiple_of(30) {
                        eprintln!("waiting for device: {e:#}");
                    }
                    if a.once {
                        break;
                    }

                    thread::sleep(Duration::from_secs(2));
                    continue;
                }
            }
        }

        if !a.no_init
            && a.reinit_every > 0
            && last_init.elapsed() >= Duration::from_secs(a.reinit_every)
        {
            let init_result = match session.as_mut() {
                Some((_, dev)) => cmd_init(dev),
                None => Ok(()),
            };

            match init_result {
                Ok(()) => last_init = Instant::now(),
                Err(e) => {
                    eprintln!("periodic init failed: {e:#}, reconnecting");
                    session = None;
                    continue;
                }
            }
        }

        match hwmon::read_cpu_temp() {
            Ok((sensor, c)) => {
                let display = if a.fahrenheit {
                    (c as f32 * 1.8 + 32.0) as i32
                } else {
                    c
                };

                let pkt = protocol::build_temp_packet_with_options(display, opts);

                let send_result = match session.as_mut() {
                    Some((_, dev)) => hid::send_feature_report(dev, &pkt),
                    None => Ok(()),
                };

                match send_result {
                    Ok(()) => {
                        if send_failures > 0 {
                            let path = session
                                .as_ref()
                                .map(|(p, _)| p.display().to_string())
                                .unwrap_or_default();

                            eprintln!("recovered on {path}");
                            send_failures = 0;
                        }
                        println!(
                            "{} C ({} {}) -> {:02X?}",
                            c,
                            sensor.chip,
                            sensor.path,
                            &pkt[0..8]
                        );
                    }
                    Err(e) => {
                        send_failures += 1;

                        if send_failures == 1 {
                            eprintln!("send failed: {e:#}, reopening device");
                        }
                        session = None;
                        if a.once {
                            break;
                        }

                        thread::sleep(Duration::from_secs(1));
                        continue;
                    }
                }
            }
            Err(e) => eprintln!("temp read failed: {e:#}"),
        }

        if a.once {
            break;
        }
        thread::sleep(Duration::from_secs(a.interval.max(1)));
    }
    Ok(())
}

fn cmd_raw(dev_path: Option<&std::path::Path>, a: RawArgs) -> Result<()> {
    let bytes = protocol::parse_hex(&a.hex).map_err(|e| anyhow::anyhow!(e))?;

    if bytes.is_empty() || bytes.len() > REPORT_LEN {
        anyhow::bail!("need 1..={REPORT_LEN} bytes, got {}", bytes.len());
    }

    let mut report = [0u8; REPORT_LEN];
    report[..bytes.len()].copy_from_slice(&bytes);

    // hidraw requires the first byte to be the report ID, if it fewer than 65 bytes, keep the first byte as-is
    let mut dev = open_selected(dev_path)?;

    hid::send_feature_report(&mut dev, &report)?;

    println!(
        "sent {:02X?} (padded to {REPORT_LEN})",
        &report[..bytes.len().clamp(8, REPORT_LEN)]
    );
    Ok(())
}

fn cmd_probe(dev_path: Option<&std::path::Path>) -> Result<()> {
    let mut dev = open_selected(dev_path)?;
    let out = hid::get_feature_report(&mut dev, protocol::REPORT_ID)?;

    println!("feature report 07: {:02X?}", &out[..16]);
    println!("full {} bytes: {:02X?}", out.len(), &out[..]);
    Ok(())
}
