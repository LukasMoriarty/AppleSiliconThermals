//! Reads the macsmc_hwmon sysfs tree with the same semantics as helper.sh, so the `get` JSON
//! is interchangeable with it. Attribute values follow `$(cat file)`: only trailing newlines
//! are stripped, and a value that is not a plain unsigned integer falls back to a default.

use std::fs;
use std::path::{Path, PathBuf};

/// Defaults helper.sh uses when a fan attribute is missing or malformed.
pub const DEFAULT_MIN: u64 = 1199;
pub const DEFAULT_MAX: u64 = 7199;

pub struct Paths {
    pub hwmon_root: PathBuf,
    pub sys_root: PathBuf,
}

impl Paths {
    /// The `AST_*` variables relocate the sysfs and device-tree roots for tests.
    pub fn from_env() -> Self {
        let var = |name: &str, default: &str| {
            std::env::var_os(name).map_or_else(|| PathBuf::from(default), PathBuf::from)
        };
        Self {
            hwmon_root: var("AST_HWMON_ROOT", "/sys/class/hwmon"),
            sys_root: var("AST_SYS_ROOT", "/"),
        }
    }

    pub fn fan_control_enabled(&self) -> bool {
        let param = self
            .sys_root
            .join("sys/module/macsmc_hwmon/parameters/fan_control");
        crate::broker::installed() && matches!(text(&param).as_deref(), Some("Y" | "1"))
    }

    pub fn device_tree(&self, node: &str) -> PathBuf {
        self.sys_root.join("proc/device-tree").join(node)
    }

    pub fn firmware_model(&self) -> PathBuf {
        self.sys_root.join("sys/firmware/devicetree/base/model")
    }
}

/// File contents as `$(cat file)` would give them, or `None` if unreadable.
pub fn text(path: &Path) -> Option<String> {
    let raw = fs::read(path).ok()?;
    Some(
        String::from_utf8_lossy(&raw)
            .trim_end_matches('\n')
            .to_string(),
    )
}

fn unsigned(path: &Path, default: u64) -> u64 {
    text(path)
        .filter(|value| !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

/// First `hwmon*` directory (in glob order) with a line equal to `macsmc_hwmon` in its name file.
pub fn find_macsmc(paths: &Paths) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(&paths.hwmon_root)
        .ok()?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|dir| {
            dir.file_name()
                .is_some_and(|name| name.as_encoded_bytes().starts_with(b"hwmon"))
        })
        .collect();
    dirs.sort();
    dirs.into_iter().find(|dir| {
        text(&dir.join("name")).is_some_and(|name| name.lines().any(|line| line == "macsmc_hwmon"))
    })
}

pub struct Fan {
    pub index: u64,
    pub label: String,
    pub rpm: u64,
    pub min: u64,
    pub max: u64,
    pub target: u64,
}

/// Every `fan<N>_input` in file-name order, like helper.sh's glob (fan10 sorts before fan2). Each fan keeps its own hardware limits.
pub fn fans(dir: &Path) -> Vec<Fan> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut inputs: Vec<(String, String)> = entries
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            let digits = name.strip_prefix("fan")?.strip_suffix("_input")?;
            let digits = digits.to_string();
            digits
                .bytes()
                .all(|b| b.is_ascii_digit())
                .then_some((name, digits))
        })
        .collect();
    inputs.sort();
    inputs
        .into_iter()
        .map(|(_, index)| {
            let attr = |name: &str| dir.join(format!("fan{index}_{name}"));
            let label_path = attr("label");
            let label = if label_path.is_file() {
                // helper.sh deletes NUL, quote and backslash instead of escaping them.
                text(&label_path).map_or_else(
                    || format!("Fan {index}"),
                    |raw| {
                        raw.chars()
                            .filter(|c| !matches!(c, '\0' | '"' | '\\'))
                            .collect()
                    },
                )
            } else {
                format!("Fan {index}")
            };
            Fan {
                index: index.parse().unwrap_or(0),
                label,
                rpm: unsigned(&attr("input"), 0),
                min: unsigned(&attr("min"), DEFAULT_MIN),
                max: unsigned(&attr("max"), DEFAULT_MAX),
                target: unsigned(&attr("target"), 0),
            }
        })
        .collect()
}

/// The sensors the widget shows, in degrees Celsius rounded to one decimal.
#[derive(Default)]
pub struct Sensors {
    pub nand: Option<f64>,
    pub battery: Option<f64>,
    pub regulator: Option<f64>,
    pub wifi: Option<f64>,
}

pub fn round1(value: f64) -> f64 {
    format!("{value:.1}").parse().unwrap_or(value)
}

