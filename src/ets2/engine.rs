use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use uuid::Uuid;

use crate::ets2::conflicts::{analyze_modpack, auto_sort_mods};
use crate::ets2::crash_log::analyze_crash_log;
use crate::ets2::discovery::{
    collect_known_workshop_titles, discover_ets2_paths, discover_profiles, hidden_command,
    is_ets2_running, DiscoveredPaths,
};
use crate::ets2::downloads::{install_download_candidate, scan_downloads_dir, DownloadCandidate};
use crate::ets2::mod_scanner::{get_mod_icon_bytes, scan_all_mods, CachedMod};
use crate::ets2::share_codec::{export_readable_text, export_share_code, parse_shared_load_order};
use crate::ets2::sii_crypto::decrypt_sii_bytes;
use crate::ets2::sii_parser::rewrite_profile_active_mods;
use crate::ets2::steam_api::{load_cache, now_unix_secs, save_cache, WorkshopMeta};
use crate::store::PackStore;
use crate::types::{
    AppSettings, ApplyDiffResult, ApplyProfileResult, BackupEntry, ConflictReport, CrashLogReport,
    GameId, ModInfo, Modpack, ModpackItem, ProfileActiveMod, ProfileInfo, ShareExportResult,
    ShareImportPreview, SystemStatus,
};

pub fn profile_id_matches(profile_id: &str, query_id: &str, game: GameId) -> bool {
    if profile_id == query_id {
        return true;
    }
    if game == GameId::Ets2 {
        if let Some(stripped) = profile_id.strip_prefix("ets2:") {
            return stripped == query_id;
        }
    }
    false
}

pub struct Engine {
    pub store: PackStore,
    pub paths: DiscoveredPaths,
    pub mods: Vec<ModInfo>,
    pub mods_by_id: HashMap<String, ModInfo>,
    pub internal_paths_by_pkg: HashMap<String, Vec<String>>,
    pub scan_cache: HashMap<String, CachedMod>,
}

impl Engine {
    pub fn new() -> Self {
        let store = PackStore::new(None);
        let paths = discover_ets2_paths(&store.get_settings());
        let mut known_titles = collect_known_workshop_titles(&paths);
        let ws_cache = load_cache(&store.data_dir);
        for (ws_id, meta) in &ws_cache {
            if let Ok(id_num) = ws_id.parse::<u64>() {
                let pkg_id = format!("mod_workshop_package.{id_num:016X}");
                known_titles
                    .entry(pkg_id)
                    .or_insert_with(|| meta.title.clone());
            }
        }
        let mut scan_cache = HashMap::new();
        let (mut mods, internal_paths_by_pkg) =
            scan_all_mods(&paths, &known_titles, &mut scan_cache);
        for m in &mut mods {
            if let Some(ref ws_id) = m.workshop_id {
                if let Some(meta) = ws_cache.get(ws_id) {
                    if meta.time_updated > 0 {
                        m.workshop_updated_at = Some(meta.time_updated);
                    }
                }
            }
        }
        let mods_by_id = mods
            .iter()
            .map(|m| (m.package_id.clone(), m.clone()))
            .collect();
        Self {
            store,
            paths,
            mods,
            mods_by_id,
            internal_paths_by_pkg,
            scan_cache,
        }
    }

    pub fn refresh(&mut self) {
        self.paths = discover_ets2_paths(&self.store.get_settings());
        let mut known_titles = collect_known_workshop_titles(&self.paths);
        let ws_cache = load_cache(&self.store.data_dir);
        for (ws_id, meta) in &ws_cache {
            if let Ok(id_num) = ws_id.parse::<u64>() {
                let pkg_id = format!("mod_workshop_package.{id_num:016X}");
                known_titles
                    .entry(pkg_id)
                    .or_insert_with(|| meta.title.clone());
            }
        }
        let (mut mods, internal_paths_by_pkg) =
            scan_all_mods(&self.paths, &known_titles, &mut self.scan_cache);
        for m in &mut mods {
            if let Some(ref ws_id) = m.workshop_id {
                if let Some(meta) = ws_cache.get(ws_id) {
                    if meta.time_updated > 0 {
                        m.workshop_updated_at = Some(meta.time_updated);
                    }
                }
            }
        }
        self.mods_by_id = mods
            .iter()
            .map(|m| (m.package_id.clone(), m.clone()))
            .collect();
        self.mods = mods;
        self.internal_paths_by_pkg = internal_paths_by_pkg;
    }

