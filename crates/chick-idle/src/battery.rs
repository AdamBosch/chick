//! Whether the machine runs on battery.

use std::fs;
use std::path::Path;

pub fn on_battery() -> bool {
    check(Path::new("/sys/class/power_supply"))
}

/// True if a battery of the machine itself is there, and no charger is.
fn check(directory: &Path) -> bool {
    let mut has_battery = false;
    for supply in fs::read_dir(directory).into_iter().flatten().flatten() {
        let read = |name: &str| fs::read_to_string(supply.path().join(name)).unwrap_or_default();
        // The batteries of mice, headphones and so on.
        if read("scope").trim() == "Device" {
            continue;
        }
        if read("type").trim() == "Battery" {
            has_battery = true;
        } else if matches!(read("online").trim(), "1" | "2") {
            return false;
        }
    }
    has_battery
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on_battery(test: &str, supplies: &[&[(&str, &str)]]) -> bool {
        let name = format!("chick-idle-battery-{test}-{}", std::process::id());
        let directory = std::env::temp_dir().join(name);
        for (index, files) in supplies.iter().enumerate() {
            let supply = directory.join(index.to_string());
            fs::create_dir_all(&supply).unwrap();
            for (name, value) in *files {
                fs::write(supply.join(name), format!("{value}\n")).unwrap();
            }
        }
        let result = check(&directory);
        let _ = fs::remove_dir_all(&directory);
        result
    }

    #[test]
    fn a_charger_or_no_battery_means_no() {
        let battery = &[("type", "Battery")][..];
        let unplugged = &[("type", "Mains"), ("online", "0")][..];
        let plugged = &[("type", "USB"), ("online", "1")][..];
        let mouse = &[("type", "Battery"), ("scope", "Device")][..];
        assert!(on_battery("unplugged", &[battery, unplugged, mouse]));
        assert!(!on_battery("plugged", &[battery, unplugged, plugged]));
        assert!(!on_battery("desktop", &[mouse]));
        assert!(!on_battery("nothing", &[]));
    }
}
