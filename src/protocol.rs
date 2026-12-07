/// USB vendor ID used by all CPS-Digital devices
pub const VID: u16 = 0x1A2C;

/// RT500 Digital/RT500 Digital ARGB/RT400 Digital
pub const PIDS: [u16; 3] = [0x444D, 0x4185, 0x4887];

/// HID report ID used by every CPS-Digital feature report
pub const REPORT_ID: u8 = 0x07;

/// Full feature report length on the wire, including the report ID
/// Sends `0x41` (65) to HID
pub const REPORT_LEN: usize = 65;

/// Length returned by `HIDIOCGFEATURE` on hidraw
/// Reading 65 bytes fails with `EINVAL`/`Value too large for defined data type`
pub const FEATURE_READ_LEN: usize = 64;

/// Vendor defined usage page/usage driver filters
pub const USAGE_PAGE: u16 = 0xFF01;
pub const USAGE: u16 = 0x0001;

/// Sub commands (second byte of the 65-byte report)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SubCommand {
    /// display mode/init slot 1 (`0x0107`)
    Init1 = 0x01,
    /// display mode/init slot 2 (`0x0207`)
    Init2 = 0x02,
    /// display mode/init slot 3 (`0x0307`)
    Init3 = 0x03,
    /// display mode/init slot 4 (`0x0407`)
    Init4 = 0x04,
    /// live temperature (`0xFF07`)
    Temp = 0xFF,
}

/// The 7 seg display only handles 0-199
pub fn clamp_temp(temp_c: i32) -> u8 {
    temp_c.clamp(0, 199) as u8
}

/// Digit order
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DigitOrder {
    #[default]
    HundredsTensOnes,
    OnesTensHundreds,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TempPacketOptions {
    pub digit_order: DigitOrder,
    pub prefix: u8,
}

impl Default for TempPacketOptions {
    fn default() -> Self {
        Self {
            digit_order: DigitOrder::default(),
            prefix: 0xFF,
        }
    }
}

/// Build the live-temperature packet
#[allow(dead_code)]
pub fn build_temp_packet(temp_c: i32) -> [u8; REPORT_LEN] {
    build_temp_packet_with_options(temp_c, TempPacketOptions::default())
}

/// Build the four `07 01`..`07 04` init packets
pub fn build_init_packets() -> [[u8; REPORT_LEN]; 4] {
    let mut p1 = [0u8; REPORT_LEN];
    let mut p2 = [0u8; REPORT_LEN];
    let mut p3 = [0u8; REPORT_LEN];
    let mut p4 = [0u8; REPORT_LEN];
    p1[0] = REPORT_ID;
    p1[1] = SubCommand::Init1 as u8;
    p1[7] = 0x01;
    p2[0] = REPORT_ID;
    p2[1] = SubCommand::Init2 as u8;
    p2[7] = 0x01;
    p3[0] = REPORT_ID;
    p3[1] = SubCommand::Init3 as u8;
    // [7] stays 0x00
    p4[0] = REPORT_ID;
    p4[1] = SubCommand::Init4 as u8;
    // [7] stays 0x00
    [p1, p2, p3, p4]
}

pub fn build_temp_packet_with_options(temp_c: i32, opts: TempPacketOptions) -> [u8; REPORT_LEN] {
    let t = clamp_temp(temp_c);
    let ones = t % 10;
    let tens = (t / 10) % 10;
    let hundreds = t / 100;
    let mut buf = [0u8; REPORT_LEN];
    buf[0] = REPORT_ID;
    buf[1] = SubCommand::Temp as u8;
    buf[2] = opts.prefix;
    match opts.digit_order {
        DigitOrder::OnesTensHundreds => {
            buf[3] = ones;
            buf[4] = tens;
            buf[5] = hundreds;
        }
        DigitOrder::HundredsTensOnes => {
            buf[3] = hundreds;
            buf[4] = tens;
            buf[5] = ones;
        }
    }
    buf
}

/// Parse a hex string into bytes for `raw` mode
pub fn parse_hex(s: &str) -> Result<Vec<u8>, String> {
    let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    let hex = clean.strip_prefix("0x").unwrap_or(&clean);
    if !hex.len().is_multiple_of(2) {
        return Err("hex string must have an even number of digits".into());
    }
    (0..hex.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&hex[i..i + 2], 16)
                .map_err(|e| format!("invalid hex at byte {}: {e}", i / 2))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_packet_matches_layout() {
        // 45 C -> hundreds=0, tens=4, ones=5
        let p = build_temp_packet(45);
        assert_eq!(p.len(), REPORT_LEN);
        assert_eq!(&p[0..6], &[0x07, 0xFF, 0xFF, 0, 4, 5]);
        assert!(p[6..].iter().all(|&b| b == 0));
    }

    #[test]
    fn temp_packet_44_blanks_leading_zero() {
        // 00 04 04 displays "44"
        let p = build_temp_packet(44);
        assert_eq!(&p[0..6], &[0x07, 0xFF, 0xFF, 0, 4, 4]);
    }

    #[test]
    fn temp_packet_order() {
        let p = build_temp_packet_with_options(
            45,
            TempPacketOptions {
                digit_order: DigitOrder::OnesTensHundreds,
                prefix: 0xFF,
            },
        );
        assert_eq!(&p[0..6], &[0x07, 0xFF, 0xFF, 5, 4, 0]);
    }

    #[test]
    fn temp_packet_hundreds() {
        let p = build_temp_packet(123);
        assert_eq!(&p[0..6], &[0x07, 0xFF, 0xFF, 1, 2, 3]);
    }

    #[test]
    fn temp_clamped() {
        assert_eq!(build_temp_packet(-5)[3..6], [0, 0, 0]);
        assert_eq!(build_temp_packet(999)[3..6], [1, 9, 9]);
    }

    #[test]
    fn init_headers() {
        let [p1, p2, p3, p4] = build_init_packets();
        assert_eq!(&p1[0..2], &[0x07, 0x01]);
        assert_eq!(&p2[0..2], &[0x07, 0x02]);
        assert_eq!(&p3[0..2], &[0x07, 0x03]);
        assert_eq!(&p4[0..2], &[0x07, 0x04]);
    }

    #[test]
    fn hex_parser() {
        assert_eq!(parse_hex("07 FF ff 05").unwrap(), vec![7, 255, 255, 5]);
        assert!(parse_hex("0").is_err());
    }
}
