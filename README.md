<p align="center">
  <img src="assets/logo.svg" alt="tommaso logo: a broom with curious eyes peering at a folder" width="200">
</p>

<h1 align="center">tommaso</h1>

<p align="center"><em>La scopa ficcanaso</em>: the nosy broom that sweeps your home folder for reclaimable disk space.</p>

---

tommaso is a terminal UI for macOS that walks your home folder, finds what is eating your disk, groups it into categories, and lets you tick items and delete them. It can also thin or delete Time Machine local snapshots.

It began as a coding agent's survey of one developer's home folder. Instead of asking the agent to clean up again every few weeks, its findings were turned into a fixed set of sweeps with explicit safety levels, so the same cleanup now gives the same answer every time and needs no model at all.

## Install

tommaso needs a recent stable Rust toolchain.

```sh
cargo install --git https://github.com/aovestdipaperino/tommaso
```

Or from a clone:

```sh
git clone https://github.com/aovestdipaperino/tommaso
cd tommaso
cargo run --release
```

## Usage

```sh
tommaso                  # sweep $HOME
tommaso --dry-run        # show what would be removed, touch nothing
tommaso --home /Users/x  # sweep another home folder
```

Sweeps run on a worker thread and fill in as each one finishes, so the big categories show up while the slow ones are still being measured.

### Keys

| Key | Action |
| --- | --- |
| `j` / `k`, arrows | Move |
| `Tab`, `h` / `l` | Switch between categories and items |
| `g` / `G`, `PgUp` / `PgDn` | Jump |
| `Space` / `Enter` | Tick or untick the item |
| `+` | Expand a folder to tick individual children |
| `a` / `n` | Tick all **safe** items in the category / untick all |
| `d` | Delete ticked items (asks for confirmation) |
| `t` | Thin Time Machine local snapshots |
| `r` | Rescan |
| `[` / `]` | Scroll a long path |
| `q`, `Esc` | Quit |

## What it sweeps

Every item carries a safety level. **Safe** items are build output or caches that come back with a rebuild or a re-download. **Review** items may be user data or slow to restore, so look before you delete. **Sudo** items go through `sudo tmutil`. The `a` key only ever ticks safe items.

| Category | What it finds | Safety |
| --- | --- | --- |
| Rust build output | `target/` next to a `Cargo.toml` under `~/Code` | Safe |
| Node modules | `node_modules/` under `~/Code`, including deeply nested agent run workspaces | Safe |
| Web build output | `dist/`, `.next/`, `.nuxt/`, `.turbo/`, `.svelte-kit/` and friends next to a `package.json`; yarn, pnpm, bun, deno caches | Safe |
| Java & JVM | Gradle and Maven build dirs, `~/.gradle`, `~/.m2`, ivy, sbt, coursier, JetBrains caches | Safe |
| Python | Virtualenvs (next to a project, or holding a `pyvenv.cfg`) and tool caches; uv, pip, poetry, pipx caches; pyenv versions | Safe / Review |
| .NET | `bin/`, `obj/` next to a project file; NuGet and dotnet caches | Safe |
| Go | Module cache, build cache, `~/go/bin` | Safe |
| Lean | `.lake/` next to a lakefile, the mathlib cache; elan toolchains | Safe / Review |
| Xcode & simulators | DerivedData, device support, simulator and SwiftPM caches; Archives and simulator devices | Safe / Review |
| Android | Android caches; AVDs, system images, NDKs | Safe / Review |
| Package caches | Cargo, npm, Homebrew, Hugging Face, Playwright, Puppeteer and more | Safe |
| App caches | Children of `~/Library/Caches` over 50 MiB not already counted above | Safe |
| App support data | Claude desktop VM image, Chrome on-device model and download caches | Review |
| Code indexes | `.tokensave/` graph databases under `~/Code` | Review |
| ML models | Local model weights and KV caches over 100 MiB; `hf_cache/` and large `models/` dirs inside projects | Review |
| Containers & VMs | Docker and other app containers, large group containers | Review |
| Downloads | Installers of any age, anything untouched for 90 days | Review |
| Backup clutter | `*.bak`, `*.old`, `*.orig`, `.DS_Store` in the home root | Safe |
| Time Machine snapshots | `tmutil listlocalsnapshots /` | Sudo |

The sweeps are tuned to one machine's layout (projects under `~/Code`, searched to a depth of five, sixteen for `node_modules`). Adapting them to yours is a matter of editing the tables in `src/scan/mod.rs`; see `AGENTS.md` for the places a new sweep has to touch.

## How it stays safe

- **Sizes are allocated blocks**, not logical sizes, so APFS clones and sparse files count as they really occupy the disk.
- **Symlinks are never followed**, neither while measuring nor while deleting.
- **Deletion is handle-relative.** Each item records its device, inode and canonical parent at scan time and is re-verified before removal. Trees are removed with `openat(O_NOFOLLOW)` and `unlinkat` relative to an open directory, so a symlink swapped in after the scan cannot redirect the delete.
- **Nothing is removed without confirmation**, and `--dry-run` reports every removal without touching the disk.
- **Errors are per item.** Unreadable entries are counted and shown; an item that fails to delete stays in the list, unticked.
- **Snapshots suspend the TUI.** tommaso leaves the alternate screen and runs `sudo tmutil` in the real terminal, so you type your password into `sudo`, not into tommaso.

## Requirements

macOS only, by design: tommaso uses `df -k`, `tmutil` and `sudo`, and relies on APFS block accounting.

## The name

Tommaso is a household brand of brooms in Italy, and *ficcanaso* is someone who sticks their nose into everything. A broom that pokes into every corner of your home folder seemed to deserve the name. This project is not affiliated with the broom maker.

## License

[MIT](LICENSE)
