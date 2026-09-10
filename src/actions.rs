//! Deleting ticked items on a worker thread.

use std::fs;
use std::path::PathBuf;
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
pub fn delete_all(targets: Vec<(PathBuf, u64)>, dry_run: bool, tx: &Sender<DeleteMsg>) {
    for (path, bytes) in targets {
        if tx.send(DeleteMsg::Removing(path.clone())).is_err() {
            return;
        }
        let result = if dry_run { Ok(()) } else { remove(&path) };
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

fn remove(path: &PathBuf) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn dry_run_leaves_files() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("keep");
        fs::write(&f, "x").unwrap();
        let (tx, rx) = mpsc::channel();
        delete_all(vec![(f.clone(), 1)], true, &tx);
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
        delete_all(vec![(d.clone(), 0), (f.clone(), 0)], false, &tx);
        assert!(!d.exists());
        assert!(!f.exists());
    }
}