    pub fn collect_stale_workshop_ids(&self) -> Vec<String> {
        let cache = load_cache(&self.store.data_dir);
        let now = now_unix_secs();
        let mut stale = Vec::new();
        for m in &self.mods {
            if let Some(ref ws_id) = m.workshop_id {
                let is_stale = match cache.get(ws_id) {
                    None => true,
                    Some(meta) => now.saturating_sub(meta.fetched_at) > 86_400,
                };
                if is_stale {
                    stale.push(ws_id.clone());
                }
            }
        }
        stale
    }

    pub fn apply_fetched_workshop_meta(&mut self, fetched: HashMap<String, WorkshopMeta>) {
        if fetched.is_empty() {
            return;
        }
        let mut cache = load_cache(&self.store.data_dir);
        for (k, v) in &fetched {
            cache.insert(k.clone(), v.clone());
        }
        let _ = save_cache(&self.store.data_dir, &cache);

        for m in &mut self.mods {
            if let Some(ref ws_id) = m.workshop_id {
                if let Some(meta) = fetched.get(ws_id) {
                    if m.display_name.starts_with("Workshop Mod #")
                        || m.display_name.trim().is_empty()
                        || m.display_name.contains('\u{FFFD}')
                    {
                        m.display_name = meta.title.clone();
                    }
                    if meta.time_updated > 0 {
                        m.workshop_updated_at = Some(meta.time_updated);
                    }
                }
            }
        }
        self.mods.sort_by(|a, b| {
            a.display_name
                .to_lowercase()
                .cmp(&b.display_name.to_lowercase())
        });
        self.mods_by_id = self
            .mods
            .iter()
            .map(|m| (m.package_id.clone(), m.clone()))
            .collect();
    }

    pub fn scan_downloads(&self) -> Vec<DownloadCandidate> {
        let Some(dl_dir) = dirs::download_dir() else {
            return Vec::new();
        };
        scan_downloads_dir(&dl_dir, &self.mods_by_id)
    }

    pub fn install_download(&mut self, cand: &DownloadCandidate) -> Result<Vec<ModInfo>, String> {
        let local_dir = self
            .paths
            .local_mod_dir
            .clone()
            .ok_or_else(|| "Local mod directory is not configured.".to_string())?;
        let stems = install_download_candidate(cand, &local_dir)?;
        self.refresh();
        Ok(stems
            .into_iter()
            .filter_map(|id| self.mods_by_id.get(&id).cloned())
            .collect())
    }

    pub fn status(&self) -> SystemStatus {
        let profiles = discover_profiles(&self.paths);
        SystemStatus {
            ets2_docs_dir: self
                .paths
                .ets2_docs_dir
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
            local_mod_dir: self
                .paths
                .local_mod_dir
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
            steam_workshop_dir: self
                .paths
                .steam_workshop_dir
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
            steam_userdata_dir: self
                .paths
                .steam_userdata_dir
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
            ets2_version: self.paths.ets2_version.clone(),
            ets2_running: is_ets2_running(self.paths.active_game),
            mod_count: self.mods.len(),
            profile_count: profiles.len(),
        }
    }

    pub fn profiles(&self) -> Vec<ProfileInfo> {
        discover_profiles(&self.paths)
    }

    pub fn get_mod_icon_bytes(&self, package_id: &str) -> Option<Vec<u8>> {
        let mod_info = self.mods_by_id.get(package_id)?;
        if !mod_info.has_icon {
            return None;
        }
        let cached = self.scan_cache.get(&mod_info.file_path)?;
        let icon_rel = cached.icon_rel_path.as_deref()?;
        get_mod_icon_bytes(mod_info, icon_rel)
    }

