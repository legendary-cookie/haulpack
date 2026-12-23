# HaulPack — Pure-Native ETS2 & ATS Modpack Manager

**HaulPack** is a fast, standalone Windows desktop app (`HaulPack.exe`, ~6.4 MB, pure-native Rust + `eframe`/`egui` — no Electron, no WebView2, no Node.js) inspired by Modrinth and CurseForge for **Euro Truck Simulator 2 (ETS2)** and **American Truck Simulator (ATS)**.

## Download
Download the latest portable `HaulPack.exe` from [GitHub Releases](https://github.com/legendary-cookie/haulpack/releases/latest) — no installation required.

## Key Features
- **Modpack & Load Order Workspace:** Drag-and-drop reordering with live insertion bar, `Ctrl+Z` / `Ctrl+Y` Undo/Redo, multi-select batch actions, right-click context menu, per-mod personal notes, and 1-click **Auto-Sort**.
- **1-Click Share & Paste (Convoy-Ready):** Export compact `HAULPACK1:...` share codes (with mod version & `mp_mod_optional` verification), Discord/Reddit numbered lists, or `.haulpack.json`. Paste any format (including raw `profile.sii` or a **Steam Workshop Collection URL**) to preview matched/missing mods, check **Convoy Ready** version alignment, and copy a **Convoy Checklist** for friends.
- **Live Steam Workshop Metadata & Update Indicator:** Automatically resolves official Workshop titles and last-updated dates in the background via Steam's public API, and badges mods with pending Steam updates.
- **ProMods & Map-Combo Validator:** Detects out-of-order ProMods packages (`Def -> Map -> Models -> Media -> Assets`), map backgrounds below maps, and patches/overwrites placed below their base mod, with 1-click **Fix Suggested Order**.
- **Downloads Folder Watcher:** Automatically detects `.scs`, `.zip`, `.7z`, and `.rar` mods (including nested `.scs` bundles) in your Downloads folder for 1-click install or in-place update.
- **Crash & Error Analyzer:** Parses `game.log.txt` (including non-UTF-8 logs) and `game.crash.txt`, ranks suspect mods by `<ERROR>`/`<WARNING>` count, and lets you disable them in one click.
- **Safe Profile Apply & Backups:** Shows a full diff (`+Added`, `-Removed`, `~Reordered`), blocks applying while ETS2/ATS is running, and creates timestamped `profile.sii` backups before every write (supports both Local and Steam Cloud profiles, isolated per game).

## Build from Source
```powershell
cargo test
cargo build --release
```

## License
MIT — see [LICENSE](LICENSE).
