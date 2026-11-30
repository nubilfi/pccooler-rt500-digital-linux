//! Linux HID enumeration + feature-report I/O for CPS-Digital devices
//!
//! Opening `/dev/hidrawN` and issuing `HIDIOCSFEATURE`, the `hidraw` crate wraps `ioctl`

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use hidraw::Device;

use crate::protocol::{FEATURE_READ_LEN, PIDS, REPORT_LEN, USAGE, USAGE_PAGE, VID};

#[derive(Debug, Clone)]
pub struct FoundDevice {
    /// example: `/dev/hidraw2`
    pub hidraw: PathBuf,
    pub vid: u16,
    pub pid: u16,
    pub name: String,
    pub phys: String,
    /// true when the HID report contains `0xFF01`, `None` means the
    /// descriptor could not be read (permission/short read)
    pub vendor_usage: Option<bool>,
    /// true when this interface declares a "Generic Desktop Keyboard"
    /// (NOTE: no idea why it shows as `keyboard`)
    /// usage (`Usage Page 0x01`, `Usage 0x06`), useful to tell the
    /// cooler's vendor interface apart from a real keyboard that
    /// happens to share VID/PID
    pub keyboard_usage: bool,
}

/// All `/dev/hidraw*` nodes, sorted
pub fn nodes() -> Result<Vec<PathBuf>> {
    let mut nodes: Vec<PathBuf> = fs::read_dir("/dev")
        .context("cannot list /dev")?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.starts_with("hidraw"))
                .unwrap_or(false)
        })
        .collect();

    nodes.sort();
    Ok(nodes)
}

/// Enumerate `/dev/hidraw*` and keep entries matching `VID_1A2C&PID_{444D,4185,4887}`
pub fn enumerate() -> Result<Vec<FoundDevice>> {
    let mut out = Vec::new();

    for node in nodes()? {
        match inspect(&node) {
            Ok(Some(dev)) => out.push(dev),
            Ok(None) => {}
            Err(e) => {
                // permission errors are common without udev rules, report them verbosely but keep scanning
                eprintln!("warning: cannot inspect {}: {e:#}", node.display());
            }
        }
    }

    Ok(out)
}

fn inspect(path: &Path) -> Result<Option<FoundDevice>> {
    let (found, _) = inspect_any(path)?;

    if found.vid != VID || !PIDS.contains(&found.pid) {
        return Ok(None);
    }

    Ok(Some(found))
}

/// Open any `/dev/hidrawN` and report its identity + the full report descriptor, without filtering on VID/PID
/// Used by `diag`
pub fn inspect_any(path: &Path) -> Result<(FoundDevice, Vec<u8>)> {
    let mut dev = Device::open(path).with_context(|| format!("open {}", path.display()))?;
    let info = dev.get_raw_info().context("HIDIOCGRAWINFO")?;
    let vid = info.vendor() as u16;
    let pid = info.product() as u16;
    let name = dev.get_raw_name().unwrap_or_default();
    let phys = dev.get_physical_address().unwrap_or_default();

    let (vendor_usage, keyboard_usage, descriptor) = match dev.get_report_descriptor() {
        Ok(desc) => {
            let u = scan_descriptor(&desc);

            (Some(u.vendor), u.keyboard, desc)
        }
        Err(_) => (None, false, Vec::new()),
    };

    let found = FoundDevice {
        hidraw: path.to_path_buf(),
        vid,
        pid,
        name,
        phys,
        vendor_usage,
        keyboard_usage,
    };

    Ok((found, descriptor))
}

/// Usage pages/usages that matter when telling the CPS-Digital vendor interface apart from
/// a real keyboard/mouse sharing the same VID/PID
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DescriptorUsage {
    /// `Usage Page 0xFF01`, `Usage 0x0001`
    pub vendor: bool,
    /// Generic Desktop Keyboard (`0x01/0x06`)
    pub keyboard: bool,
    /// Generic Desktop Mouse (`0x01/0x02`)
    pub mouse: bool,
    /// Consumer Control (`0x0C/0x01`)
    pub consumer: bool,
}

