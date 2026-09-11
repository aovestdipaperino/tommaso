//! Application state and key handling.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::thread;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::actions::{self, DeleteMsg};
use crate::scan::{self, Category, Kind, Safety, ScanMsg};

/// Which pane has keyboard focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Categories,
    Items,
}

/// What the UI is doing right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Browsing,
    /// Asking to confirm deletion of `count` items totalling `bytes`.
    Confirm {
        count: usize,
        bytes: u64,
    },
    Deleting,
    /// Confirming a Time Machine action to run outside the TUI.
    ConfirmSnapshots(SnapshotAction),
}

/// A `tmutil` action the main loop must run after suspending the TUI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotAction {
    Delete(Vec<String>),
    ThinAll,
}

/// Whole TUI state.
#[derive(Debug)]
pub struct App {
    pub home: PathBuf,
    pub dry_run: bool,
    pub categories: Vec<Category>,
    pub cat_cursor: usize,
    pub item_cursor: usize,
    pub path_scroll: u16,
    pub pane: Pane,
    pub mode: Mode,
    pub status: String,
    pub scanning: Option<Kind>,
    pub freed: u64,
    pub should_quit: bool,
    /// Set when the user confirmed a snapshot action; consumed by `main`.
    pub pending_snapshot: Option<SnapshotAction>,
    scan_rx: Option<Receiver<ScanMsg>>,
    delete_rx: Option<Receiver<DeleteMsg>>,
    expansion: Option<FolderLoad>,
    scan_error: Option<String>,
    delete_errors: Vec<String>,
}

#[derive(Debug)]
struct FolderLoad {
    kind: Kind,
    path: PathBuf,
    rx: Receiver<std::io::Result<Vec<scan::Item>>>,
}

impl App {
    /// Creates the app and kicks off the first scan.
    #[must_use]
    pub fn new(home: PathBuf, dry_run: bool) -> Self {
        let mut app = Self {
            home,
            dry_run,
            categories: Vec::new(),
            cat_cursor: 0,
            item_cursor: 0,
            path_scroll: 0,
            pane: Pane::Categories,
            mode: Mode::Browsing,
            status: String::new(),
            scanning: None,
            freed: 0,
            should_quit: false,
            pending_snapshot: None,
            scan_rx: None,
            delete_rx: None,
            expansion: None,
            scan_error: None,
            delete_errors: Vec::new(),
        };
        app.rescan();
        app
    }

    /// Discards results and starts a new scan on a worker thread.
    pub fn rescan(&mut self) {
        self.scan_error = None;
        self.scanning = None;
        self.expansion = None;
        self.categories.clear();
        self.cat_cursor = 0;
        self.item_cursor = 0;
        self.status = "scanning…".into();
        let (tx, rx) = mpsc::channel();
        let home = self.home.clone();
        thread::spawn(move || scan::scan_all(&home, &tx));
        self.scan_rx = Some(rx);
    }

