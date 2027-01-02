# Changelog

All notable changes to **ALL TS Mod Manager** (formerly HaulPack) are documented in this file.

## [1.5.0] - 2027-01-02

### Added
- **App Panic Hook, Rolling Diagnostic Logs & Fatal Startup Dialog** (`src/diagnostics.rs`, `src/main.rs`): Captures unexpected panics + backtraces to `data_dir/logs/app.log` (1 MiB rolling rotation) and `last_panic.txt`, shows a native Windows error dialog if desktop/OpenGL initialization fails, adds `--version` / `-V` and `--help` / `-h` CLI flags, and adds a **Diagnostics & Support Logs** card in Settings with **Copy Sanitized Report** (auto-redacting `<HOME>` paths), **Export Diagnostics...**, and **Open Logs Folder**.
- **Safe Crash & Game Log Clearing** (`src/ets2/crash_log.rs`, `src/ets2/discovery.rs`, `src/ets2/engine.rs`, `src/ui/views.rs`): Added a running-game-guarded **Clear Logs** workflow in **Crash & Error Analyzer** with two-step confirmation (**Clear All Logs** | **Clear Crash Only** | **Cancel**), symlink/non-regular file rejection, partial-failure state refresh, and `(game, canonical docs_dir)` game-version caching (`detected_game_versions.json`) so clearing `game.log.txt` preserves the detected live version even when older `steam_profiles(...).bak` folders exist.
- **Non-Blocking Library Rescan & Performance Caches**: Moved Mod Library rescans off the UI thread (`LibraryRescanTask`), cached Mod Library compatibility breakdowns (`CachedLibraryCompatCounts`) instead of recomputing every frame, and cached locked-ZIP icon entry locators for O(1) thumbnail reads.
- **Dismissible Startup Update Banner**: Non-blocking GitHub Releases check on startup (enabled by default, toggleable in **Settings**, silent on offline errors, per-version persistent Dismiss).
- **Multi-Platform CI/CD, Linux Release Tarball & Installer Verification**: Added `ubuntu-22.04` CI + published `ALL-TS-Mod-Manager-linux-x86_64.tar.gz` + `.sha256` artifacts, CI silent Inno Setup install/smoke-test/upgrade/uninstall verification, CI `trivy` vulnerability/secret/misconfig gate, optional Authenticode `signtool` release hook, `SECURITY.md`, `docs/RELEASING.md`, and GitHub Issue templates.

### Fixed
- **Real-World Steam Workshop & Locked-ZIP Compatibility Checker**:
  - Resolved `<package_name>.scs` (plus exact and case-insensitive direct-child lookups) in Workshop `versions.sii` without leaking overlays onto unrelated fallback archives.
  - Implemented official SCS Workshop Uploader `versions.sii` rules: order-independent explicit `compatible_versions[]` precedence over universal blocks, `informational: true` placeholder handling (flagging outdated or all-informational Workshop packs as **Outdated** / **Ver ?** instead of false **Any Ver**), and post-cache overlay refresh.
  - Added UTF-8 BOM stripping, indexed SII array keys (`compatible_versions[0]:`), wildcard patterns (`1.62.X*`, `1.6*`, rejecting `*.62` on `1.58`), `ScsC` manifest decryption (returning empty on undecryptable ciphertext), and a bounded permissive Central Directory reader (capped at 16 EOCD probes with 4-byte `PK\x01\x02` pre-check and Stored zero-size fallback) for SCS mod-locked `.scs`/`.zip` archives.
  - Surfaced exact compatibility counts in Mod Library header & filter tabs (`Compatible (N)`, `Outdated (N)`, `Any Ver (N)`, `Ver ? (N)`) and numerically sorted condensed version summaries.

## [1.4.0] - 2026-12-26
- Full drag-and-drop, file picker, and folder picker mod installation (`.scs`, `.zip`, nested `.zip`, `.7z`, `.rar`, unpacked folders).
- Atomic safe local mod uninstall via recoverable `.haulpack_trash/` and Steam Workshop unsubscribe guidance.
- 4-state game version compatibility badges (`Compatible`, `Outdated`, `Any Ver`, `Ver ?`) and Apply preview warnings.
- **Get Mods** hub with curated sources, SSRF-hardened direct `https://` downloader, and automatic `Downloads` watcher.

## [1.3.3] - 2026-12-26
- Target-scoped interrupted-Apply recovery journals (unrelated damaged journals warn without blocking healthy profiles).
- Display-name diff disclosure and true zero-change no-op Apply (skipping redundant writes and backups).

## [1.3.2] - 2026-12-26
- Stale Apply preview SHA-256 TOCTOU guard and durable pre-write recovery journal (`pending_applies/`).
- Duplicate enabled package & contradictory metadata blocking, empty/disabled-only share rejection.
- Live-verified ETS2 dedicated server `server_mod_detail` / `/home/server_packages.dat` packaging and native Linux/Steam Deck runtime + `sha256_cache.json` v3.

## [1.3.1] - 2026-12-25
- Rebranded to **ALL TS Mod Manager** with canonical `ALL-TS-Mod-Manager.exe` & Inno Setup installer (`AppId=HaulPack`).
- Fixed Convoy hash cache invalidation (v2 nanosecond + OS identity), renamed dedicated server tab to **Server Mod List Preview** with 100-mod cap, expanded conflict diff pagination + external full diff, and made profile cloning fully atomic.

## [1.3.0] - 2026-12-24
- Archive Virtual Filesystem Browser, inline SII Conflict Diff Viewer, Pack Compare & Merge, `config.cfg` Guard, Local Profile Cloner, Portable Mode, and Carbon Night / Dispatch Paper dual themes.