/// Minimal HID report descriptor scan
///
/// encodings handled:
/// - `0x06 xx xx` / `0x05 xx` (usage page),
/// - `0x09 xx` / `0x0A xx xx` (usage),
/// - `0xFE` long items,
/// - every other item is skipped using its low 2bit size code
pub fn scan_descriptor(desc: &[u8]) -> DescriptorUsage {
    let mut out = DescriptorUsage::default();
    let mut page: Option<u16> = None;
    let mut i = 0;

    while i < desc.len() {
        let b = desc[i];

        match b {
            // Usage Page (2 byte data)
            0x06 if i + 2 < desc.len() => {
                page = Some(u16::from_le_bytes([desc[i + 1], desc[i + 2]]));
                i += 3;
            }
            // Usage Page (1 byte data)
            0x05 if i + 1 < desc.len() => {
                page = Some(desc[i + 1] as u16);
                i += 2;
            }
            // Usage (1-byte)
            0x09 if i + 1 < desc.len() => {
                record_usage(page, desc[i + 1] as u16, &mut out);
                i += 2;
            }
            // Usage (2-byte)
            0x0A if i + 2 < desc.len() => {
                record_usage(
                    page,
                    u16::from_le_bytes([desc[i + 1], desc[i + 2]]),
                    &mut out,
                );
                i += 3;
            }
            // Long item: 0xFE, data...
            0xFE if i + 2 < desc.len() => {
                i += 3 + desc[i + 1] as usize;
            }
            _ => {
                // Skip this item, low 2 bits encode payload length
                // (0,1,2,4 -> 0,1,2,4 bytes, 3 is reserved -> 4)
                let len = match b & 0x03 {
                    0 => 0,
                    1 => 1,
                    2 => 2,
                    _ => 4,
                };

                i += 1 + len;
            }
        }
    }

    out
}

fn record_usage(page: Option<u16>, usage: u16, out: &mut DescriptorUsage) {
    match (page, usage) {
        (Some(USAGE_PAGE), USAGE) => out.vendor = true,
        (Some(0x0001), 0x0006) => out.keyboard = true,
        (Some(0x0001), 0x0002) => out.mouse = true,
        (Some(0x000C), 0x0001) => out.consumer = true,
        _ => {}
    }
}

/// Open a specific hidraw node for feature report I/O
pub fn open(path: &Path) -> Result<Device> {
    Device::open(path).with_context(|| format!("open {}", path.display()))
}

/// Send one 65 byte feature report `HIDIOCSFEATURE`
pub fn send_feature_report(dev: &mut Device, report: &[u8; REPORT_LEN]) -> Result<()> {
    dev.send_feature_report(report).context("HIDIOCSFEATURE")?;
    Ok(())
}

/// Read one feature report for `report_id` = `HIDIOCGFEATURE`
///
/// The report descriptor declares 63 feature bytes, with the leading report ID that is 64 bytes
/// on the wire for hidraw, asking for 65 makes the kernel return `EINVAL`/`Value too large for defined data type`
pub fn get_feature_report(dev: &mut Device, report_id: u8) -> Result<[u8; FEATURE_READ_LEN]> {
    let out: [u8; FEATURE_READ_LEN] = dev
        .get_feature_report(report_id)
        .context("HIDIOCGFEATURE")?;

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{DescriptorUsage, scan_descriptor};

    #[test]
    fn detects_ff01_0001() {
        // minimal descriptor: Usage Page (FF01), Usage (01), Collection (Application), End Collection
        let desc = [0x06, 0x01, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0xC0];
        let u = scan_descriptor(&desc);

        assert_eq!(
            u,
            DescriptorUsage {
                vendor: true,
                ..Default::default()
            }
        );
    }

    #[test]
    fn rejects_other_pages() {
        let desc = [0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0xC0]; // Generic Desktop/Mouse
        let u = scan_descriptor(&desc);

        assert!(!u.vendor);
        assert!(u.mouse);
    }

    #[test]
    fn detects_keyboard_and_vendor_on_same_interface() {
        // Keyboard collection followed by a vendor collection
        let desc = [
            0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0xC0, // Generic Desktop/Keyboard
            0x06, 0x01, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0xC0, // FF01/01
        ];
        let u = scan_descriptor(&desc);

        assert!(u.keyboard);
        assert!(u.vendor);
    }
}
