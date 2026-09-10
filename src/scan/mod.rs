//! Sweeps: the categories of reclaimable space and how each is discovered.

pub mod du;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::{Duration, SystemTime};

use crate::snapshots;

/// How risky deleting an item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Safety {
    /// Regenerable output or cache; deleting costs only a rebuild or re-download.
    Safe,
    /// User data or large downloads; look before deleting.
    Review,
    /// Needs `sudo tmutil`; handled outside the normal delete path.
    Sudo,
}

impl Safety {
    /// Short label for the UI.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Safe => "safe",
            Self::Review => "review",
            Self::Sudo => "sudo",
        }
    }
}

/// One deletable thing found by a sweep.
#[derive(Debug, Clone)]
pub struct Item {
    /// Filesystem path, or a snapshot date for Time Machine items.
    pub path: PathBuf,
    /// Allocated bytes; `None` when unknown (snapshots).
    pub bytes: Option<u64>,
    /// Last modification, when meaningful.
    pub modified: Option<SystemTime>,
    /// Why this is here or how to regenerate it.
    pub note: String,
    pub safety: Safety,
    pub ticked: bool,
    /// Entries that could not be measured under this path.
    pub errors: u64,
}

impl Item {
    fn new(path: PathBuf, safety: Safety, note: impl Into<String>) -> Self {
        let modified = fs::symlink_metadata(&path).and_then(|m| m.modified()).ok();
        let u = du::usage(&path);
        Self {
            path,
            bytes: Some(u.bytes),
            modified,
            note: note.into(),
            safety,
            ticked: false,
            errors: u.errors,
        }
    }

    /// Bytes counted toward totals; unknown sizes count as zero.
    #[must_use]
    pub fn size(&self) -> u64 {
        self.bytes.unwrap_or(0)
    }
}

/// The kind of sweep; fixed order matches the UI list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    RustTargets,
    NodeModules,
    PackageCaches,
    AppCaches,
    Models,
    Containers,
    Downloads,
    Clutter,
    Snapshots,
}

impl Kind {
    /// All sweeps, in display order.
    pub const ALL: [Kind; 9] = [
        Kind::RustTargets,
        Kind::NodeModules,
        Kind::PackageCaches,
        Kind::AppCaches,
        Kind::Models,
        Kind::Containers,
        Kind::Downloads,
        Kind::Clutter,
        Kind::Snapshots,
    ];

    /// Display name.
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::RustTargets => "Rust build output",
            Self::NodeModules => "Node modules",
            Self::PackageCaches => "Package caches",
            Self::AppCaches => "App caches",
            Self::Models => "ML models",
            Self::Containers => "Containers & VMs",
            Self::Downloads => "Downloads",
            Self::Clutter => "Backup clutter",
            Self::Snapshots => "Time Machine snapshots",
        }
    }

    /// One-line explanation shown above the item table.
    #[must_use]
    pub fn blurb(self) -> &'static str {
        match self {
            Self::RustTargets => {
                "target/ dirs next to a Cargo.toml. Rebuilt by the next cargo build."
            }
            Self::NodeModules => "node_modules/ dirs. Restored by npm install.",
            Self::PackageCaches => "Downloaded package archives. Re-fetched on demand.",
            Self::AppCaches => "~/Library/Caches entries over 50 MiB. Apps rebuild them.",
            Self::Models => "Local model weights and KV caches. Re-download takes time.",
            Self::Containers => {
                "Docker, Whisky and other app containers. Consider `docker system prune` first."
            }
            Self::Downloads => "Installers of any age, plus anything untouched for 90 days.",
            Self::Clutter => "Stray backup files in the home root.",
            Self::Snapshots => "APFS local snapshots. Deleted with `sudo tmutil`; press t.",
        }
    }
}

/// Everything one sweep found.
#[derive(Debug, Clone)]
pub struct Category {
    pub kind: Kind,
    pub items: Vec<Item>,
    /// Unreadable entries encountered while measuring.
    pub errors: u64,
}

impl Category {
    /// Sum of known item sizes.
    #[must_use]
    pub fn total(&self) -> u64 {
        self.items.iter().map(Item::size).sum()
    }

    /// Sum of ticked item sizes.
    #[must_use]
    pub fn ticked(&self) -> u64 {
        self.items.iter().filter(|i| i.ticked).map(Item::size).sum()
    }
}

/// Progress messages from the scan worker to the UI.
#[derive(Debug)]
pub enum ScanMsg {
    Started(Kind),
    Done(Category),
    Finished,
}

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;

