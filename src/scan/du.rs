//! Allocated-size measurement of files and directory trees.

use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// Result of measuring a path: bytes actually allocated on disk and skipped entries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    /// Allocated bytes (`st_blocks * 512`), so clones and sparse files count as stored.
    pub bytes: u64,
    /// Entries that could not be read (permissions, vanished files).
    pub errors: u64,
}

/// Measures `path` recursively without following symlinks.
///
/// Directories are walked in parallel. Unreadable entries are counted in
/// `errors` rather than aborting the measurement.
#[must_use]
pub fn usage(path: impl AsRef<Path>) -> Usage {
    let path = path.as_ref();
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return Usage {
            bytes: 0,
            errors: 1,
        };
    };
    if !meta.is_dir() {
        return Usage {
            bytes: meta.blocks() * 512,
            errors: 0,
        };
    }
    let mut total = Usage::default();
    let mut seen = std::collections::HashSet::new();
    for entry in jwalk::WalkDir::new(path)
        .skip_hidden(false)
        .follow_links(false)
    {
        match entry {
            Ok(e) => match e.metadata() {
                Ok(m) => {
                    if seen.insert((m.dev(), m.ino())) {
                        total.bytes += m.blocks() * 512;
                    }
                }
                Err(_) => total.errors += 1,
            },
            Err(_) => total.errors += 1,
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_hardlinked_data_once() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a");
        std::fs::write(&file, vec![1; 8192]).unwrap();
        std::fs::hard_link(&file, dir.path().join("b")).unwrap();
        let directory_bytes = std::fs::metadata(dir.path()).unwrap().blocks() * 512;
        assert_eq!(
            usage(dir.path()).bytes,
            usage(&file).bytes + directory_bytes
        );
    }

    #[test]
    fn counts_nested_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("a")).unwrap();
        std::fs::write(dir.path().join("a/x"), vec![1u8; 10_000]).unwrap();
        std::fs::write(dir.path().join("y"), vec![1u8; 10_000]).unwrap();
        let u = usage(dir.path());
        assert!(u.bytes >= 20_000, "got {}", u.bytes);
        assert_eq!(u.errors, 0);
    }

    #[test]
    fn missing_path_is_an_error() {
        let u = usage("/definitely/not/here");
        assert_eq!(
            u,
            Usage {
                bytes: 0,
                errors: 1
            }
        );
    }
}
