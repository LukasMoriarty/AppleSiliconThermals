mod broker;
mod hwmon;
mod json;

use std::process::ExitCode;

use hwmon::{DEFAULT_MAX, DEFAULT_MIN, Paths};
use json::Object;

const USAGE: &str = "Usage: apple-silicon-thermals [get | set <rpm|auto>]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        [] | ["get", ..] => {
            println!("{}", get(&Paths::from_env()));
            ExitCode::SUCCESS
        }
        ["set"] => set("auto"),
        ["set", target, ..] => set(target),
        _ => {
            eprintln!("{USAGE}");
            ExitCode::FAILURE
        }
    }
}

/// Same check as helper.sh and the sudoers rule: `auto` or a 4-digit RPM from 1000 to 7999.
fn valid_target(target: &str) -> bool {
    target == "auto"
        || matches!(target.as_bytes(), [b'1'..=b'7', rest @ ..] if rest.len() == 3 && rest.iter().all(u8::is_ascii_digit))
}

/// Writes go through the root broker via sudo; the broker clamps the RPM to each fan's range.
fn set(target: &str) -> ExitCode {
    if !valid_target(target) {
        eprintln!("Error: Invalid target '{target}'. Specify a 4-digit RPM or 'auto'.");
        return ExitCode::FAILURE;
    }
    if !broker::installed() {
        eprintln!(
            "Error: Root broker {} is not installed. Run the one-time system setup from README.",
            broker::PATH
        );
        return ExitCode::FAILURE;
    }
    match broker::run(target) {
        Ok(0) => ExitCode::SUCCESS,
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(err) => {
            eprintln!("Error: failed to run sudo: {err}");
            ExitCode::FAILURE
        }
    }
}

fn is_apple_silicon(paths: &Paths, has_macsmc: bool) -> bool {
    has_macsmc
        || std::fs::read(paths.device_tree("compatible"))
            .is_ok_and(|raw| raw.windows(6).any(|window| window == b"apple,"))
        || std::fs::read(paths.device_tree("model")).is_ok_and(|raw| {
            raw.split(|&b| b == b'\n')
                .any(|line| line.starts_with(b"Apple"))
        })
}

/// The model string, read as helper.sh does: NULs dropped, surrounding whitespace trimmed.
fn device_model(paths: &Paths) -> String {
    [paths.device_tree("model"), paths.firmware_model()]
        .iter()
        .find(|path| path.is_file())
        .and_then(|path| std::fs::read(path).ok())
        .map_or_else(
            || "Apple Silicon Mac".to_string(),
            |raw| {
                let text = String::from_utf8_lossy(&raw).replace('\0', "");
                text.trim().to_string()
            },
        )
}

