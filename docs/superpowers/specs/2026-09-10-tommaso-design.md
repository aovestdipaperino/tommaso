# tommaso, la scopa ficcanaso — design

A single-binary Rust TUI (ratatui + crossterm) that sweeps the home folder for
reclaimable disk space, groups findings into categories tailored to this
machine, lets the user tick items and delete them, and can thin or delete
Time Machine local snapshots.

## Categories (sweeps)

Derived from a survey of `~` on 2026-09-10 (disk 1.8 TB, 314 GB free):

| Category | What it finds | Safety |
|---|---|---|
| Rust build output | `target/` dirs with a sibling `Cargo.toml` under `~/Code` (depth ≤ 5), incl. `.tokensave/target`. 22 dirs, ~856 GB | Safe (rebuildable) |
| Node modules | `node_modules/` under `~/Code` (depth ≤ 16, so agent run workspaces such as `runs/**/ws/.opencode/node_modules` are found) | Safe |
| Web build output | `dist/`, `.next/`, `.nuxt/`, `.turbo/`, `.parcel-cache/`, `.angular/`, `.svelte-kit/`, `storybook-static/` next to a `package.json`; yarn/pnpm/bun/deno caches | Safe |
| Java & JVM | `build/`, `.gradle/`, `out/` next to Gradle files, `target/` next to `pom.xml`; `~/.gradle/{caches,wrapper/dists,daemon}`, `~/.m2/repository`, ivy, sbt, coursier, JetBrains caches | Safe |
| Python | `.venv/`, `venv/` next to a Python project marker or containing `pyvenv.cfg`; `.tox/`, `.nox/`, `.mypy_cache/`, `.pytest_cache/`, `.ruff_cache/` next to a Python project marker; uv, pip, poetry, pipx, pre-commit, conda caches (Safe); `~/.venvs`, pipx venvs, pyenv versions (Review) | Safe / Review |
| .NET | `bin/`, `obj/` next to a `.csproj`/`.fsproj`/`.sln`; NuGet and dotnet caches | Safe |
| Go | `~/go/pkg/mod`, go-build cache, `~/go/bin` | Safe |
| Lean | `.lake/` next to `lakefile.lean`/`lakefile.toml`/`lean-toolchain`, `~/.cache/mathlib` (Safe); `~/.elan/toolchains` (Review) | Safe / Review |
| Xcode & simulators | DerivedData, device support, simulator caches, SwiftPM cache, `.build/` next to `Package.swift` (Safe); Archives, simulator devices, device logs (Review) | Safe / Review |
| Android | `~/.android/{cache,build-cache}`, Android Studio caches (Safe); AVDs, SDK system images, platforms, NDKs (Review) | Safe / Review |
| Package caches | Cargo registry/git, npm, puppeteer, huggingface, Homebrew, playwright, platformio, rustup downloads | Safe |
| App caches | Each child of `~/Library/Caches` ≥ 50 MB (kache 48 GB, browsers, …) | Safe (apps rebuild) |
| App support data | Claude desktop `vm_bundles`; Chrome `OptGuideOnDeviceModel`, `component_crx_cache`, `extensions_crx_cache` under `~/Library/Application Support` | Review |
| Code indexes | `.tokensave/` dirs under `~/Code` (depth ≤ 5) holding a `*.db` and no `Cargo.toml` | Review |
| ML models | Children of `~/.plank`, `~/.mex`, `~/models`, `~/.plank/kvcache*` ≥ 100 MB; `hf_cache/` under `~/Code`; `models/` under `~/Code` ≥ 500 MB | Review |
| Containers & VMs | Docker Desktop, Whisky, Draw Things, Filmora containers; `~/Library/Group Containers/*` ≥ 1 GB (WhatsApp) | Review |
| Downloads | Installers (`.dmg`, `.pkg`, `.zip`, `.iso`) any age; anything else untouched > 90 days | Review |
| Backup clutter | `~/*.bak*`, `~/*.backup`, `~/*.old`, `~/*.orig`, `~/.DS_Store` | Safe |
| Time Machine snapshots | `tmutil listlocalsnapshots /` | Sudo |

Language sweeps share one finder: a directory name plus marker files that must
exist in its parent (`project_outputs`). Fixed home-relative paths that may or
may not exist go through `fixed_paths`. Caches claimed by a language sweep are
excluded from the App caches sweep so nothing is counted twice.

Sizes are allocated blocks (`st_blocks * 512`), so APFS clones and sparse
files are counted as they actually occupy the disk. Symlinks are not followed.

## Architecture

- `scan/` — `Category`, `Item`, `Safety`; `scan_all()` runs on a worker thread and
  streams one `ScanMsg::Category` per finished sweep over an `mpsc` channel so
  the UI fills in progressively. `du.rs` sums allocated size with `jwalk`
  (parallel walk).
- `snapshots.rs` — parse `tmutil listlocalsnapshots`, build the `sudo tmutil
  deletelocalsnapshots <date>` and `thinlocalsnapshots` commands.
- `actions.rs` — deletion worker: `remove_dir_all`/`remove_file` per ticked
  item, streaming progress; honours `--dry-run`.
- `app.rs` — state (categories, cursor, ticks, mode: Browsing / Confirm /
  Deleting / Snapshots), key handling.
- `ui.rs` — layout: header (free space, total found, ticked total), left
  category list, right item table, footer help/status, confirm modal.
- `units.rs` — human sizes and ages.

## Interaction

`j/k` or arrows move, `Tab` swaps pane, `Space` ticks, `a` ticks all safe
items in the category, `d` opens confirm for ticked items, `y` confirms,
`r` rescans, `t` on the snapshot category runs `sudo tmutil` after leaving the
alternate screen (password typed in the terminal), `q` quits.

## Error handling

Scan errors (permission denied, vanished file) are skipped and counted; the
footer shows the count. Deletion errors are reported per item and leave the
item in the list. Programming bugs panic; I/O returns `Result`.

## Testing

Unit tests for `units`, snapshot output parsing, Downloads age/installer
classification, and `target/` detection against a temp tree.
