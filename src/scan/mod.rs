//! Sweeps: the categories of reclaimable space and how each is discovered.

pub mod du;
mod tree;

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
// Independent UI flags and deletion policy, not mutually exclusive states.
#[allow(clippy::struct_excessive_bools)]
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
    pub children: Option<Vec<Item>>,
    pub expanded: bool,
    pub is_dir: bool,
    pub identity: Option<crate::fs_safe::Identity>,
    pub writable_cache: bool,
}

impl Item {
    fn new(path: PathBuf, safety: Safety, note: impl Into<String>) -> Self {
        let meta = fs::symlink_metadata(&path).ok();
        let modified = meta.as_ref().and_then(|m| m.modified().ok());
        let is_dir = meta.as_ref().is_some_and(std::fs::Metadata::is_dir);
        let identity = meta
            .as_ref()
            .and_then(|m| crate::fs_safe::Identity::capture(&path, m).ok());
        let u = du::usage(&path);
        Self {
            path,
            bytes: Some(u.bytes),
            modified,
            note: note.into(),
            safety,
            ticked: false,
            errors: u.errors,
            children: None,
            expanded: false,
            is_dir,
            identity,
            writable_cache: false,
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
    WebBundles,
    Jvm,
    Python,
    DotNet,
    Go,
    Lean,
    Apple,
    Android,
    PackageCaches,
    AppCaches,
    AppSupport,
    CodeIndexes,
    Models,
    Containers,
    Downloads,
    Clutter,
    Snapshots,
}

impl Kind {
    /// All sweeps, in display order.
    pub const ALL: [Kind; 19] = [
        Kind::RustTargets,
        Kind::NodeModules,
        Kind::WebBundles,
        Kind::Jvm,
        Kind::Python,
        Kind::DotNet,
        Kind::Go,
        Kind::Lean,
        Kind::Apple,
        Kind::Android,
        Kind::PackageCaches,
        Kind::AppCaches,
        Kind::AppSupport,
        Kind::CodeIndexes,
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
            Self::WebBundles => "Web build output",
            Self::Jvm => "Java & JVM",
            Self::Python => "Python",
            Self::DotNet => ".NET",
            Self::Go => "Go",
            Self::Lean => "Lean",
            Self::Apple => "Xcode & simulators",
            Self::Android => "Android",
            Self::PackageCaches => "Package caches",
            Self::AppCaches => "App caches",
            Self::AppSupport => "App support data",
            Self::CodeIndexes => "Code indexes",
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
            Self::WebBundles => {
                "dist/, .next/, .nuxt/, .turbo/ and bundler caches next to a package.json."
            }
            Self::Jvm => {
                "build/ and target/ next to Gradle or Maven files, plus ~/.gradle and ~/.m2 caches."
            }
            Self::Python => {
                "Virtualenvs, tool caches, pip/uv caches and pipx. Recreate with pip/uv."
            }
            Self::DotNet => "bin/ and obj/ next to a .csproj/.sln, plus the NuGet package cache.",
            Self::Go => "Go module cache and build cache. go build re-downloads what it needs.",
            Self::Lean => ".lake/ next to a lakefile, the mathlib cache and elan toolchains.",
            Self::Apple => "DerivedData, Archives, device support and simulator caches.",
            Self::Android => "Gradle/AVD/SDK caches under ~/.android and Android Studio.",
            Self::PackageCaches => {
                "Cargo, npm, Homebrew and browser-automation caches. Re-fetched on demand."
            }
            Self::AppCaches => "~/Library/Caches entries over 50 MiB. Apps rebuild them.",
            Self::AppSupport => {
                "Re-downloadable blobs in ~/Library/Application Support. Quit the app first."
            }
            Self::CodeIndexes => ".tokensave graph databases. Rebuilt by tokensave sync.",
            Self::Models => {
                "Local model weights, KV caches and project HF caches. Re-download takes time."
            }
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
        self.items.iter().map(Item::selected_bytes).sum()
    }
}

/// Progress messages from the scan worker to the UI.
#[derive(Debug)]
pub enum ScanMsg {
    Started(Kind),
    Done(Category),
    Error(String),
    Finished,
}

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;

thread_local! {
    static DISCOVERY_ERRORS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn observed<T>(result: std::io::Result<T>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                DISCOVERY_ERRORS.with(|n| n.set(n.get() + 1));
            }
            None
        }
    }
}

