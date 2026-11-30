//! CPU temperature reading via Linux `hwmon`
//!
//! On Linux the same data lives in
//! `/sys/class/hwmon/hwmonN/{name,temp*_input,temp*_label}`

use std::{fs, path::Path};

use anyhow::Result;

/// One temperature input found under `/sys/class/hwmon`
#[derive(Debug, Clone)]
pub struct TempInput {
    pub hwmon: String,
    pub chip: String,
    pub label: String,
    pub path: String,
}

/// List all `temp*_input` nodes with best-effort chip/label names
pub fn list_inputs() -> Vec<TempInput> {
    let mut out = Vec::new();

    let Ok(dir) = fs::read_dir("/sys/class/hwmon") else {
        return out;
    };

    for entry in dir.flatten() {
        let hwmon = entry.path();
        let chip = fs::read_to_string(hwmon.join("name"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();

        let Ok(files) = fs::read_dir(&hwmon) else {
            continue;
        };

        for f in files.flatten() {
            let name = f.file_name().to_string_lossy().into_owned();

            if !name.starts_with("temp") || !name.ends_with("_input") {
                continue;
            }

            let stem = name.trim_end_matches("_input");
            let label_path = hwmon.join(format!("{stem}_label"));
            let label = fs::read_to_string(&label_path)
                .map(|s| s.trim().to_string())
                .unwrap_or_default();

            out.push(TempInput {
                hwmon: hwmon
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                chip: chip.clone(),
                label,
                path: f.path().to_string_lossy().into_owned(),
            });
        }
    }

    out.sort_by_key(|a| (a.hwmon.clone(), a.path.clone()));
    out
}

/// Read one `temp*_input` (millidegrees Celsius) as whole degrees
pub fn read_input(path: &str) -> Result<i32> {
    let raw = fs::read_to_string(Path::new(path))?;
    let milli: i32 = raw.trim().parse()?;

    Ok(milli.div_euclid(1000))
}

/// Pick the most plausible CPU package sensor, preference for
/// `CPU`/`CPU Package`/`Tctl` over motherboard/GPU
///
/// Priority:
/// 1. chips `coretemp`, `k10temp`, `zenpower`, `k8temp`, `via-cputemp`
///    with label containing `package`, `tctl`, `tdie`, or any label
///    when the chip only exposes one input
/// 2. any input whose label mentions `cpu` or `package`
/// 3. the first available input
pub fn pick_cpu_input(inputs: &[TempInput]) -> Option<TempInput> {
    const CPU_CHIPS: [&str; 5] = ["coretemp", "k10temp", "zenpower", "k8temp", "via-cputemp"];

    for chip in CPU_CHIPS {
        let mut candidates: Vec<&TempInput> = inputs
            .iter()
            .filter(|t| t.chip.eq_ignore_ascii_case(chip))
            .collect();

        if candidates.is_empty() {
            continue;
        }

        candidates.sort_by(|a, b| a.path.cmp(&b.path));

        for target in ["package", "tctl", "tdie", "cpu"] {
            if let Some(t) = candidates
                .iter()
                .find(|t| t.label.to_ascii_lowercase().contains(target))
            {
                return Some((*t).clone());
            }
        }

        // single input chips (e.g. some k10temp), take the first
        if let Some(t) = candidates.first() {
            return Some((*t).clone());
        }
    }

    if let Some(t) = inputs.iter().find(|t| {
        let label = t.label.to_ascii_lowercase();

        label.contains("cpu") || label.contains("package")
    }) {
        return Some(t.clone());
    }

    inputs.first().cloned()
}

/// pick CPU sensor and read it
pub fn read_cpu_temp() -> Result<(TempInput, i32)> {
    let inputs = list_inputs();
    let picked = pick_cpu_input(&inputs)
        .ok_or_else(|| anyhow::anyhow!("no hwmon temp inputs found under /sys/class/hwmon"))?;

    let temp = read_input(&picked.path)?;

    Ok((picked, temp))
}

#[cfg(test)]
mod test {
    use super::{TempInput, pick_cpu_input};

    #[test]
    fn picks_package_over_core() {
        let inputs = vec![
            TempInput {
                hwmon: "hwmon0".into(),
                chip: "coretemp".into(),
                label: "Core 0".into(),
                path: "/sys/class/hwmon/hwmon0/temp2_input".into(),
            },
            TempInput {
                hwmon: "hwmon0".into(),
                chip: "coretemp".into(),
                label: "Package id 0".into(),
                path: "/sys/class/hwmon/hwmon0/temp1_input".into(),
            },
        ];

        assert_eq!(pick_cpu_input(&inputs).unwrap().label, "Package id 0");
    }
}