    pub fn install_local_mods(&mut self, paths: Vec<PathBuf>) -> Result<Vec<ModInfo>, String> {
        let local_dir = self
            .paths
            .local_mod_dir
            .clone()
            .ok_or_else(|| "Local ETS2 mod directory is not configured.".to_string())?;
        fs::create_dir_all(&local_dir).map_err(|e| e.to_string())?;

        let mut installed_ids = Vec::new();
        for src in paths {
            if !src.is_file() {
                continue;
            }
            let Some(file_name) = src.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let lower = file_name.to_lowercase();
            if !lower.ends_with(".scs") && !lower.ends_with(".zip") {
                return Err(format!(
                    "Unsupported file type: {file_name}. Only .scs and .zip are supported."
                ));
            }
            let dest = local_dir.join(file_name);
            let tmp = local_dir.join(format!("{file_name}.{}.tmp", Uuid::new_v4()));
            fs::copy(&src, &tmp).map_err(|e| e.to_string())?;
            fs::rename(&tmp, &dest).map_err(|e| e.to_string())?;
            if let Some(stem) = dest.file_stem().and_then(|s| s.to_str()) {
                installed_ids.push(stem.to_string());
            }
        }

        self.refresh();
        Ok(installed_ids
            .into_iter()
            .filter_map(|id| self.mods_by_id.get(&id).cloned())
            .collect())
    }

    pub fn snapshot_profile(
        &self,
        profile_id: &str,
        name: Option<&str>,
    ) -> Result<Modpack, String> {
        let profile = self
            .profiles()
            .into_iter()
            .find(|p| profile_id_matches(&p.id, profile_id, self.paths.active_game))
            .ok_or_else(|| "Profile not found.".to_string())?;

        let pack_name = name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("{} Modpack", profile.profile_name));

        let items = profile
            .active_mods
            .iter()
            .map(|m| {
                let scanned = self.mods_by_id.get(&m.package_id);
                ModpackItem {
                    package_id: m.package_id.clone(),
                    display_name: scanned
                        .map(|s| s.display_name.clone())
                        .unwrap_or_else(|| m.display_name.clone()),
                    enabled: true,
                    source: scanned.map(|s| s.source.clone()),
                    workshop_id: scanned.and_then(|s| s.workshop_id.clone()),
                    version: scanned.map(|s| s.version.clone()),
                    note: None,
                }
            })
            .collect();

