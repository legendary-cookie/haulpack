# HaulPack — Pure-Native ETS2 & ATS Modpack Manager

**HaulPack `v1.3.0`** is a fast, standalone Windows desktop app (`HaulPack.exe`, ~7.6 MB, pure-native Rust + `eframe`/`egui` — no Electron, no WebView2, no Node.js) inspired by Modrinth and CurseForge for **Euro Truck Simulator 2 (ETS2)** and **American Truck Simulator (ATS)**.

## What's New in v1.3.0
- **Archive Virtual Filesystem Browser & SII Conflict Diff Viewer**: Browse internal files inside `.zip`, unpacked folder, and HashFS v1/v2 `.scs` mods directly in Mod Details, and click **Compare Diff** on any overlapping file in Conflict Diagnostics for inline winner-vs-overridden diffs.
- **Convoy Dedicated Server (`server_packages.sii`) Export & Full `.haulpack.json` Fingerprints**: 4th Share tab exporting sanitized `server_packages.sii` with 100-mod Convoy cap validation, plus enriched `.haulpack.json` round-tripping full SHA-256 fingerprints (`Convoy Ready`).
- **Pack-to-Pack Compare & Merge**: Compare any two modpacks (Added / Removed / Order Diffs) and merge missing mods or prepend reusable sub-packs as a top layer.
- **`config.cfg` Guard & Custom Launch Profiles**: Inspect and atomically fix `g_save_format`, `r_buffer_page_size`, `g_developer`, and `g_console` (with UUID-stamped backups & running-game guard), plus validated custom Steam launch flags.
- **Profile Cloner, Portable Mode & Linux/Steam Deck Discovery**: Atomically clone local ETS2/ATS profiles (with hex folder creation & `profile_name` rewrite), run in portable mode (`--portable` or adjacent `portable.txt` -> `./haulpack_data/`), plus XDG/Steam Deck paths and manual GitHub Releases update check.
- **Hardening & Performance**: Full HashFS v2 multi-metadata chain support (correctly handling `0x01` texture entries + checked arithmetic), single-walk directory scanning, `ScsC` `.sii` decryption in Paste Modal **Load File**, direct Win32 `ShellExecuteW` URL launching, bounded PNG/image bomb decoding limits, LIS-based reorder counts, Shift-click / `Alt+Up/Down` / drag auto-scroll load-order controls, and hardened backup pruning containment.

## Download
Download the latest portable `HaulPack.exe` (with `.sha256` checksum) from [GitHub Releases](https://github.com/legendary-cookie/haulpack/releases/latest) — no installation required.

## Screenshots

### Load-Order Workspace
![HaulPack Load-Order Workspace](docs/screenshots/workspace.png)

### Mod Library (ZIP, Folder & Native HashFS v1/v2)
![HaulPack Mod Library](docs/screenshots/library.png)

### Crash & Error Analyzer
![HaulPack Crash & Error Analyzer](docs/screenshots/crashlog.png)

## Supported Features Matrix

| Area | Status | Details |
|---|---|---|
| **SCS# HashFS v1 & v2 Archives** | Supported | Native pure-Rust CityHash64 v1.0.3 reader extracts `manifest.sii`, descriptions, thumbnails, and internal file paths directly from `.scs` HashFS v1 & v2 mods |
| **ZIP & Directory Mods** | Supported | Streaming Central Directory scanning for 4 GB+ `.scs`/`.zip` files and unpacked folders |
| **Convoy Sync & Share Codes** | Supported | Honest 3-state readiness (**Convoy Ready** / **Partially Verified** / **Not Ready**) with non-blocking background full SHA-256 hashing, persistent disk hash cache, automatic recipient-side verification, cross-game share import blocking (with 1-click game switch), and bounded 2 MiB decode cap |
| **Steam Workshop Integration** | Supported | Live background metadata & pending update badges (`GetPublishedFileDetails`) + 1-click **Workshop Collection Importer** (`GetCollectionDetails`) |
| **Dependency & Order Engine** | Supported | File-based custom truck & owned trailer dependency detection, ProMods (`Def -> Map -> Models -> Media -> Assets`) & patch-order validation, plus topological **Auto-Sort** |
| **Downloads Watcher** | Supported | Auto-detects `.scs`, `.zip`, `.7z`, and `.rar` bundles in Downloads with locale-safe `tar -tvf` validation, glob/symlink rejection, 4 GiB/file & 8 GiB/archive caps, and transactional rollback |
| **Crash & Error Analyzer** | Supported | Lossy UTF-8 `game.log.txt` & `game.crash.txt` analyzer (extracts last crash timestamp, exception code/address, fault module, and mod references) ranking suspect mods with 1-click Disable |
| **Profile Safety (ETS2 & ATS)** | Supported | Isolated ETS2/ATS packs, backups, settings & profile IDs, live pre-apply filesystem validation, `ScsC` AES-256-CBC decryption (writes ETS2-native plaintext `SiiNunit`), running-game guard, fail-closed pre-restore backups, Steam Cloud sync notice (keep game closed until sync finishes), and `.corrupt.bak` store recovery banner |
| **Dual-Theme Native Console UI** | Supported | Live-switchable **Carbon Night** (matte carbon + Highway Amber) and WCAG AA **Dispatch Paper** light theme, DIN-inspired `Bahnschrift` / `Segoe UI Semibold` typography, custom vector icons, proportional segmented controls, 3-tile crash telemetry, and accessible focus rings |

## Build & Test from Source
```powershell
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

## License
MIT — see [LICENSE](LICENSE).
