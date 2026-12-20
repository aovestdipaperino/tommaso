# AGENTS.md

This file provides guidance to the agent when working with code in this repository.

## Build, lint, and test

```sh
cargo build          # debug build
cargo run            # run the TUI (defaults to $HOME)
cargo test           # all unit tests (35, all in-module #[cfg(test)])
cargo clippy --all-targets
```

- Lints are configured in `Cargo.toml` (`[lints.rust]` and `[lints.clippy]`): pedantic and perf are `warn` with `priority = -1`, so they do not fail the build. Use `cargo clippy --all-targets -- -D warnings` when you want them enforced.
- There is no CI, Makefile, or script; `cargo` is the only entry point.

## Architecture

Single-binary Rust TUI (ratatui + crossterm) that sweeps the home folder for reclaimable disk space. macOS-specific by design.

- `main.rs` — CLI (`--home`, `--dry-run`), terminal enter/leave, the main loop, free-space via `df -k`, and the snapshot-action handoff.
- `app.rs` — whole TUI state (`App`), key handling, and the mode machine (Browsing / Confirm / Deleting / ConfirmSnapshots). Drains worker channels once per UI tick via `poll()`.
- `scan/` — the 19 sweeps. `scan_all()` runs on a worker thread and streams `ScanMsg::Started/Done/Finished` over an `mpsc` channel so the UI fills in progressively. `du.rs` measures allocated size with `jwalk` (parallel, no symlink follow).
- `snapshots.rs` — parse `tmutil listlocalsnapshots`, build `sudo tmutil deletelocalsnapshots` / `thinlocalsnapshots` commands.
- `actions.rs` — deletion worker (`remove_dir_all`/`remove_file` per ticked item), streaming `DeleteMsg` progress.
- `ui.rs` — ratatui layout: header, category list, item table, footer, confirm modal.
- `units.rs` — human byte/age formatting.

The design spec at `docs/superpowers/specs/2026-09-10-tommaso-design.md` is the authoritative list of categories, safety levels, and keyboard bindings. Keep it in sync when sweeps or interactions change.

## Setup and environment

- No environment variables are required. The home folder defaults to `dirs::home_dir()`; override with `--home <path>`.
- macOS-only runtime dependencies: `df -k`, `tmutil`, and `sudo`. Time Machine actions require sudo and a cooked-mode terminal (the TUI suspends to the alternate screen first).

## Gotchas and workflow quirks

- **macOS-only code paths.** `du.rs` uses `std::os::unix::fs::MetadataExt` (`st_blocks * 512`); `main.rs` parses `df -k` output (line 1, field 3). Do not assume Linux/Windows portability.
- **Sizes are allocated bytes, not logical size.** APFS clones and sparse files count as they actually occupy disk. Symlinks are never followed.
- **Sweeps are hardcoded to this machine's home layout** (`~/Code` depth ≤ 5, ≤ 16 for `node_modules`, `~/Library/Caches`, `~/Downloads`, etc.). Adding a sweep means touching several places: a `Kind` variant, the `Kind::ALL` array (display order), `title()`/`blurb()`, the `scan_all()` match arm, and the UI list order.
- **Language sweeps share one finder.** `project_outputs` matches a directory name plus marker files in its parent; `fixed_paths` handles home-relative paths. Caches claimed by a language sweep are excluded from the App caches sweep so nothing is counted twice.
- **Worker threads + channels.** Scans and deletions run off the UI thread. The UI must call `app.poll()` every tick and drain channels with `try_recv`; `rescan()` spawns a fresh scan and replaces `scan_rx`.
- **Snapshot actions suspend the TUI.** `main` leaves the alternate screen, runs `sudo tmutil` interactively (password typed in the terminal), waits for Enter, then re-enters and clears the terminal. `pending_snapshot` is consumed by `main`, not by `app`.
- **`--dry-run` reports removals without touching anything**; the `freed` counter still increments, and the status line is prefixed `[dry-run]`.
- **Error handling is per-item.** Scan errors are skipped and counted (footer shows the count); delete failures untick the item and leave it in the list. Programming bugs panic; I/O returns `Result`.
- **Tests use `tempfile` temp dirs.** The `app` test waits up to 10 s for a scan to finish; keep that in mind if you add slow sweeps.
- **Clippy allowances are intentional.** `module_name_repetitions` and `cast_precision_loss` are allowed globally; `clutter()` carries `#[allow(clippy::case_sensitive_file_extension_comparisons)]` because the filename is already lower-cased.