    /// Drains worker channels; call once per UI tick.
    pub fn poll(&mut self) {
        self.poll_expansion();
        if let Some(rx) = &self.scan_rx {
            let mut done = false;
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    ScanMsg::Started(k) => self.scanning = Some(k),
                    ScanMsg::Done(c) => self.categories.push(c),
                    ScanMsg::Error(error) => self.scan_error = Some(error),
                    ScanMsg::Finished => done = true,
                }
            }
            if done {
                self.scan_rx = None;
                self.scanning = None;
                let errors: u64 = self.categories.iter().map(|c| c.errors).sum();
                self.status = format!(
                    "found ~{} in {} categories ({errors} scan errors)",
                    crate::units::bytes(self.total_found()),
                    self.categories.len()
                );
                if let Some(error) = &self.scan_error {
                    let _ = write!(self.status, "; {error}");
                }
            }
        }
        if let Some(rx) = &self.delete_rx {
            let mut msgs = Vec::new();
            while let Ok(msg) = rx.try_recv() {
                msgs.push(msg);
            }
            let mut done = false;
            for msg in msgs {
                match msg {
                    DeleteMsg::Removing(p) => self.status = format!("removing {}", p.display()),
                    DeleteMsg::Removed { path, bytes } => {
                        self.freed += bytes;
                        self.drop_item(&path, bytes);
                    }
                    DeleteMsg::Failed { path, error } => {
                        self.status = format!("failed {}: {error}", path.display());
                        self.delete_errors.push(self.status.clone());
                        self.untick(&path);
                    }
                    DeleteMsg::Finished => done = true,
                }
            }
            if done {
                self.delete_rx = None;
                self.mode = Mode::Browsing;
                self.status = format!(
                    "{}removed ~{} allocated this session",
                    if self.dry_run {
                        "[dry-run] would have "
                    } else {
                        ""
                    },
                    crate::units::bytes(self.freed)
                );
                if let Some(error) = self.delete_errors.last() {
                    let _ = write!(
                        self.status,
                        "; {} failure(s): {error}",
                        self.delete_errors.len()
                    );
                }
            }
        }
    }

    /// Sum over every category.
    #[must_use]
    pub fn total_found(&self) -> u64 {
        self.categories.iter().map(Category::total).sum()
    }

    /// Sum of ticked items over every category.
    #[must_use]
    pub fn total_ticked(&self) -> u64 {
        self.categories.iter().map(Category::ticked).sum()
    }

    /// Currently highlighted category, if any.
    #[must_use]
    pub fn current(&self) -> Option<&Category> {
        self.categories.get(self.cat_cursor)
    }

    fn current_mut(&mut self) -> Option<&mut Category> {
        self.categories.get_mut(self.cat_cursor)
    }

    fn drop_item(&mut self, path: &std::path::Path, bytes: u64) {
        for c in &mut self.categories {
            c.remove_path(path, bytes);
        }
        self.clamp();
    }

    fn untick(&mut self, path: &std::path::Path) {
        for c in &mut self.categories {
            if let Some(item) = c.find_item_mut(path) {
                item.set_ticked(false);
            }
        }
    }

    fn item_count(&self) -> usize {
        self.current().map_or(0, |c| c.visible_items().len())
    }

    fn expand_folder(&mut self) {
        if self.pane != Pane::Items {
            return;
        }
        let Some(cat) = self.current() else { return };
        let Some(&(item, _)) = cat.visible_items().get(self.item_cursor) else {
            return;
        };
        if !item.is_dir || cat.kind == Kind::Snapshots {
            return;
        }
        let path = item.path.clone();
        if item.children.is_some() {
            let item = self.current_mut().unwrap().find_item_mut(&path).unwrap();
            item.expanded = !item.expanded;
            self.clamp();
            return;
        }
        if self.expansion.is_some() {
            self.status = "folder contents are still loading…".into();
            return;
        }
        let (kind, safety, note) = (cat.kind, item.safety, item.note.clone());
        let (tx, rx) = mpsc::channel();
        let worker_path = path.clone();
        thread::spawn(move || {
            let _ = tx.send(scan::Item::load_children(&worker_path, safety, &note));
        });
        self.status = format!("loading {}…", path.display());
        self.expansion = Some(FolderLoad { kind, path, rx });
    }

    fn poll_expansion(&mut self) {
        let Some(load) = &self.expansion else { return };
        let result = match load.rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(std::io::Error::other("folder worker disconnected"))
            }
        };
        let load = self.expansion.take().unwrap();
        match result {
            Ok(mut children) => {
                if let Some(cat) = self.categories.iter_mut().find(|c| c.kind == load.kind) {
                    if let Some(item) = cat.find_item_mut(&load.path) {
                        for child in &mut children {
                            child.set_ticked(item.ticked);
                            child.writable_cache = item.writable_cache;
                        }
                        let errors: u64 = children.iter().map(|child| child.errors).sum();
                        self.status = format!(
                            "{} entries ({errors} unreadable entries skipped)",
                            children.len()
                        );
                        item.children = Some(children);
                        item.expanded = true;
                    }
                }
            }
            Err(error) => self.status = format!("cannot expand {}: {error}", load.path.display()),
        }
        self.clamp();
    }

    fn clamp(&mut self) {
        if self.cat_cursor >= self.categories.len() {
            self.cat_cursor = self.categories.len().saturating_sub(1);
        }
        let n = self.item_count();
        if self.item_cursor >= n {
            self.item_cursor = n.saturating_sub(1);
        }
    }

    /// Handles one key press.
    pub fn on_key(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.should_quit = true;
            return;
        }
        match self.mode.clone() {
            Mode::Confirm { .. } => match key.code {
                KeyCode::Char('y') | KeyCode::Enter => self.start_delete(),
                _ => self.mode = Mode::Browsing,
            },
            Mode::ConfirmSnapshots(action) => match key.code {
                KeyCode::Char('y') | KeyCode::Enter => {
                    self.pending_snapshot = Some(action);
                    self.mode = Mode::Browsing;
                }
                _ => self.mode = Mode::Browsing,
            },
            Mode::Deleting => {}
            Mode::Browsing => self.on_browse_key(key),
        }
    }

    fn on_browse_key(&mut self, key: KeyEvent) {
        if !matches!(key.code, KeyCode::Char('[' | ']')) {
            self.path_scroll = 0;
        }
        match key.code {
            KeyCode::Char('[') => self.path_scroll = self.path_scroll.saturating_sub(1),
            KeyCode::Char(']') => self.path_scroll = self.path_scroll.saturating_add(1),
            KeyCode::Char('q') | KeyCode::Esc => self.should_quit = true,
            KeyCode::Tab | KeyCode::Left | KeyCode::Right | KeyCode::Char('h' | 'l') => {
                self.pane = match self.pane {
                    Pane::Categories => Pane::Items,
                    Pane::Items => Pane::Categories,
                };
            }
            KeyCode::Down | KeyCode::Char('j') => self.move_cursor(1),
            KeyCode::Up | KeyCode::Char('k') => self.move_cursor(-1),
            KeyCode::PageDown => self.move_cursor(10),
            KeyCode::PageUp => self.move_cursor(-10),
            KeyCode::Home | KeyCode::Char('g') => self.jump(0),
            KeyCode::End | KeyCode::Char('G') => self.jump(usize::MAX),
            KeyCode::Char(' ') | KeyCode::Enter => self.toggle(),
            KeyCode::Char('+') => self.expand_folder(),
            KeyCode::Char('a') => self.tick_safe(true),
            KeyCode::Char('n') => self.tick_safe(false),
            KeyCode::Char('d') => self.ask_delete(),
            KeyCode::Char('t') => self.ask_thin(),
            KeyCode::Char('r') => self.rescan(),
            _ => {}
        }
    }

    fn move_cursor(&mut self, delta: isize) {
        let (cur, len) = match self.pane {
            Pane::Categories => (self.cat_cursor, self.categories.len()),
            Pane::Items => (self.item_cursor, self.item_count()),
        };
        if len == 0 {
            return;
        }
        let next = if delta < 0 {
            cur.saturating_sub(delta.unsigned_abs())
        } else {
            cur.saturating_add(delta.unsigned_abs())
        }
        .min(len - 1);
        match self.pane {
            Pane::Categories => {
                self.cat_cursor = next;
                self.item_cursor = 0;
            }
            Pane::Items => self.item_cursor = next,
        }
    }

    fn jump(&mut self, to: usize) {
        match self.pane {
            Pane::Categories => {
                self.cat_cursor = to.min(self.categories.len().saturating_sub(1));
                self.item_cursor = 0;
            }
            Pane::Items => {
                self.item_cursor = to.min(self.item_count().saturating_sub(1));
            }
        }
    }

    fn toggle(&mut self) {
        match self.pane {
            Pane::Categories => self.pane = Pane::Items,
            Pane::Items => {
                let path = self.current().and_then(|c| {
                    c.visible_items()
                        .get(self.item_cursor)
                        .map(|(item, _)| item.path.clone())
                });
                if let Some(path) = path {
                    self.current_mut().unwrap().toggle_path(&path);
                }
                self.move_cursor(1);
            }
        }
    }

    /// Ticks (or unticks) every item in the current category. When ticking, only
    /// `Safe` items are affected, so `Review` items are always a conscious choice.
    fn tick_safe(&mut self, on: bool) {
        if let Some(c) = self.current_mut() {
            for i in &mut c.items {
                if !on || i.safety == Safety::Safe {
                    i.set_ticked(on);
                }
            }
        }
    }

    fn ticked_targets(&self) -> Vec<(PathBuf, u64)> {
        let mut targets = Vec::new();
        for item in self
            .categories
            .iter()
            .filter(|c| c.kind != Kind::Snapshots)
            .flat_map(|c| &c.items)
        {
            item.targets(&mut targets);
        }
        targets
    }

    fn ask_delete(&mut self) {
        let snaps: Vec<String> = self
            .categories
            .iter()
            .filter(|c| c.kind == Kind::Snapshots)
            .flat_map(|c| c.items.iter())
            .filter(|i| i.ticked)
            .map(|i| i.path.to_string_lossy().into_owned())
            .collect();
        if !snaps.is_empty() && self.current().is_some_and(|c| c.kind == Kind::Snapshots) {
            self.mode = Mode::ConfirmSnapshots(SnapshotAction::Delete(snaps));
            return;
        }
        let targets = self.ticked_targets();
        if targets.is_empty() {
            self.status = "nothing ticked (space to tick, a for all safe items)".into();
            return;
        }
        self.mode = Mode::Confirm {
            count: targets.len(),
            bytes: targets.iter().map(|t| t.1).sum(),
        };
    }

    fn ask_thin(&mut self) {
        if self.current().is_some_and(|c| c.kind == Kind::Snapshots) {
            self.mode = Mode::ConfirmSnapshots(SnapshotAction::ThinAll);
        } else {
            self.status = "t works on the Time Machine snapshots category".into();
        }
    }

    fn start_delete(&mut self) {
        self.delete_errors.clear();
        self.expansion = None;
        let targets = self
            .ticked_targets()
            .into_iter()
            .map(|(path, bytes)| {
                let item = self
                    .categories
                    .iter_mut()
                    .find_map(|c| c.find_item_mut(&path));
                actions::Target {
                    path: path.clone(),
                    bytes,
                    identity: item.as_ref().and_then(|i| i.identity.clone()),
                    writable_cache: item.is_some_and(|i| i.writable_cache),
                }
            })
            .collect();
        let (tx, rx) = mpsc::channel();
        let dry = self.dry_run;
        thread::spawn(move || actions::delete_all(targets, dry, &tx));
        self.delete_rx = Some(rx);
        self.mode = Mode::Deleting;
    }

    /// Records the outcome of a snapshot action run by `main`.
    pub fn snapshot_done(&mut self, result: Result<(), String>) {
        self.status = match result {
            Ok(()) => "tmutil finished; rescanning".into(),
            Err(e) => format!("tmutil: {e}"),
        };
        let snapshots = match crate::snapshots::list() {
            Ok(snapshots) => snapshots,
            Err(error) => {
                let _ = write!(self.status, "; cannot refresh snapshots: {error}");
                return;
            }
        };
        if let Some(c) = self
            .categories
            .iter_mut()
            .find(|c| c.kind == Kind::Snapshots)
        {
            c.items = snapshots
                .into_iter()
                .map(|s| scan::Item {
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
                .collect();
        }
        self.clamp();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEvent;
    use std::time::{Duration, Instant};

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn wait_scan(app: &mut App) {
        let start = Instant::now();
        while app.scan_rx.is_some() && start.elapsed() < Duration::from_secs(10) {
            app.poll();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(app.scan_rx.is_none(), "scan did not finish");
    }

    fn wait_expansion(app: &mut App) {
        let start = Instant::now();
        while app.expansion.is_some() && start.elapsed() < Duration::from_secs(10) {
            app.poll();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(app.expansion.is_none(), "folder did not load");
    }

    #[test]
    fn completion_preserves_delete_and_scan_errors() {
        let home = tempfile::tempdir().unwrap();
        let mut app = App::new(home.path().to_path_buf(), false);
        wait_scan(&mut app);
        let (tx, rx) = mpsc::channel();
        app.scan_rx = Some(rx);
        tx.send(ScanMsg::Error("snapshot listing failed".into()))
            .unwrap();
        tx.send(ScanMsg::Finished).unwrap();
        app.poll();
        assert!(app.status.contains("snapshot listing failed"));
        let (tx, rx) = mpsc::channel();
        app.delete_rx = Some(rx);
        app.mode = Mode::Deleting;
        tx.send(DeleteMsg::Failed {
            path: home.path().join("missing"),
            error: "permission denied".into(),
        })
        .unwrap();
        tx.send(DeleteMsg::Finished).unwrap();
        app.poll();
        assert_eq!(app.mode, Mode::Browsing);
        assert!(app.status.contains("1 failure(s)"));
        assert!(app.status.contains("permission denied"));
    }

    #[test]
    fn expand_select_child_and_delete_only_that_child() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("Code/p");
        let target = project.join("target");
        std::fs::create_dir_all(target.join("nested")).unwrap();
        std::fs::write(project.join("Cargo.toml"), "").unwrap();
        std::fs::write(target.join("nested/keep"), "keep").unwrap();
        let victim = target.join("remove");
        std::fs::write(&victim, vec![1; 8192]).unwrap();
        let mut app = App::new(home.path().to_path_buf(), false);
        wait_scan(&mut app);
        let before = app.total_found();
        app.on_key(key('+')); // No expansion from the categories pane.
        assert!(app.expansion.is_none());
        app.on_key(key(' '));
        app.on_key(key('+'));
        wait_expansion(&mut app);
        assert_eq!(app.item_count(), 3);
        assert_eq!(app.total_found(), before);
        app.item_cursor = app
            .current()
            .unwrap()
            .visible_items()
            .iter()
            .position(|(item, _)| item.path == victim)
            .unwrap();
        app.on_key(key(' '));
        let targets = app.ticked_targets();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].0, victim);
        assert_eq!(app.total_ticked(), targets[0].1);
        app.item_cursor = 0;
        app.on_key(key('+'));
        assert_eq!(app.item_count(), 1);
        assert_eq!(app.ticked_targets(), targets);
        app.on_key(key('d'));
        assert_eq!(
            app.mode,
            Mode::Confirm {
                count: 1,
                bytes: targets[0].1
            }
        );
        app.on_key(key('y'));
        let start = Instant::now();
        while app.mode == Mode::Deleting && start.elapsed() < Duration::from_secs(5) {
            app.poll();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(app.mode, Mode::Browsing);
        assert!(!victim.exists());
        assert!(target.join("nested/keep").exists());
        assert_eq!(app.total_found(), before - targets[0].1);
        assert_eq!(app.total_ticked(), 0);
        app.on_key(key('+'));
        assert_eq!(app.item_count(), 2);
    }

    #[test]
    fn tick_confirm_dry_run_flow() {
        let home = tempfile::tempdir().unwrap();
        let code = home.path().join("Code/p");
        std::fs::create_dir_all(code.join("target")).unwrap();
        std::fs::write(code.join("Cargo.toml"), "").unwrap();
        std::fs::write(code.join("target/big"), vec![0u8; 5000]).unwrap();
        let mut app = App::new(home.path().to_path_buf(), true);
        wait_scan(&mut app);
        assert_eq!(app.categories.len(), Kind::ALL.len());
        app.on_key(key('a'));
        assert!(app.total_ticked() > 0);
        app.on_key(key('d'));
        assert!(matches!(app.mode, Mode::Confirm { count: 1, .. }));
        app.on_key(key('y'));
        let start = Instant::now();
        while app.mode == Mode::Deleting && start.elapsed() < Duration::from_secs(5) {
            app.poll();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(app.mode, Mode::Browsing);
        assert!(app.freed > 0);
        assert!(code.join("target/big").exists(), "dry run must not delete");
        assert!(!app.should_quit);
        app.on_key(key('G'));
        assert!(!app.should_quit);
    }
}
