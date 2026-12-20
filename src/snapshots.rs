//! Time Machine local snapshots via `tmutil`.

use std::io;
use std::process::Command;

/// Parses `tmutil listlocalsnapshots` output into snapshot dates.
///
/// Lines look like `com.apple.TimeMachine.2026-09-10-044749.local`; the
/// returned strings are the `2026-09-10-044749` part, which is what
/// `deletelocalsnapshots` expects.
#[must_use]
pub fn parse(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|l| {
            l.trim()
                .strip_prefix("com.apple.TimeMachine.")
                .and_then(|s| s.strip_suffix(".local"))
                .map(str::to_owned)
        })
        .collect()
}

/// Lists local snapshot dates of the root volume.
///
/// # Errors
/// Returns the I/O error if `tmutil` cannot be run.
pub fn list() -> io::Result<Vec<String>> {
    let out = Command::new("tmutil")
        .args(["listlocalsnapshots", "/"])
        .output()?;
    parse_result(&out)
}

fn parse_result(out: &std::process::Output) -> io::Result<Vec<String>> {
    if !out.status.success() {
        return Err(io::Error::other(format!(
            "tmutil list failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(parse(&String::from_utf8_lossy(&out.stdout)))
}

/// Deletes the given snapshots with `sudo tmutil deletelocalsnapshots`.
///
/// Runs interactively so `sudo` can ask for a password. The caller must
/// have restored the terminal to cooked mode first.
///
/// # Errors
/// Returns the first I/O or non-zero-exit failure.
pub fn delete(dates: &[String], dry_run: bool) -> io::Result<()> {
    for d in dates {
        println!("$ sudo tmutil deletelocalsnapshots {d}");
        if dry_run {
            continue;
        }
        let status = Command::new("sudo")
            .args(["tmutil", "deletelocalsnapshots", d])
            .status()?;
        if !status.success() {
            return Err(io::Error::other(format!("tmutil failed for {d}: {status}")));
        }
    }
    Ok(())
}

/// Asks the system to purge snapshots until `bytes` are freed (urgency 4).
///
/// # Errors
/// Returns the I/O or non-zero-exit failure.
pub fn thin(bytes: u64, dry_run: bool) -> io::Result<()> {
    println!("$ sudo tmutil thinlocalsnapshots / {bytes} 4");
    if dry_run {
        return Ok(());
    }
    let status = Command::new("sudo")
        .args(["tmutil", "thinlocalsnapshots", "/", &bytes.to_string(), "4"])
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("tmutil thin failed: {status}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nonzero_exit_is_not_an_empty_list() {
        use std::os::unix::process::ExitStatusExt;
        let output = std::process::Output {
            status: std::process::ExitStatus::from_raw(256),
            stdout: Vec::new(),
            stderr: b"permission denied".to_vec(),
        };
        assert!(parse_result(&output)
            .unwrap_err()
            .to_string()
            .contains("permission denied"));
    }

    #[test]
    fn parses_tmutil_output() {
        let out = "Snapshots for disk /:\ncom.apple.TimeMachine.2026-09-09-161502.local\ncom.apple.TimeMachine.2026-09-10-044749.local\n";
        assert_eq!(parse(out), vec!["2026-09-09-161502", "2026-09-10-044749"]);
    }

    #[test]
    fn ignores_garbage() {
        assert_eq!(parse("nothing here\n"), Vec::<String>::new());
    }
}