/// Runs every sweep under `home`, sending results as each completes.
///
/// Sends stop silently if the receiver is gone.
pub fn scan_all(home: &Path, tx: &Sender<ScanMsg>) {
    for kind in Kind::ALL {
        if tx.send(ScanMsg::Started(kind)).is_err() {
            return;
        }
        let items = match kind {
            Kind::RustTargets => rust_targets(home),
            Kind::NodeModules => node_modules(home),
            Kind::PackageCaches => package_caches(home),
            Kind::AppCaches => app_caches(home),
            Kind::Models => models(home),
            Kind::Containers => containers(home),
            Kind::Downloads => downloads(home),
            Kind::Clutter => clutter(home),
            Kind::Snapshots => snapshots::list()
                .unwrap_or_default()
                .into_iter()
                .map(|s| Item {
                    path: PathBuf::from(s),
                    bytes: None,
                    modified: None,
                    note: "sudo tmutil deletelocalsnapshots".into(),
                    safety: Safety::Sudo,
                    ticked: false,
                    errors: 0,
                })
                .collect(),
        };
        let mut items = items;
        items.sort_by_key(|i| std::cmp::Reverse(i.size()));
        let errors = items.iter().map(|i| i.errors).sum();
        if tx
            .send(ScanMsg::Done(Category {
                kind,
                items,
                errors,
            }))
            .is_err()
        {
            return;
        }
    }
    let _ = tx.send(ScanMsg::Finished);
}

/// Finds directories named `name` under `root`, at most `depth` levels down.
///
/// Matches are not descended into. Hidden dirs are searched (for `.tokensave/target`).
fn find_dirs_named(
    root: &Path,
    name: &str,
    depth: usize,
    keep: impl Fn(&Path) -> bool,
) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, level)) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            if !ft.is_dir() {
                continue;
            }
            let p = entry.path();
            if entry.file_name() == name {
                if keep(&p) {
                    found.push(p);
                }
            } else if level < depth {
                stack.push((p, level + 1));
            }
        }
    }
    found
}

/// `target/` dirs under `~/Code` whose parent holds a `Cargo.toml`.
fn rust_targets(home: &Path) -> Vec<Item> {
    find_dirs_named(&home.join("Code"), "target", 5, |p| {
        p.parent()
            .is_some_and(|parent| parent.join("Cargo.toml").exists())
    })
    .into_iter()
    .map(|p| {
        let project = p
            .parent()
            .and_then(Path::file_name)
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        Item::new(p, Safety::Safe, format!("cargo clean in {project}"))
    })
    .collect()
}

fn node_modules(home: &Path) -> Vec<Item> {
    find_dirs_named(&home.join("Code"), "node_modules", 5, |_| true)
        .into_iter()
        .map(|p| Item::new(p, Safety::Safe, "npm install restores it"))
        .collect()
}

fn package_caches(home: &Path) -> Vec<Item> {
    const PATHS: [(&str, &str); 16] = [
        (".cargo/registry/cache", "crate .crate archives"),
        (".cargo/registry/src", "unpacked crate sources"),
        (".cargo/git/checkouts", "git dependency checkouts"),
        (".npm/_cacache", "npm content cache"),
        (".npm/_npx", "npx package cache"),
        (".cache/uv", "uv wheel cache"),
        (".cache/puppeteer", "puppeteer browsers"),
        (".cache/huggingface", "HF hub cache"),
        ("Library/Caches/pip", "pip cache"),
        ("Library/Caches/go-build", "go build cache"),
        ("Library/Caches/Homebrew", "brew downloads (brew cleanup)"),
        ("Library/Caches/ms-playwright", "playwright browsers"),
        (".gradle/caches", "gradle caches"),
        (".m2/repository", "maven repository"),
        (".nuget/packages", "nuget packages"),
        (".platformio/packages", "platformio toolchains"),
    ];
    PATHS
        .iter()
        .map(|(rel, note)| (home.join(rel), *note))
        .filter(|(p, _)| p.exists())
        .map(|(p, note)| Item::new(p, Safety::Safe, note))
        .collect()
}

/// Children of `dir` whose allocated size is at least `min`.
fn big_children(dir: &Path, min: u64, safety: Safety, note: &str) -> Vec<Item> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    rd.flatten()
        .map(|e| Item::new(e.path(), safety, note))
        .filter(|i| i.size() >= min)
        .collect()
}

fn app_caches(home: &Path) -> Vec<Item> {
    let mut items = big_children(
        &home.join("Library/Caches"),
        50 * MIB,
        Safety::Safe,
        "app cache",
    );
    // Package caches already listed above; avoid double counting.
    let dup = ["pip", "go-build", "Homebrew", "ms-playwright"];
    items.retain(|i| {
        !i.path
            .file_name()
            .is_some_and(|n| dup.iter().any(|d| n == *d))
    });
    items
}

