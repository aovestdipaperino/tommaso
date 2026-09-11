//! Deleting ticked items on a worker thread.

#[cfg(test)]
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct Target {
    pub path: PathBuf,
    pub bytes: u64,
    pub identity: Option<crate::fs_safe::Identity>,
    pub writable_cache: bool,
}
use std::sync::mpsc::Sender;

/// Progress from the delete worker.
#[derive(Debug)]
pub enum DeleteMsg {
    /// About to remove this path.
    Removing(PathBuf),
    /// Removed successfully; `bytes` is the size the scan had recorded.
    Removed {
        path: PathBuf,
        bytes: u64,
    },
    /// Removal failed; the item should stay in the list.
    Failed {
        path: PathBuf,
        error: String,
    },
    Finished,
}

/// Removes each `(path, bytes)` pair, reporting progress.
///
/// With `dry_run` nothing is touched but every path is reported as removed.
pub fn delete_all(targets: Vec<Target>, dry_run: bool, tx: &Sender<DeleteMsg>) {
    for target in targets {
        let path = target.path.clone();
        let bytes = target.bytes;
        if tx.send(DeleteMsg::Removing(path.clone())).is_err() {
            return;
        }
        let result = if dry_run {
            Ok(())
        } else {
            target
                .identity
                .as_ref()
                .ok_or_else(|| {
                    std::io::Error::other("target identity unavailable; rescan before deleting")
                })
                .and_then(|identity| crate::fs_safe::remove(&path, identity, target.writable_cache))
        };
        let msg = match result {
            Ok(()) => DeleteMsg::Removed { path, bytes },
            Err(e) => DeleteMsg::Failed {
                path,
                error: e.to_string(),
            },
        };
        if tx.send(msg).is_err() {
            return;
        }
    }
    let _ = tx.send(DeleteMsg::Finished);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn target(path: PathBuf, bytes: u64) -> Target {
        let identity =
            crate::fs_safe::Identity::capture(&path, &fs::symlink_metadata(&path).unwrap())
                .unwrap();
        Target {
            path,
            bytes,
            identity: Some(identity),
            writable_cache: false,
        }
    }

    #[test]
    fn dry_run_leaves_files() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("keep");
        fs::write(&f, "x").unwrap();
        let (tx, rx) = mpsc::channel();
        delete_all(vec![target(f.clone(), 1)], true, &tx);
        drop(tx);
        assert!(f.exists());
        assert!(matches!(rx.iter().last(), Some(DeleteMsg::Finished)));
    }

    #[test]
    fn removes_dirs_and_files() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().join("d");
        fs::create_dir_all(d.join("inner")).unwrap();
        let f = dir.path().join("f");
        fs::write(&f, "x").unwrap();
        let (tx, _rx) = mpsc::channel();
        delete_all(vec![target(d.clone(), 0), target(f.clone(), 0)], false, &tx);
        assert!(!d.exists());
        assert!(!f.exists());
    }
}