/// Check home-relative components without following symlinks. The supplied
/// home itself may use a system alias such as macOS /var.
fn unlinked(home: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(home) else {
        return false;
    };
    let mut current = home.to_path_buf();
    for component in relative.components() {
        current.push(component);
        let Some(meta) = observed(fs::symlink_metadata(&current)) else {
            return false;
        };
        if meta.file_type().is_symlink() {
            return false;
        }
    }
    true
}

/// Runs every sweep under `home`, sending results as each completes.
///
/// Sends stop silently if the receiver is gone.
pub fn scan_all(home: &Path, tx: &Sender<ScanMsg>) {
    let mut claimed: Vec<PathBuf> = Vec::new();
    for kind in Kind::ALL {
        DISCOVERY_ERRORS.with(|n| n.set(0));
        if tx.send(ScanMsg::Started(kind)).is_err() {
            return;
        }
        let items = match kind {
            Kind::RustTargets => rust_targets(home),
            Kind::NodeModules => node_modules(home),
            Kind::WebBundles => web_bundles(home),
            Kind::Jvm => jvm(home),
            Kind::Python => python(home),
            Kind::DotNet => dotnet(home),
            Kind::Go => go(home),
            Kind::Lean => lean(home),
            Kind::Apple => apple(home),
            Kind::Android => android(home),
            Kind::PackageCaches => package_caches(home),
            Kind::AppCaches => app_caches(home),
            Kind::AppSupport => app_support(home),
            Kind::CodeIndexes => code_indexes(home),
            Kind::Models => models(home),
            Kind::Containers => containers(home),
            Kind::Downloads => downloads(home),
            Kind::Clutter => clutter(home),
            Kind::Snapshots => snapshots::list()
                .unwrap_or_else(|error| {
                    DISCOVERY_ERRORS.with(|n| n.set(n.get() + 1));
                    let _ = tx.send(ScanMsg::Error(error.to_string()));
                    Vec::new()
                })
                .into_iter()
                .map(|s| Item {
                    path: PathBuf::from(s),
                    bytes: None,
                    modified: None,
                    note: "sudo tmutil deletelocalsnapshots".into(),
                    safety: Safety::Sudo,
                    ticked: false,
                    errors: 0,
                    children: None,
                    expanded: false,
                    is_dir: false,
                    identity: None,
                    writable_cache: false,
                })
                .collect(),
        };
        let mut items = items;
        if kind != Kind::Snapshots {
            items.retain(|i| unlinked(home, &i.path));
            items.sort_by_key(|i| i.path.components().count());
            items.retain(|i| {
                if claimed
                    .iter()
                    .any(|p| i.path.starts_with(p) || p.starts_with(&i.path))
                {
                    false
                } else {
                    claimed.push(i.path.clone());
                    true
                }
            });
        }
        items.sort_by_key(|i| std::cmp::Reverse(i.size()));
        let errors = items.iter().map(|i| i.errors).sum::<u64>()
            + DISCOVERY_ERRORS.with(std::cell::Cell::get);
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
    if !observed(fs::symlink_metadata(root)).is_some_and(|m| m.is_dir()) {
        return found;
    }
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, level)) = stack.pop() {
        let Some(rd) = observed(fs::read_dir(&dir)) else {
            continue;
        };
        for entry in rd.filter_map(observed) {
            let Some(ft) = observed(entry.file_type()) else {
                continue;
            };
            if !ft.is_dir() {
                continue;
            }
            let p = entry.path();
            if entry.file_name() == name {
                if keep(&p) {
                    found.push(p);
                }
            } else if level < depth && entry.file_name() != "node_modules" {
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

/// Agent run workspaces nest `node_modules` a dozen levels below `~/Code`;
/// matches are not descended into, so the deeper walk stays cheap.
const NODE_MODULES_DEPTH: usize = 16;

fn node_modules(home: &Path) -> Vec<Item> {
    find_dirs_named(
        &home.join("Code"),
        "node_modules",
        NODE_MODULES_DEPTH,
        |_| true,
    )
    .into_iter()
    .map(|p| Item::new(p, Safety::Safe, "npm install restores it"))
    .collect()
}

/// Build-output directories that sit next to a project marker file.
///
/// Each spec is `(dir name, marker files in the parent, note)`. A dir is kept
/// when any marker exists beside it. Dirs named `node_modules` are never
/// descended into.
fn project_outputs(root: &Path, specs: &[(&str, &[&str], &str)]) -> Vec<Item> {
    let mut items = Vec::new();
    for (name, markers, note) in specs {
        for p in find_dirs_named(root, name, 5, |p| {
            p.parent()
                .is_some_and(|parent| markers.iter().any(|m| parent.join(m).exists()))
        }) {
            items.push(Item::new(p, Safety::Safe, *note));
        }
    }
    items
}

/// Fixed home-relative paths that exist, as items.
fn fixed_paths(home: &Path, safety: Safety, paths: &[(&str, &str)]) -> Vec<Item> {
    paths
        .iter()
        .map(|(rel, note)| (home.join(rel), *note))
        .filter(|(p, _)| unlinked(home, p))
        .map(|(p, note)| Item::new(p, safety, note))
        .collect()
}

fn web_bundles(home: &Path) -> Vec<Item> {
    const PKG: &[&str] = &["package.json"];
    let mut items = project_outputs(
        &home.join("Code"),
        &[
            ("dist", PKG, "bundler output"),
            (".next", PKG, "Next.js build"),
            (".nuxt", PKG, "Nuxt build"),
            (".turbo", PKG, "turborepo cache"),
            (".parcel-cache", PKG, "parcel cache"),
            (".angular", PKG, "angular cache"),
            (".svelte-kit", PKG, "SvelteKit build"),
            ("storybook-static", PKG, "storybook build"),
        ],
    );
    items.extend(fixed_paths(
        home,
        Safety::Safe,
        &[
            (".yarn/berry/cache", "yarn cache"),
            ("Library/Caches/Yarn", "yarn cache"),
            ("Library/pnpm/store", "pnpm store"),
            (".bun/install/cache", "bun cache"),
            (".cache/deno", "deno cache"),
        ],
    ));
    items
}

fn jvm(home: &Path) -> Vec<Item> {
    const GRADLE: &[&str] = &[
        "build.gradle",
        "build.gradle.kts",
        "settings.gradle",
        "settings.gradle.kts",
    ];
    const MAVEN: &[&str] = &["pom.xml"];
    let mut items = project_outputs(
        &home.join("Code"),
        &[
            ("build", GRADLE, "gradle build output"),
            (".gradle", GRADLE, "project gradle cache"),
            ("target", MAVEN, "maven build output"),
            (
                "out",
                &["build.gradle", "build.gradle.kts", "pom.xml", ".idea"],
                "IDE build output",
            ),
        ],
    );
    items.extend(fixed_paths(
        home,
        Safety::Safe,
        &[
            (".gradle/caches", "gradle dependency cache"),
            (".gradle/wrapper/dists", "downloaded gradle distributions"),
            (".gradle/daemon", "gradle daemon logs"),
            (".ivy2/cache", "ivy cache"),
            (".cache/coursier", "coursier cache"),
            ("Library/Caches/JetBrains", "JetBrains IDE caches"),
        ],
    ));
    items.extend(fixed_paths(
        home,
        Safety::Review,
        &[
            (".m2/repository", "may contain unpublished local artifacts"),
            (".sbt", "global settings, plugins and caches"),
        ],
    ));
    items
}

fn python(home: &Path) -> Vec<Item> {
    const PY: &[&str] = &[
        "pyproject.toml",
        "setup.py",
        "requirements.txt",
        "Pipfile",
        "setup.cfg",
    ];
    let code = home.join("Code");
    let mut items = Vec::new();
    // A pyvenv.cfg proves a virtualenv even when the project has no marker.
    for (name, note) in [
        (
            ".venv",
            "virtualenv; recreate with uv venv or python -m venv",
        ),
        ("venv", "virtualenv"),
    ] {
        for p in find_dirs_named(&code, name, 5, |p| {
            p.join("pyvenv.cfg").exists()
                || p.parent()
                    .is_some_and(|parent| PY.iter().any(|m| parent.join(m).exists()))
        }) {
            items.push(Item::new(p, Safety::Safe, note));
        }
    }
    items.extend(project_outputs(
        &code,
        &[
            (".tox", PY, "tox environments"),
            (".mypy_cache", PY, "mypy cache"),
            (".pytest_cache", PY, "pytest cache"),
            (".ruff_cache", PY, "ruff cache"),
            (".nox", PY, "nox environments"),
        ],
    ));
    items.extend(fixed_paths(
        home,
        Safety::Safe,
        &[
            (".cache/uv", "uv wheel cache"),
            ("Library/Caches/pip", "pip cache"),
            (".cache/pip", "pip cache"),
            (".cache/pypoetry", "poetry cache"),
            ("Library/Caches/pypoetry", "poetry cache"),
            (".local/pipx/.cache", "pipx cache"),
            (".cache/pre-commit", "pre-commit hook envs"),
            (".conda/pkgs", "conda package cache"),
            ("miniconda3/pkgs", "conda package cache"),
            ("anaconda3/pkgs", "conda package cache"),
        ],
    ));
    // Whole venv collections are user-managed; show them but ask for review.
    items.extend(fixed_paths(
        home,
        Safety::Review,
        &[
            (".ipython", "user profiles, startup scripts and history"),
            (".jupyter", "user configuration"),
            (".venvs", "shared virtualenvs"),
            (".local/pipx/venvs", "pipx-installed tools"),
            (".pyenv/versions", "pyenv interpreters"),
        ],
    ));
    items
}

fn dotnet(home: &Path) -> Vec<Item> {
    let root = home.join("Code");
    let mut items = Vec::new();
    for name in ["bin", "obj"] {
        for p in find_dirs_named(&root, name, 5, |p| {
            p.parent().is_some_and(|parent| {
                fs::read_dir(parent).is_ok_and(|rd| {
                    rd.flatten().any(|e| {
                        Path::new(&e.file_name()).extension().is_some_and(|x| {
                            ["csproj", "fsproj", "sln"]
                                .iter()
                                .any(|m| x.eq_ignore_ascii_case(m))
                        })
                    })
                })
            })
        }) {
            items.push(Item::new(p, Safety::Safe, "dotnet build output"));
        }
    }
    items.extend(fixed_paths(
        home,
        Safety::Safe,
        &[
            (".nuget/packages", "nuget package cache"),
            (".local/share/NuGet", "nuget http cache"),
            (".dotnet/toolResolverCache", "dotnet tool resolver cache"),
            (".dotnet/TelemetryStorageService", "dotnet telemetry"),
            (".templateengine", "dotnet new templates cache"),
        ],
    ));
    items
}

fn go(home: &Path) -> Vec<Item> {
    let mut items = fixed_paths(
        home,
        Safety::Safe,
        &[
            (
                "go/pkg/mod",
                "Go module cache; read-only cache directories made writable",
            ),
            ("Library/Caches/go-build", "go build cache"),
        ],
    );
    for item in &mut items {
        item.writable_cache = item.path == home.join("go/pkg/mod");
    }
    items.extend(fixed_paths(
        home,
        Safety::Review,
        &[("go/bin", "installed Go tools; reinstall individually")],
    ));
    items
}

fn lean(home: &Path) -> Vec<Item> {
    let mut items = project_outputs(
        &home.join("Code"),
        &[(
            ".lake",
            &["lakefile.lean", "lakefile.toml", "lean-toolchain"],
            "lake build output and packages; lake build restores it",
        )],
    );
    items.extend(fixed_paths(
        home,
        Safety::Safe,
        &[(".cache/mathlib", "mathlib oleans; lake exe cache get")],
    ));
    items.extend(fixed_paths(
        home,
        Safety::Review,
        &[(
            ".elan/toolchains",
            "installed Lean toolchains; elan reinstalls on demand",
        )],
    ));
    items
}

fn apple(home: &Path) -> Vec<Item> {
    let mut items = fixed_paths(
        home,
        Safety::Safe,
        &[
            ("Library/Developer/Xcode/DerivedData", "Xcode DerivedData"),
            (
                "Library/Developer/Xcode/iOS DeviceSupport",
                "iOS device symbols",
            ),
            (
                "Library/Developer/Xcode/watchOS DeviceSupport",
                "watchOS device symbols",
            ),
            (
                "Library/Developer/Xcode/tvOS DeviceSupport",
                "tvOS device symbols",
            ),
            ("Library/Developer/CoreSimulator/Caches", "simulator caches"),
            ("Library/Caches/com.apple.dt.Xcode", "Xcode caches"),
            ("Library/Caches/org.swift.swiftpm", "SwiftPM cache"),
            (
                "Library/Developer/Xcode/UserData/IB Support",
                "Interface Builder support",
            ),
        ],
    );
    items.extend(fixed_paths(
        home,
        Safety::Review,
        &[
            (
                "Library/Developer/Xcode/Archives",
                "app archives (dSYMs for crash logs)",
            ),
            (
                "Library/Developer/CoreSimulator/Devices",
                "simulator devices (xcrun simctl delete unavailable)",
            ),
            ("Library/Developer/Xcode/iOS Device Logs", "device logs"),
        ],
    ));
    items.extend(project_outputs(
        &home.join("Code"),
        &[(".build", &["Package.swift"], "swift build output")],
    ));
    items
}

fn android(home: &Path) -> Vec<Item> {
    let mut items = fixed_paths(
        home,
        Safety::Safe,
        &[
            (".android/cache", "android sdk cache"),
            (".android/build-cache", "android build cache"),
            (
                "Library/Caches/Google/AndroidStudio",
                "Android Studio caches",
            ),
        ],
    );
    items.extend(fixed_paths(
        home,
        Safety::Review,
        &[
            (".android/avd", "emulator images"),
            (
                "Library/Android/sdk/system-images",
                "emulator system images",
            ),
            ("Library/Android/sdk/platforms", "installed SDK platforms"),
            ("Library/Android/sdk/ndk", "installed NDKs"),
        ],
    ));
    items
}

fn package_caches(home: &Path) -> Vec<Item> {
    fixed_paths(
        home,
        Safety::Safe,
        &[
            (".cargo/registry/cache", "crate .crate archives"),
            (".cargo/registry/src", "unpacked crate sources"),
            (".cargo/git/checkouts", "git dependency checkouts"),
            (".npm/_cacache", "npm content cache"),
            (".npm/_npx", "npx package cache"),
            (".cache/puppeteer", "puppeteer browsers"),
            (".cache/huggingface", "HF hub cache"),
            ("Library/Caches/Homebrew", "brew downloads (brew cleanup)"),
            ("Library/Caches/ms-playwright", "playwright browsers"),
            (".platformio/packages", "platformio toolchains"),
            (".platformio/.cache", "platformio cache"),
            (".rustup/downloads", "rustup downloads"),
        ],
    )
}

/// Children of `dir` whose allocated size is at least `min`.
fn big_children(dir: &Path, min: u64, safety: Safety, note: &str) -> Vec<Item> {
    if !observed(fs::symlink_metadata(dir)).is_some_and(|m| m.is_dir()) {
        return Vec::new();
    }
    let Some(rd) = observed(fs::read_dir(dir)) else {
        return Vec::new();
    };
    rd.filter_map(observed)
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
    let dup = [
        "pip",
        "go-build",
        "Homebrew",
        "ms-playwright",
        "JetBrains",
        "Yarn",
        "pypoetry",
        "com.apple.dt.Xcode",
        "org.swift.swiftpm",
    ];
    items.retain(|i| {
        !i.path
            .file_name()
            .is_some_and(|n| dup.iter().any(|d| n == *d))
    });
    items
}

fn app_support(home: &Path) -> Vec<Item> {
    fixed_paths(
        home,
        Safety::Review,
        &[
            (
                "Library/Application Support/Claude/vm_bundles",
                "Claude desktop VM image; re-downloaded on next use",
            ),
            (
                "Library/Application Support/Google/Chrome/OptGuideOnDeviceModel",
                "Chrome on-device AI model; re-downloaded",
            ),
            (
                "Library/Application Support/Google/Chrome/component_crx_cache",
                "Chrome component download cache",
            ),
            (
                "Library/Application Support/Google/Chrome/extensions_crx_cache",
                "Chrome extension download cache",
            ),
        ],
    )
}

/// `.tokensave` index dirs under `~/Code`. A `.tokensave` holding a
/// `Cargo.toml` is a source checkout, not an index, and is skipped.
fn code_indexes(home: &Path) -> Vec<Item> {
    find_dirs_named(&home.join("Code"), ".tokensave", 5, |p| {
        !p.join("Cargo.toml").exists()
            && fs::read_dir(p).is_ok_and(|rd| {
                rd.flatten().any(|e| {
                    Path::new(&e.file_name())
                        .extension()
                        .is_some_and(|x| x == "db")
                })
            })
    })
    .into_iter()
    .map(|p| {
        Item::new(
            p,
            Safety::Review,
            "tokensave graph; rebuild with tokensave init and sync",
        )
    })
    .collect()
}

/// Model weights and Hugging Face caches kept inside projects. `models` is a
/// common source dir name, so only large ones count.
fn project_models(home: &Path) -> Vec<Item> {
    let code = home.join("Code");
    let mut items: Vec<Item> = find_dirs_named(&code, "hf_cache", 5, |_| true)
        .into_iter()
        .map(|p| Item::new(p, Safety::Review, "project Hugging Face cache"))
        .collect();
    items.extend(
        find_dirs_named(&code, "models", 5, |_| true)
            .into_iter()
            .map(|p| Item::new(p, Safety::Review, "project model weights"))
            .filter(|i| i.size() >= 500 * MIB),
    );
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
    items.extend(project_models(home));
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
    if !unlinked(home, &dir) {
        return Vec::new();
    }
    let Some(rd) = observed(fs::read_dir(&dir)) else {
        return Vec::new();
    };
    let now = SystemTime::now();
    rd.filter_map(observed)
        .filter(|e| e.file_name() != ".DS_Store")
        .filter_map(|e| {
            let p = e.path();
            let modified = observed(e.metadata().and_then(|m| m.modified()))?;
            if is_installer(&p) {
                Some(Item::new(p, Safety::Review, "installer"))
            } else if is_stale(modified, now) {
                Some(Item::new(
                    p,
                    Safety::Review,
                    "entry mtime > 90 days; contents may be newer",
                ))
            } else {
                None
            }
        })
        .collect()
}

// `n` is already lower-cased, so the case-sensitivity lint does not apply.
#[allow(clippy::case_sensitive_file_extension_comparisons)]
fn clutter(home: &Path) -> Vec<Item> {
    let Some(rd) = observed(fs::read_dir(home)) else {
        return Vec::new();
    };
    rd.filter_map(observed)
        .filter(|e| observed(e.file_type()).is_some_and(|t| t.is_file()))
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            n == ".ds_store"
                || n.contains(".bak")
                || n.ends_with(".backup")
                || n.ends_with(".old")
                || n.ends_with(".orig")
        })
        .map(|e| {
            let safety = if e.file_name() == ".DS_Store" {
                Safety::Safe
            } else {
                Safety::Review
            };
            Item::new(e.path(), safety, "backup; verify another copy exists")
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persistent_data_requires_review() {
        let home = tempfile::tempdir().unwrap();
        for rel in [".sbt", ".m2/repository", ".jupyter", ".ipython", "go/bin"] {
            fs::create_dir_all(home.path().join(rel)).unwrap();
        }
        let items = jvm(home.path())
            .into_iter()
            .chain(python(home.path()))
            .chain(go(home.path()));
        assert!(items.into_iter().all(|item| item.safety == Safety::Review));
        fs::write(home.path().join("only-copy.bak"), "data").unwrap();
        assert_eq!(clutter(home.path())[0].safety, Safety::Review);
    }

    #[test]
    fn excludes_symlinked_roots_and_nested_node_outputs() {
        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::create_dir(outside.path().join("target")).unwrap();
        fs::write(outside.path().join("Cargo.toml"), "").unwrap();
        std::os::unix::fs::symlink(outside.path(), home.path().join("Code")).unwrap();
        assert!(rust_targets(home.path()).is_empty());
        fs::remove_file(home.path().join("Code")).unwrap();
        let pkg = home.path().join("Code/app/node_modules/pkg");
        fs::create_dir_all(pkg.join("dist")).unwrap();
        fs::write(pkg.join("package.json"), "{}").unwrap();
        assert!(web_bundles(home.path()).is_empty());
    }

    #[test]
    fn scan_results_never_overlap() {
        let home = tempfile::tempdir().unwrap();
        let cache = home.path().join("Library/Caches/Google/AndroidStudio");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("data"), vec![1; 51 * 1024 * 1024]).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        scan_all(home.path(), &tx);
        drop(tx);
        let paths: Vec<_> = rx
            .into_iter()
            .filter_map(|m| match m {
                ScanMsg::Done(c) if c.kind != Kind::Snapshots => Some(c.items),
                _ => None,
            })
            .flatten()
            .map(|i| i.path)
            .collect();
        assert!(paths.contains(&cache));
        for (i, path) in paths.iter().enumerate() {
            assert!(!paths
                .iter()
                .skip(i + 1)
                .any(|other| path.starts_with(other) || other.starts_with(path)));
        }
    }

    #[test]
    fn discovery_errors_are_counted() {
        DISCOVERY_ERRORS.with(|n| n.set(0));
        assert!(observed::<()>(Err(std::io::ErrorKind::PermissionDenied.into())).is_none());
        assert_eq!(DISCOVERY_ERRORS.with(std::cell::Cell::get), 1);
    }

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
    fn language_outputs_need_a_marker() {
        let home = tempfile::tempdir().unwrap();
        let code = home.path().join("Code");
        fs::create_dir_all(code.join("j/build")).unwrap();
        fs::write(code.join("j/build.gradle.kts"), "").unwrap();
        fs::create_dir_all(code.join("py/.venv")).unwrap();
        fs::write(code.join("py/pyproject.toml"), "").unwrap();
        fs::create_dir_all(code.join("cs/bin")).unwrap();
        fs::write(code.join("cs/App.csproj"), "").unwrap();
        fs::create_dir_all(code.join("plain/build")).unwrap();
        fs::create_dir_all(code.join("plain/bin")).unwrap();
        let paths = |items: Vec<Item>| items.into_iter().map(|i| i.path).collect::<Vec<_>>();
        assert_eq!(paths(jvm(home.path())), vec![code.join("j/build")]);
        assert_eq!(paths(python(home.path())), vec![code.join("py/.venv")]);
        assert_eq!(paths(dotnet(home.path())), vec![code.join("cs/bin")]);
    }

    #[test]
    fn finds_deeply_nested_node_modules() {
        let home = tempfile::tempdir().unwrap();
        let deep = home
            .path()
            .join("Code/h/runs/r/h2/rollouts/s/C-1/c1/ws/.opencode/node_modules");
        fs::create_dir_all(&deep).unwrap();
        let found: Vec<_> = node_modules(home.path())
            .into_iter()
            .map(|i| i.path)
            .collect();
        assert_eq!(found, vec![deep]);
    }

    #[test]
    fn venv_without_marker_needs_pyvenv_cfg() {
        let home = tempfile::tempdir().unwrap();
        let code = home.path().join("Code");
        fs::create_dir_all(code.join("a/.venv")).unwrap();
        fs::write(code.join("a/.venv/pyvenv.cfg"), "").unwrap();
        fs::create_dir_all(code.join("b/.venv")).unwrap();
        let found: Vec<_> = python(home.path()).into_iter().map(|i| i.path).collect();
        assert_eq!(found, vec![code.join("a/.venv")]);
    }

    #[test]
    fn code_indexes_skip_source_checkouts() {
        let home = tempfile::tempdir().unwrap();
        let code = home.path().join("Code");
        fs::create_dir_all(code.join(".tokensave")).unwrap();
        fs::write(code.join(".tokensave/tokensave.db"), "").unwrap();
        fs::create_dir_all(code.join("p/.tokensave")).unwrap();
        fs::write(code.join("p/.tokensave/Cargo.toml"), "").unwrap();
        fs::write(code.join("p/.tokensave/x.db"), "").unwrap();
        fs::create_dir_all(code.join("q/.tokensave")).unwrap(); // no database
        let found: Vec<_> = code_indexes(home.path())
            .into_iter()
            .map(|i| i.path)
            .collect();
        assert_eq!(found, vec![code.join(".tokensave")]);
    }

    #[test]
    fn lean_outputs_and_toolchains() {
        let home = tempfile::tempdir().unwrap();
        let code = home.path().join("Code");
        fs::create_dir_all(code.join("l/.lake")).unwrap();
        fs::write(code.join("l/lean-toolchain"), "").unwrap();
        fs::create_dir_all(code.join("plain/.lake")).unwrap();
        fs::create_dir_all(home.path().join(".elan/toolchains")).unwrap();
        let items = lean(home.path());
        let paths: Vec<_> = items.iter().map(|i| i.path.clone()).collect();
        assert_eq!(
            paths,
            vec![code.join("l/.lake"), home.path().join(".elan/toolchains")]
        );
        assert_eq!(items[1].safety, Safety::Review);
    }

    #[test]
    fn project_models_ignore_small_source_dirs() {
        let home = tempfile::tempdir().unwrap();
        let code = home.path().join("Code");
        fs::create_dir_all(code.join("app/src/models")).unwrap();
        fs::write(code.join("app/src/models/user.rs"), "").unwrap();
        fs::create_dir_all(code.join("ml/hf_cache")).unwrap();
        let found: Vec<_> = project_models(home.path())
            .into_iter()
            .map(|i| i.path)
            .collect();
        assert_eq!(found, vec![code.join("ml/hf_cache")]);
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