fn models(home: &Path) -> Vec<Item> {
    let mut items = Vec::new();
    items.extend(big_children(
        &home.join(".plank"),
        100 * MIB,
        Safety::Review,
        "plank model or cache",
    ));
    items.extend(big_children(
        &home.join(".mex"),
        100 * MIB,
        Safety::Review,
        "mex model",
    ));
    let m = home.join("models");
    if m.is_dir() {
        items.push(Item::new(m, Safety::Review, "local models"));
    }
    items
}

fn containers(home: &Path) -> Vec<Item> {
    let mut items = big_children(
        &home.join("Library/Containers"),
        500 * MIB,
        Safety::Review,
        "app container (sandboxed data)",
    );
    items.extend(big_children(
        &home.join("Library/Group Containers"),
        GIB,
        Safety::Review,
        "shared app group data",
    ));
    for i in &mut items {
        if i.path.ends_with("com.docker.docker") {
            i.note = "Docker Desktop disk image; try `docker system prune -a` first".into();
        }
    }
    items
}

/// True for installer-like files that are usually disposable once run.
#[must_use]
pub fn is_installer(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    matches!(
        ext.as_deref(),
        Some("dmg" | "pkg" | "zip" | "iso" | "xip" | "tar" | "gz" | "tgz")
    )
}

/// True when `modified` is older than 90 days.
#[must_use]
pub fn is_stale(modified: SystemTime, now: SystemTime) -> bool {
    now.duration_since(modified)
        .is_ok_and(|d| d > Duration::from_hours(90 * 24))
}

fn downloads(home: &Path) -> Vec<Item> {
    let dir = home.join("Downloads");
    let Ok(rd) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let now = SystemTime::now();
    rd.flatten()
        .filter(|e| e.file_name() != ".DS_Store")
        .filter_map(|e| {
            let p = e.path();
            let modified = e.metadata().and_then(|m| m.modified()).ok()?;
            if is_installer(&p) {
                Some(Item::new(p, Safety::Review, "installer"))
            } else if is_stale(modified, now) {
                Some(Item::new(p, Safety::Review, "untouched > 90 days"))
            } else {
                None
            }
        })
        .collect()
}

// `n` is already lower-cased, so the case-sensitivity lint does not apply.
#[allow(clippy::case_sensitive_file_extension_comparisons)]
fn clutter(home: &Path) -> Vec<Item> {
    let Ok(rd) = fs::read_dir(home) else {
        return Vec::new();
    };
    rd.flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            n == ".ds_store"
                || n.contains(".bak")
                || n.ends_with(".backup")
                || n.ends_with(".old")
                || n.ends_with(".orig")
        })
        .map(|e| Item::new(e.path(), Safety::Safe, "stray backup"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_targets_only_next_to_cargo_toml() {
        let home = tempfile::tempdir().unwrap();
        let code = home.path().join("Code");
        fs::create_dir_all(code.join("a/target")).unwrap();
        fs::write(code.join("a/Cargo.toml"), "").unwrap();
        fs::create_dir_all(code.join("b/target")).unwrap(); // no manifest
        fs::create_dir_all(code.join("c/.tokensave/target")).unwrap();
        fs::write(code.join("c/.tokensave/Cargo.toml"), "").unwrap();
        let mut found: Vec<_> = rust_targets(home.path())
            .into_iter()
            .map(|i| i.path)
            .collect();
        found.sort();
        assert_eq!(
            found,
            vec![code.join("a/target"), code.join("c/.tokensave/target")]
        );
    }

    #[test]
    fn installer_detection() {
        assert!(is_installer(Path::new("x.DMG")));
        assert!(is_installer(Path::new("x.pkg")));
        assert!(!is_installer(Path::new("x.pdf")));
        assert!(!is_installer(Path::new("noext")));
    }

    #[test]
    fn staleness() {
        let now = SystemTime::now();
        assert!(is_stale(now - Duration::from_hours(91 * 24), now));
        assert!(!is_stale(now - Duration::from_hours(10 * 24), now));
    }

    #[test]
    fn clutter_matches_backups() {
        let home = tempfile::tempdir().unwrap();
        for n in [
            ".claude.json.bak-1",
            ".claude.json.backup",
            "keep.json",
            ".DS_Store",
        ] {
            fs::write(home.path().join(n), "x").unwrap();
        }
        let mut names: Vec<_> = clutter(home.path())
            .into_iter()
            .map(|i| i.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec![".DS_Store", ".claude.json.backup", ".claude.json.bak-1"]
        );
    }
}