        self.store.create_pack(
            pack_name,
            format!("Imported from ETS2 profile \"{}\"", profile.profile_name),
            self.paths.ets2_version.clone(),
            Some(profile.id),
            items,
        )
    }

    pub fn diff_profile(
        &self,
        profile_id: &str,
        pack: &Modpack,
    ) -> Result<ApplyDiffResult, String> {
        let profile = self
            .profiles()
            .into_iter()
            .find(|p| profile_id_matches(&p.id, profile_id, self.paths.active_game))
            .ok_or_else(|| "Profile not found.".to_string())?;

        let desired: Vec<ProfileActiveMod> = pack
            .items
            .iter()
            .filter(|i| i.enabled)
            .map(|i| ProfileActiveMod {
                package_id: i.package_id.clone(),
                display_name: i.display_name.clone(),
            })
            .collect();

        let current_set: HashSet<&str> = profile
            .active_mods
            .iter()
            .map(|m| m.package_id.as_str())
            .collect();
        let desired_set: HashSet<&str> = desired.iter().map(|m| m.package_id.as_str()).collect();

        let added = desired
            .iter()
            .filter(|m| !current_set.contains(m.package_id.as_str()))
            .cloned()
            .collect();
        let removed = profile
            .active_mods
            .iter()
            .filter(|m| !desired_set.contains(m.package_id.as_str()))
            .cloned()
            .collect();

        let current_order: HashMap<&str, usize> = profile
            .active_mods
            .iter()
            .enumerate()
            .map(|(i, m)| (m.package_id.as_str(), i))
            .collect();

        let mut reordered_count = 0usize;
        let mut unchanged_count = 0usize;
        for (idx, m) in desired.iter().enumerate() {
            if let Some(&old_idx) = current_order.get(m.package_id.as_str()) {
                if old_idx != idx {
                    reordered_count += 1;
                } else {
                    unchanged_count += 1;
                }
            }
        }

        Ok(ApplyDiffResult {
            profile_id: profile.id,
            profile_name: profile.profile_name,
            storage_type: profile.storage_type,
            ets2_running: is_ets2_running(self.paths.active_game),
            added,
            removed,
            reordered_count,
            unchanged_count,
            total_before: profile.active_mods.len(),
            total_after: desired.len(),
        })
    }

    pub fn apply_profile(
        &self,
        profile_id: &str,
        pack: &Modpack,
        force: bool,
    ) -> Result<ApplyProfileResult, String> {
        let profile = self
            .profiles()
            .into_iter()
            .find(|p| profile_id_matches(&p.id, profile_id, self.paths.active_game))
            .ok_or_else(|| "Profile not found.".to_string())?;

        if !force && is_ets2_running(self.paths.active_game) {
            return Err(
                "Euro Truck Simulator 2 is currently running. Close ETS2 first so it does not overwrite profile.sii."
                    .into(),
            );
        }

        let sii_path = Path::new(&profile.profile_sii_path);
        let backup = self.store.create_backup(
            self.paths.active_game,
            &profile.id,
            &profile.profile_name,
            sii_path,
        )?;

        let raw = fs::read(sii_path).map_err(|e| e.to_string())?;
        let dec = decrypt_sii_bytes(&raw)?;
        let enabled_mods: Vec<ProfileActiveMod> = pack
            .items
            .iter()
            .filter(|i| i.enabled)
            .map(|i| ProfileActiveMod {
                package_id: i.package_id.clone(),
                display_name: i.display_name.clone(),
            })
            .collect();

        // ETS2/ATS natively loads plaintext SiiNunit profile.sii files.
        let rewritten = rewrite_profile_active_mods(&dec.text, &enabled_mods)?;
        let tmp = sii_path.with_extension(format!("{}.tmp", Uuid::new_v4()));
        fs::write(&tmp, rewritten).map_err(|e| e.to_string())?;
        fs::rename(&tmp, sii_path).map_err(|e| e.to_string())?;

        Ok(ApplyProfileResult {
            applied: true,
            backup,
            active_count: enabled_mods.len(),
        })
    }

    pub fn restore_backup(&self, backup_id: &str, force: bool) -> Result<(), String> {
        let backup = self
            .store
            .get_backup(backup_id)
            .ok_or_else(|| "Backup not found.".to_string())?;
        let backup_path = Path::new(&backup.file_path);
        if !backup_path.is_file() {
            return Err("Backup file is missing on disk.".into());
        }

        let backup_game = backup.game.unwrap_or(GameId::Ets2);
        if backup.game.is_some() && backup_game != self.paths.active_game {
            return Err(format!(
                "This backup belongs to {}. Switch to {} in the sidebar before restoring.",
                backup_game.short_name(),
                backup_game.short_name()
            ));
        }
        if !force && is_ets2_running(backup_game) {
            return Err(format!(
                "Close {} before restoring a profile backup.",
                backup_game.short_name()
            ));
        }

        let raw = fs::read(backup_path).map_err(|e| e.to_string())?;
        let dec = decrypt_sii_bytes(&raw)
            .map_err(|e| format!("Backup file is not a valid profile.sii: {e}"))?;
        if !dec.text.contains("SiiNunit") {
            return Err("Backup file does not contain valid SiiNunit data.".into());
        }

        let target_sii_path: PathBuf = if let Some(profile) = self
            .profiles()
            .into_iter()
            .find(|p| profile_id_matches(&p.id, &backup.profile_id, self.paths.active_game))
        {
            PathBuf::from(profile.profile_sii_path)
        } else if let Some(ref saved_path) = backup.profile_sii_path {
            let p = PathBuf::from(saved_path);
            let is_profile_sii = p
                .file_name()
                .and_then(|s| s.to_str())
                .map(|s| s.eq_ignore_ascii_case("profile.sii"))
                .unwrap_or(false);
            if is_profile_sii && p.parent().map(|par| par.is_dir()).unwrap_or(false) {
                p
            } else {
                return Err("Target profile directory no longer exists.".into());
            }
        } else {
            return Err("Target profile no longer exists.".into());
        };

        if target_sii_path.is_file() {
            self.store
                .create_backup(
                    self.paths.active_game,
                    &backup.profile_id,
                    &format!("{} (Pre-Restore)", backup.profile_name),
                    &target_sii_path,
                )
                .map_err(|e| format!("Pre-restore safety backup failed (restore aborted): {e}"))?;
        }

        let tmp = target_sii_path.with_extension(format!("{}.tmp", Uuid::new_v4()));
        fs::write(&tmp, raw).map_err(|e| e.to_string())?;
        fs::rename(&tmp, &target_sii_path).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn auto_sort(&self, items: &[ModpackItem]) -> Vec<ModpackItem> {
        auto_sort_mods(items, &self.mods_by_id, &self.internal_paths_by_pkg)
    }

    pub fn analyze_conflicts(&self, pack: &Modpack) -> ConflictReport {
        analyze_modpack(
            pack,
            &self.mods_by_id,
            &self.internal_paths_by_pkg,
            pack.game_version
                .as_deref()
                .or(self.paths.ets2_version.as_deref()),
        )
    }

    pub fn export_share(&self, pack: &Modpack) -> Result<ShareExportResult, String> {
        Ok(ShareExportResult {
            share_code: export_share_code(pack, &self.mods_by_id)?,
            text_list: export_readable_text(pack, &self.mods_by_id, false),
            text_list_with_links: export_readable_text(pack, &self.mods_by_id, true),
            json: serde_json::to_string_pretty(pack).map_err(|e| e.to_string())?,
        })
    }

    pub fn parse_share(&self, input: &str) -> Result<ShareImportPreview, String> {
        parse_shared_load_order(input, &self.mods, self.paths.ets2_version.as_deref())
    }

    pub fn save_settings(&mut self, settings: AppSettings) -> Result<AppSettings, String> {
        let saved = self.store.save_settings(settings)?;
        self.refresh();
        Ok(saved)
    }

    pub fn list_backups(&self) -> Vec<BackupEntry> {
        self.store.list_backups()
    }

    pub fn open_folder(&self, target: &str) -> Result<(), String> {
        let dir = match target {
            "mods" => self.paths.local_mod_dir.clone(),
            "docs" => self.paths.ets2_docs_dir.clone(),
            "backups" => Some(self.store.backups_dir.clone()),
            _ => return Err("Invalid folder target.".into()),
        }
        .ok_or_else(|| "Directory is not configured.".to_string())?;

        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        #[cfg(windows)]
        {
            hidden_command("explorer.exe")
                .arg(&dir)
                .spawn()
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn switch_game(&mut self, game: GameId) -> Result<(), String> {
        let mut settings = self.store.get_settings();
        settings.active_game = game;
        self.store.save_settings(settings)?;
        self.refresh();
        Ok(())
    }

    pub fn analyze_crash_log(&self) -> CrashLogReport {
        analyze_crash_log(self.paths.ets2_docs_dir.as_deref(), &self.mods_by_id)
    }

    pub fn reveal_path(&self, file_path: &str) -> Result<(), String> {
        let is_known = self.mods.iter().any(|m| m.file_path == file_path);
        if !is_known {
            return Err("Mod path is not in the scanned library.".into());
        }
        #[cfg(windows)]
        {
            hidden_command("explorer.exe")
                .arg(format!("/select,{file_path}"))
                .spawn()
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn launch_ets2(&self) -> Result<(), String> {
        let url = format!(
            "steam://rungameid/{}",
            self.paths.active_game.steam_app_id()
        );
        open_external_url(&url)
    }
}

pub fn open_external_url(url: &str) -> Result<(), String> {
    let is_valid_workshop = url
        .strip_prefix("https://steamcommunity.com/sharedfiles/filedetails/?id=")
        .map(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        .unwrap_or(false);
    if !is_valid_workshop && url != "steam://rungameid/227300" && url != "steam://rungameid/270880"
    {
        return Err(
            "Blocked external URL: only Steam Workshop item IDs or ETS2/ATS launch URLs are allowed."
                .into(),
        );
    }
    #[cfg(windows)]
    {
        hidden_command("cmd")
            .args(["/c", "start", "", url])
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}