/// The same JSON helper.sh prints, so the widget can use either backend.
fn get(paths: &Paths) -> String {
    let dir = hwmon::find_macsmc(paths);
    if !is_apple_silicon(paths, dir.is_some()) {
        return Object::default()
            .raw("is_apple_silicon", false)
            .raw("has_fan", false)
            .raw("fan_count", 0)
            .str("error", "unsupported_hardware")
            .str("device_model", "Non-Apple Hardware")
            .to_string();
    }
    let model = device_model(paths);
    let Some(dir) = dir else {
        return Object::default()
            .raw("is_apple_silicon", true)
            .raw("has_fan", false)
            .raw("fan_count", 0)
            .str("error", "macsmc_hwmon_missing")
            .str("device_model", &model)
            .to_string();
    };

    let fans = hwmon::fans(&dir);
    // Aggregates across fans: highest RPM and target, widest min..max range. Each fan keeps
    // its own limits in `fans`, since they can differ (14" M1 Pro: 5798 and 6241 RPM).
    let fan_rpm = fans.iter().map(|fan| fan.rpm).max().unwrap_or(0);
    let fan_target = fans.iter().map(|fan| fan.target).max().unwrap_or(0);
    // helper.sh treats a minimum of 0 as "not set yet", so a later fan replaces it.
    let fan_min = if fans.is_empty() {
        DEFAULT_MIN
    } else {
        fans.iter().fold(0, |lowest, fan| {
            if lowest == 0 || fan.min < lowest {
                fan.min
            } else {
                lowest
            }
        })
    };
    let fan_max = fans.iter().map(|fan| fan.max).max().unwrap_or(DEFAULT_MAX);
    let fans_json = json::array(fans.iter().map(|fan| {
        Object::default()
            .raw("index", fan.index)
            .str("label", &fan.label)
            .raw("rpm", fan.rpm)
            .raw("min", fan.min)
            .raw("max", fan.max)
            .raw("target", fan.target)
            .to_string()
    }));

    let found = hwmon::sensors(&dir);
    // helper.sh prints a bare 0 for a sensor it did not find and one decimal otherwise.
    let celsius = |value: Option<f64>| value.map_or_else(|| "0".to_string(), |v| format!("{v:.1}"));
    // Missing sensors count as 0, so all-negative readings give 0.0 as in helper.sh.
    let max_temp = [found.battery, found.regulator, found.wifi]
        .into_iter()
        .fold(found.nand.unwrap_or(0.0), |max, value| {
            let value = value.unwrap_or(0.0);
            if value > max { value } else { max }
        });
    let power =
        hwmon::power_watts(&dir).map_or_else(|| "0".to_string(), |watts| format!("{watts:.2}"));

    Object::default()
        .raw("is_apple_silicon", true)
        .raw("has_fan", !fans.is_empty())
        .raw("fan_count", fans.len())
        .raw("fan_rpm", fan_rpm)
        .raw("fan_min", fan_min)
        .raw("fan_max", fan_max)
        .raw("fan_target", fan_target)
        .raw("fans", fans_json)
        .raw("fan_control_enabled", paths.fan_control_enabled())
        .raw("manual_mode", fan_target > 0)
        .raw("max_temp", format!("{max_temp:.1}"))
        .raw("power_watts", power)
        .str("device_model", &model)
        .raw(
            "sensors",
            Object::default()
                .raw("nand", celsius(found.nand))
                .raw("battery", celsius(found.battery))
                .raw("regulator", celsius(found.regulator))
                .raw("wifi", celsius(found.wifi)),
        )
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hwmon::tests::fake_tree;

    #[test]
    fn two_fans_with_different_ranges_keep_per_fan_bounds() {
        let root = fake_tree("get");
        let paths = Paths {
            hwmon_root: root.clone(),
            sys_root: root.clone(),
        };
        let out = get(&paths);
        assert!(out.contains(
            r#""fan_rpm":2300,"fan_min":1199,"fan_max":6241,"fan_target":3000,"fans":[{"index":1,"label":"Left fan","rpm":2100,"min":1199,"max":5798,"target":0},{"index":2,"label":"Fan 2","rpm":2300,"min":1199,"max":6241,"target":3000}]"#
        ), "{out}");
        assert!(
            out.contains(r#""manual_mode":true,"max_temp":46.1,"power_watts":16.62"#),
            "{out}"
        );
        assert!(
            out.contains(r#""sensors":{"nand":44.9,"battery":0,"regulator":46.1,"wifi":0}"#),
            "{out}"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn target_matches_the_sudoers_pattern() {
        for good in ["auto", "1000", "1199", "7999", "4000"] {
            assert!(valid_target(good), "{good}");
        }
        for bad in [
            "", "0", "999", "8000", "12345", "4e03", "-4000", "Auto", "auto ", "1 99",
        ] {
            assert!(!valid_target(bad), "{bad}");
        }
    }

    #[test]
    fn no_hwmon_and_no_device_tree_is_unsupported_hardware() {
        let paths = Paths {
            hwmon_root: "/nonexistent/hwmon".into(),
            sys_root: "/nonexistent".into(),
        };
        assert_eq!(
            get(&paths),
            r#"{"is_apple_silicon":false,"has_fan":false,"fan_count":0,"error":"unsupported_hardware","device_model":"Non-Apple Hardware"}"#
        );
    }
}
