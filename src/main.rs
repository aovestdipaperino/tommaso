//! tommaso, la scopa ficcanaso: sweeps the home folder for reclaimable disk space.

mod actions;
mod app;
mod fs_safe;
mod scan;
mod snapshots;
mod ui;
mod units;

use std::io::{self, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use clap::Parser;
use crossterm::event::{self, Event, KeyEventKind};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen, SetTitle,
};
use crossterm::ExecutableCommand;
use ratatui::prelude::CrosstermBackend;
use ratatui::Terminal;

use app::{App, SnapshotAction};

/// La scopa ficcanaso: find and delete what is eating your home folder.
#[derive(Debug, Parser)]
#[command(name = "tommaso", version, about)]
struct Cli {
    /// Home folder to sweep (defaults to $HOME).
    #[arg(long)]
    home: Option<PathBuf>,
    /// Report what would be deleted without touching anything.
    #[arg(long)]
    dry_run: bool,
}

type Tui = Terminal<CrosstermBackend<io::Stdout>>;

fn main() -> Result<()> {
    let cli = Cli::parse();
    let home = cli
        .home
        .or_else(dirs::home_dir)
        .context("cannot determine the home directory")?;
    let mut app = App::new(home, cli.dry_run);

    let _guard = TerminalGuard;
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = restore_terminal();
        previous_hook(info);
    }));
    let mut terminal = enter()?;
    let result = run(&mut terminal, &mut app);
    leave(&mut terminal)?;
    result?;
    if app.freed > 0 {
        println!(
            "tommaso {} ~{} allocated (actual free-space change may differ)",
            if app.dry_run {
                "would remove"
            } else {
                "removed"
            },
            units::bytes(app.freed)
        );
    }
    Ok(())
}

const TITLE: &str = "🧹 Tommaso";

static RAW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static ALT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static SAVED_TITLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[derive(Debug)]
struct TerminalGuard;
impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = restore_terminal();
    }
}

fn restore_terminal() -> io::Result<()> {
    use std::sync::atomic::Ordering::SeqCst;
    let mut error = None;
    let mut record = |result: io::Result<()>| {
        if let Err(e) = result {
            if error.is_none() {
                error = Some(e);
            }
        }
    };
    if RAW.swap(false, SeqCst) {
        record(disable_raw_mode());
    }
    if ALT.swap(false, SeqCst) {
        record(io::stdout().execute(LeaveAlternateScreen).map(|_| ()));
        record(io::stdout().execute(crossterm::cursor::Show).map(|_| ()));
    }
    if SAVED_TITLE.swap(false, SeqCst) {
        record(io::stdout().write_all(b"\x1B[23;0t"));
        record(io::stdout().flush());
    }
    error.map_or(Ok(()), Err)
}

fn enter() -> Result<Tui> {
    use std::sync::atomic::Ordering::SeqCst;
    let result = (|| -> Result<Tui> {
        enable_raw_mode()?;
        RAW.store(true, SeqCst);
        ALT.store(true, SeqCst);
        io::stdout().execute(EnterAlternateScreen)?;
        io::stdout().write_all(b"\x1B[22;0t")?;
        SAVED_TITLE.store(true, SeqCst);
        io::stdout().flush()?;
        io::stdout().execute(SetTitle(TITLE))?;
        Ok(Terminal::new(CrosstermBackend::new(io::stdout()))?)
    })();
    if result.is_err() {
        let _ = restore_terminal();
    }
    result
}

fn leave(_terminal: &mut Tui) -> Result<()> {
    restore_terminal()?;
    Ok(())
}

fn run(terminal: &mut Tui, app: &mut App) -> Result<()> {
    let mut free = free_space(&app.home);
    let mut last_df = Instant::now();
    while !app.should_quit {
        app.poll();
        if last_df.elapsed() > Duration::from_secs(5) {
            free = free_space(&app.home);
            last_df = Instant::now();
        }
        terminal.draw(|f| ui::draw(f, app, free))?;
        if event::poll(Duration::from_millis(100))? {
            if let Event::Key(k) = event::read()? {
                if k.kind == KeyEventKind::Press {
                    app.on_key(k);
                }
            }
        }
        if let Some(action) = app.pending_snapshot.take() {
            leave(terminal)?;
            let outcome = match action {
                SnapshotAction::Delete(dates) => snapshots::delete(&dates, app.dry_run),
                SnapshotAction::ThinAll => {
                    snapshots::thin(free.map_or(50 << 30, |f| f / 2), app.dry_run)
                }
            };
            println!("press enter to return to tommaso");
            let _ = io::stdin().read_line(&mut String::new());
            *terminal = enter()?;
            terminal.clear()?;
            app.snapshot_done(outcome.map_err(|e| e.to_string()));
        }
    }
    Ok(())
}

/// Free bytes on the volume holding `path`, via `df -k`.
fn free_space(path: &std::path::Path) -> Option<u64> {
    let out = std::process::Command::new("df")
        .arg("-k")
        .arg(path)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().nth(1)?;
    let avail_k: u64 = line.split_whitespace().nth(3)?.parse().ok()?;
    Some(avail_k * 1024)
}
