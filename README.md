# pccooler-rt500-digital for Linux

Linux userspace driver for the **PCCooler RT500 Digital** CPU air cooler with the top-mounted digital temperature display. A small Rust CLI + daemon that talks USB HID directly from Linux

## Install

```sh
cargo build --release
sudo install -m755 target/release/pccooler-rt500 /usr/local/bin/
sudo cp 99-pccooler-rt500.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules && sudo udevadm trigger
# optional daemon:
sudo cp pccooler-rt500.service /etc/systemd/system/
sudo systemctl enable --now pccooler-rt500.service
```

No kernel module. No DKMS. Needs read/write on the matching `/dev/hidrawN` (udev rule above or run as root).

## Use

```sh
# 1. Is the 9-pin cable seen?
pccooler-rt500 list
# 2. Which CPU sensor will be used?
pccooler-rt500 sensors
# 3. One-shot test (no sensor needed):
sudo pccooler-rt500 temp --test 45
# 4. Live (init + one send):
sudo pccooler-rt500 temp
# 5. Daemon (init once, then every 2 s):
sudo pccooler-rt500 daemon --interval 2
#    Temp packets only, skip the init sequence:
sudo pccooler-rt500 daemon --interval 2 --no-init
#    Re-send the init sequence every 4 min (some panels blank/stop
#    answering after ~10 min without an init refresh):
sudo pccooler-rt500 daemon --interval 2 --reinit-every 240
# Fahrenheit display:
sudo pccooler-rt500 daemon --fahrenheit
# Only for a firmware whose digits render in the opposite order:
sudo pccooler-rt500 daemon --digit-order ones-tens
# Low-level experimentation:
sudo pccooler-rt500 raw "07 ff ff 05 04 00"
sudo pccooler-rt500 probe   # HIDIOCGFEATURE for report 07
# Full diagnostic: every hidraw node, report descriptor + HID uevent
sudo pccooler-rt500 diag
sudo pccooler-rt500 diag --device /dev/hidraw9
```

`--device /dev/hidrawN` overrides auto-detect (useful with several `1A2C` devices). Auto-detect prefers the interface that advertises the `Usage Page 0xFF01/Usage 0x0001` vendor collection and warns if it had to fall back to a keyboard interface. The CPS controller sometimes reuses a "USB Gaming Keyboard" descriptor, so a `1A2C:444D` entry in `list` is not automatically a keyboard.

## Verifying without hardware

`cargo test` covers packet layout, clamping, both digit orders, init headers, HID descriptor filtering, and hwmon picking (11 tests, all offline). `cargo clippy -- -D warnings` are clean. On a machine without the cooler, `list` correctly reports “no CPS-Digital devices found” and `sensors` still shows _hwmon_ (e.g. `k10temp Tctl` picked on AMD, `coretemp Package id 0` on Intel).

## Troubleshooting

- `Permission denied` on `/dev/hidraw*`: install the udev rule or use sudo
- Wrong digits (e.g. 54 shown as 45): the default is the RT500 order (`hundreds-tens-ones`). Reverse is available through `--digit-order ones-tens`
- Shows **°F** when you want **°C** (or vice versa): toggle `--fahrenheit`
- `HIDIOCSFEATURE: Protocol error (os error 71)` after the display has been running for ~10 minutes: the panel stopped answering on its USB interface (or re-enumerated under a new `/dev/hidrawN`). The daemon reopens the device automatically and re-sends the init sequence. If it happens repeatedly, add `--reinit-every 240` and install the updated udev rule (it sets `power/control=on` for the cooler to disable USB autosuspend)
- Display shows `440°` instead of `44°`: that was the default digit order (no clue about this). Rhe current build sends `hundreds-tens-ones` and the panel blanks the leading zero. For a reverse-order use `--digit-order ones-tens`. To identify _Celsius_ vs _Fahrenheit_, compare with `pccooler-rt500 sensors` (`46 °C` = `115 °F`)
- Display legitimately needs three digits (`100°` and above): the panel blanks only leading zeros, so `100°`-`199°` still show three digits
- Multiple `1A2C` devices: use `--device` to pin the cooler. Run `sudo pccooler-rt500 diag` and look for the node whose descriptor contains `06 01 FF 09 01` (the `0xFF01/0x0001` vendor collection). If the `1A2C:444D` entry says `vendor_usage_ff01=false` or `keyboard=true`, it is the keyboard like interface, not the display link
- Only one `1A2C:444D` device and it is your actual keyboard: unplug the cooler's 9-pin cable and run `lsusb -d 1a2c:444d` again. If the device stays, the cooler is not enumerating (cable/header/power), check `dmesg` when plugging it back in and try the other internal header and a rear USB-A port with a 9-pin-to-USB-A adapter

## Layout

- `src/protocol.rs` - packet builders + unit tests
- `src/hid.rs` - hidraw enumeration, `0xFF01/0x0001` descriptor check `HIDIOCSFEATURE`/`HIDIOCGFEATURE` wrappers
- `src/hwmon.rs` - `hwmon` CPU sensor picking (prefers `coretemp`/`k10temp` package sensors)
- `src/main.rs` - `clap` CLI (`list/sensors/init/temp/daemon/raw/probe`)
- `99-pccooler-rt500.rules` - udev permissions for the three PIDs
- `pccooler-rt500.service` - systemd daemon example

## License

MIT OR Apache-2.0. Not affiliated with PCCooler / CPS / Shenzhen Fluence Technology. USB IDs belong to their owners.

