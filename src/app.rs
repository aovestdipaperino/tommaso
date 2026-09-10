//! Application state and key handling.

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
            pane: Pane::Categories,
            mode: Mode::Browsing,
            status: String::new(),
            scanning: None,
            freed: 0,
            should_quit: false,
            pending_snapshot: None,
            scan_rx: None,
            delete_rx: None,
        };
        app.rescan();
        app
    }

    /// Discards results and starts a new scan on a worker thread.
    pub fn rescan(&mut self) {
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
        if let Some(rx) = &self.scan_rx {
            let mut done = false;
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    ScanMsg::Started(k) => self.scanning = Some(k),
                    ScanMsg::Done(c) => self.categories.push(c),
                    ScanMsg::Finished => done = true,
                }
            }
            if done {
                self.scan_rx = None;
                self.scanning = None;
                let errors: u64 = self.categories.iter().map(|c| c.errors).sum();
                self.status = format!(
                    "found {} reclaimable in {} categories ({errors} unreadable entries skipped)",
                    crate::units::bytes(self.total_found()),
                    self.categories.len()
                );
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
                        self.drop_item(&path);
                    }
                    DeleteMsg::Failed { path, error } => {
                        self.status = format!("failed {}: {error}", path.display());
                        self.untick(&path);
                    }
                    DeleteMsg::Finished => done = true,
                }
            }
            if done {
                self.delete_rx = None;
                self.mode = Mode::Browsing;
                self.status = format!(
                    "{}freed {} this session",
                    if self.dry_run {
                        "[dry-run] would have "
                    } else {
                        ""
                    },
                    crate::units::bytes(self.freed)
                );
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

    fn drop_item(&mut self, path: &PathBuf) {
        for c in &mut self.categories {
            c.items.retain(|i| &i.path != path);
        }
        self.clamp();
    }

    fn untick(&mut self, path: &PathBuf) {
        for c in &mut self.categories {
            for i in &mut c.items {
                if &i.path == path {
                    i.ticked = false;
                }
            }
        }
    }

    fn clamp(&mut self) {
        if self.cat_cursor >= self.categories.len() {
            self.cat_cursor = self.categories.len().saturating_sub(1);
        }
        let n = self.current().map_or(0, |c| c.items.len());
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
        match key.code {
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
            Pane::Items => (
                self.item_cursor,
                self.current().map_or(0, |c| c.items.len()),
            ),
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
                self.item_cursor = to.min(
                    self.current()
                        .map_or(0, |c| c.items.len())
                        .saturating_sub(1),
                );
            }
        }
    }

    fn toggle(&mut self) {
        match self.pane {
            Pane::Categories => self.pane = Pane::Items,
            Pane::Items => {
                let idx = self.item_cursor;
                if let Some(item) = self.current_mut().and_then(|c| c.items.get_mut(idx)) {
                    item.ticked = !item.ticked;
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
                    i.ticked = on;
                }
            }
        }
    }

    fn ticked_targets(&self) -> Vec<(PathBuf, u64)> {
        self.categories
            .iter()
            .filter(|c| c.kind != Kind::Snapshots)
            .flat_map(|c| c.items.iter())
            .filter(|i| i.ticked)
            .map(|i| (i.path.clone(), i.size()))
            .collect()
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
        let targets = self.ticked_targets();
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
        if let Some(c) = self
            .categories
            .iter_mut()
            .find(|c| c.kind == Kind::Snapshots)
        {
            c.items = crate::snapshots::list()
                .unwrap_or_default()
                .into_iter()
                .map(|s| scan::Item {
                    path: PathBuf::from(s),
                    bytes: None,
                    modified: None,
                    note: "sudo tmutil deletelocalsnapshots".into(),
                    safety: Safety::Sudo,
                    ticked: false,
                    errors: 0,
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
