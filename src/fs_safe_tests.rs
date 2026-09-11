use super::*;
use std::os::unix::fs::{symlink, PermissionsExt};

fn identity(path: &Path) -> Identity {
    Identity::capture(path, &fs::symlink_metadata(path).unwrap()).unwrap()
}

#[test]
fn rejects_replaced_ancestor_and_target() {
    let home = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let dir = home.path().join("cache");
    fs::create_dir(&dir).unwrap();
    let file = dir.join("keep");
    fs::write(&file, "original").unwrap();
    fs::write(outside.path().join("keep"), "unrelated").unwrap();
    let recorded = identity(&file);
    fs::rename(&dir, home.path().join("old")).unwrap();
    symlink(outside.path(), &dir).unwrap();
    assert!(remove(&file, &recorded, false).is_err());
    assert_eq!(
        fs::read_to_string(outside.path().join("keep")).unwrap(),
        "unrelated"
    );
    let file = home.path().join("file");
    fs::write(&file, "old").unwrap();
    let recorded = identity(&file);
    fs::rename(&file, home.path().join("old-file")).unwrap();
    fs::write(&file, "new").unwrap();
    assert!(remove(&file, &recorded, false).is_err());
    assert!(file.exists());
}

#[test]
fn removes_readonly_cache_without_following_links() {
    let home = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("keep"), "keep").unwrap();
    let dir = home.path().join("mod");
    let module = dir.join("example@v1");
    fs::create_dir_all(&module).unwrap();
    fs::write(module.join("go.mod"), "module example").unwrap();
    symlink(outside.path(), module.join("link")).unwrap();
    fs::set_permissions(&module, fs::Permissions::from_mode(0o555)).unwrap();
    remove(&dir, &identity(&dir), true).unwrap();
    assert!(!dir.exists());
    assert!(outside.path().join("keep").exists());
}