/// Walks `temp1_label`, `temp2_label`, ... and stops at the first gap, like helper.sh. When
/// several labels fall in one category the last wins.
pub fn sensors(dir: &Path) -> Sensors {
    let mut found = Sensors::default();
    for index in 1.. {
        let label_path = dir.join(format!("temp{index}_label"));
        if !label_path.is_file() {
            break;
        }
        let label = text(&label_path).unwrap_or_default();
        let milli = text(&dir.join(format!("temp{index}_input")))
            .and_then(|value| value.trim().parse::<f64>().ok().filter(|v| v.is_finite()))
            .unwrap_or(0.0);
        let celsius = Some(round1(milli / 1000.0));
        if label.contains("NAND") {
            found.nand = celsius;
        } else if label.contains("Battery") {
            found.battery = celsius;
        } else if label.contains("Regulator") {
            found.regulator = celsius;
        } else if label.contains("WiFi") || label.contains("BT") {
            found.wifi = celsius;
        }
    }
    found
}

/// Total system power in watts, or `None` when the tree has no `power1_input`.
pub fn power_watts(dir: &Path) -> Option<f64> {
    let path = dir.join("power1_input");
    path.is_file().then(|| {
        let micro = text(&path)
            .and_then(|value| value.trim().parse::<f64>().ok().filter(|v| v.is_finite()))
            .unwrap_or(0.0);
        micro / 1_000_000.0
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A two-fan tree whose fans have different ranges, as on a 14" M1 Pro.
    pub fn fake_tree(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("ast-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let files = [
            ("hwmon0/name", "other\n"),
            ("hwmon0/fan1_input", "9\n"),
            ("hwmon3/name", "macsmc_hwmon\n"),
            ("hwmon3/fan1_input", "2100\n"),
            ("hwmon3/fan1_min", "1199\n"),
            ("hwmon3/fan1_max", "5798\n"),
            ("hwmon3/fan1_target", "0\n"),
            ("hwmon3/fan1_label", "Left \"fan\"\n"),
            ("hwmon3/fan2_input", "2300\n"),
            ("hwmon3/fan2_min", "1199\n"),
            ("hwmon3/fan2_max", "6241\n"),
            ("hwmon3/fan2_target", "3000\n"),
            ("hwmon3/temp1_label", "NAND Flash Temperature\n"),
            ("hwmon3/temp1_input", "44864\n"),
            ("hwmon3/temp2_label", "Charge Regulator Temp\n"),
            ("hwmon3/temp2_input", "46093\n"),
            ("hwmon3/temp4_label", "Battery Temperature\n"),
            ("hwmon3/temp4_input", "50000\n"),
            ("hwmon3/power1_input", "16615781\n"),
        ];
        for (path, contents) in files {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }
        root
    }

    fn paths(root: &Path) -> Paths {
        Paths {
            hwmon_root: root.to_path_buf(),
            sys_root: root.to_path_buf(),
        }
    }

    #[test]
    fn keeps_each_fans_own_range() {
        let root = fake_tree("fans");
        let dir = find_macsmc(&paths(&root)).unwrap();
        assert!(dir.ends_with("hwmon3"));
        let fans = fans(&dir);
        let got: Vec<_> = fans
            .iter()
            .map(|f| (f.index, f.min, f.max, f.target))
            .collect();
        assert_eq!(got, [(1, 1199, 5798, 0), (2, 1199, 6241, 3000)]);
        assert_eq!(fans[0].label, "Left fan");
        assert_eq!(fans[1].label, "Fan 2");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn malformed_attributes_fall_back_to_defaults() {
        let root = fake_tree("defaults");
        let dir = root.join("hwmon3");
        fs::write(dir.join("fan1_min"), "abc\n").unwrap();
        fs::remove_file(dir.join("fan1_max")).unwrap();
        fs::write(dir.join("fan1_target"), "-5\n").unwrap();
        let fan = &fans(&dir)[0];
        assert_eq!((fan.min, fan.max, fan.target), (1199, 7199, 0));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sensors_stop_at_the_first_gap() {
        let root = fake_tree("sensors");
        let found = sensors(&root.join("hwmon3"));
        assert_eq!(found.nand, Some(44.9));
        assert_eq!(found.regulator, Some(46.1));
        // temp3 is missing, so temp4 (battery) is never reached.
        assert_eq!(found.battery, None);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn missing_hwmon_root_means_no_device() {
        let paths = Paths {
            hwmon_root: PathBuf::from("/nonexistent/ast-hwmon"),
            sys_root: PathBuf::from("/nonexistent"),
        };
        assert!(find_macsmc(&paths).is_none());
        assert!(!paths.fan_control_enabled());
    }
}
