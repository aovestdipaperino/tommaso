//! Human-friendly formatting of byte counts and ages.

use std::time::{Duration, SystemTime};

/// Formats a byte count using binary units, e.g. `217.3 GiB`.
#[must_use]
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// Formats how long ago `when` was, e.g. `3d`, `5mo`, `2y`.
#[must_use]
pub fn age(when: SystemTime) -> String {
    let secs = SystemTime::now()
        .duration_since(when)
        .unwrap_or(Duration::ZERO)
        .as_secs();
    let days = secs / 86_400;
    match days {
        0 => "today".to_owned(),
        1..=59 => format!("{days}d"),
        60..=729 => format!("{}mo", days / 30),
        _ => format!("{}y", days / 365),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_units() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(1023), "1023 B");
        assert_eq!(bytes(1024), "1.0 KiB");
        assert_eq!(bytes(217 * 1024 * 1024 * 1024), "217.0 GiB");
    }

    #[test]
    fn age_buckets() {
        let now = SystemTime::now();
        assert_eq!(age(now), "today");
        assert_eq!(age(now - Duration::from_hours(24 * 10)), "10d");
        assert_eq!(age(now - Duration::from_hours(24 * 100)), "3mo");
        assert_eq!(age(now - Duration::from_hours(24 * 800)), "2y");
    }
}
