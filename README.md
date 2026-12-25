# ALL TS Mod Manager — Pure-Native ETS2 & ATS Modpack Manager

**ALL TS Mod Manager `v1.3.1`** (formerly HaulPack) is a fast, standalone Windows desktop app (`ALL-TS-Mod-Manager.exe`, ~7.6 MB, pure-native Rust + `eframe`/`egui` — no Electron, no WebView2, no Node.js) inspired by Modrinth and CurseForge for **Euro Truck Simulator 2 (ETS2)** and **American Truck Simulator (ATS)**.

## What's New in v1.3.1
- **Rebranded to ALL TS Mod Manager**: Renamed user-facing branding, window titles, Win32 executable metadata, canonical space-free release executable (`ALL-TS-Mod-Manager.exe` + `.sha256`), and CI-built Inno Setup installer (`ALL-TS-Mod-Manager-Setup.exe`, preserving `AppId=HaulPack` for seamless in-place upgrades) while preserving full backwards compatibility with `%APPDATA%\HaulPack`, portable `./haulpack_data/`, `HAULPACK1:` share codes, `.haulpack.json`, and existing update URLs.
- **Convoy Verification, Open-Modal Freshness & Cache Hardening**: Upgraded `sha256_cache.json` to v2 (auto-invalidating legacy v1 entries on migration) with nanosecond timestamps, Win32 handle-based file identity (`BY_HANDLE_FILE_INFORMATION` + `FILE_BASIC_INFO` `ChangeTime`) and Unix `dev`/`ino`/`ctime`, unified disk availability checks across Convoy verification, Apply Diff, and final Apply (including emptied/unreadable directory mods), automatic focus-return & periodic open-modal revalidation (off-UI-thread), fail-closed handling for missing/unreadable/uncertain-identity mods, and **Force Full Verification** buttons in both Share and Paste modals.
- **Honest Dedicated Server Workflow (`Server Mod List Preview` & Bundle Packager)**: Renamed the 4th Share tab to **Server Mod List Preview**, enforced a hard 100-mod Convoy cap (blocking over-cap preview/copy/save/package), added step-by-step `export_server_packages` guidance, parsed real SCS `dlc_essential_list` / `dlc_non_essential_list`, `roads_data_file_name`, `map_name`, cross-game stock map checks, and Workshop/local mod lists, checked `server_packages.dat` for presence, readability, minimum size (`>= 64 B`), non-plaintext binary header, and export timestamp pairing while honestly disclosing that SCS's opaque binary road/map payload is packaged verbatim, moved `.zip` bundle packaging off the UI thread, and protected `server_packages.sii`/`.dat` destinations from accidental overwrite.
- **Transparent Conflict Diffs & External Full Comparison**: Removed the silent 400-line diff cutoff (expanded inline diff to 4,000 lines/side with O(N) prefix/suffix trimming, exact compared/omitted line counts, omitted-tail difference detection, line-ending-only diff notices even past 4,000 lines, non-UTF-8 raw-byte SHA-256 mismatch detection, and 200-row pagination), surfaced prominent 512 KiB preview read-limit banners in both the Conflict Diff Viewer and Archive Browser, and added **Open Full Comparison Externally** (exporting raw winner/overridden files + diff report up to 32 MiB with explicit truncation disclosure).
- **Fully Atomic Staged Profile Cloning**: Clones now stage outside `profiles/` on the same volume (`.haulpack_clone_staging`), verify SHA-256 copy integrity + concurrent source `profile.sii` immutability + nested `save/*/{info.sii,game.sii}` SCS headers (rejecting symlinks/reparse points and NTFS junctions), clean up orphan staging dirs, and publish atomically via no-replace directory rename (`MoveFileExW(..., 0)` on Windows).
- **Modularized Core & UI Architecture**: Split monolithic `engine.rs`, `modals.rs`, and `app.rs` into focused cohesive modules (`verification.rs`, `profile_clone.rs`, `conflict_export.rs`, `server_packages.rs`, `ui/modals/*`, `ui/background_tasks.rs`, `ui/sidebar_and_workspace.rs`, `ui/modal_controller.rs`).

## What's New in v1.3.0
- **Archive Virtual Filesystem Browser & SII Conflict Diff Viewer**: Browse internal files inside `.zip`, unpacked folder, and HashFS v1/v2 `.scs` mods directly in Mod Details, and click **Compare Diff** on any overlapping file in Conflict Diagnostics for inline winner-vs-overridden diffs.
- **Convoy Dedicated Server (`server_packages.sii`) Export & Full `.haulpack.json` Fingerprints**: 4th Share tab exporting sanitized `server_packages.sii` with 100-mod Convoy cap validation, plus enriched `.haulpack.json` round-tripping full SHA-256 fingerprints (`Convoy Ready`).
- **Pack-to-Pack Compare & Merge**: Compare any two modpacks (Added / Removed / Order Diffs) and merge missing mods or prepend reusable sub-packs as a top layer.
- **`config.cfg` Guard & Custom Launch Profiles**: Inspect and atomically fix `g_save_format`, `r_buffer_page_size`, `g_developer`, and `g_console` (with UUID-stamped backups & running-game guard), plus validated custom Steam launch flags.
- **Profile Cloner, Portable Mode & Linux/Steam Deck Discovery**: Atomically clone local ETS2/ATS profiles (with hex folder creation & `profile_name` rewrite), run in portable mode (`--portable` or adjacent `portable.txt` -> `./haulpack_data/`), plus XDG/Steam Deck paths and manual GitHub Releases update check.
- **Hardening & Performance**: Full HashFS v2 multi-metadata chain support (correctly handling `0x01` texture entries + checked arithmetic), single-walk directory scanning, `ScsC` `.sii` decryption in Paste Modal **Load File**, direct Win32 `ShellExecuteW` URL launching, bounded PNG/image bomb decoding limits, LIS-based reorder counts, Shift-click / `Alt+Up/Down` / drag auto-scroll load-order controls, and hardened backup pruning containment.

## Download
Download the latest portable `ALL-TS-Mod-Manager.exe` or Windows installer `ALL-TS-Mod-Manager-Setup.exe` (both with matching `.sha256` checksums) from [GitHub Releases](https://github.com/legendary-cookie/haulpack/releases/latest).

## Screenshots

### Load-Order Workspace
![ALL TS Mod Manager Load-Order Workspace](docs/screenshots/workspace.png)

### Mod Library (ZIP, Folder & Native HashFS v1/v2)
![ALL TS Mod Manager Mod Library](docs/screenshots/library.png)

### Crash & Error Analyzer
![ALL TS Mod Manager Crash & Error Analyzer](docs/screenshots/crashlog.png)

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
