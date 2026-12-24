use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use uuid::Uuid;

use crate::ets2::conflicts::{analyze_modpack, auto_sort_mods};
use crate::ets2::crash_log::analyze_crash_log;
use crate::ets2::discovery::{
    collect_known_workshop_titles, discover_ets2_paths, discover_profiles, hidden_command,
    is_ets2_running, DiscoveredPaths,
};
use crate::ets2::downloads::{
    check_duplicate_destinations, commit_staged_files, install_download_candidate,
    DownloadCandidate,
};
use crate::ets2::hashfs::{
    compute_full_dir_fingerprint, compute_full_file_fingerprint, load_sha256_cache,
    save_sha256_cache, CachedSha256,
};
use crate::ets2::mod_scanner::{dir_stats, get_mod_icon_bytes, scan_all_mods, CachedMod};
use crate::ets2::share_codec::{export_readable_text, export_share_code, parse_shared_load_order};
use crate::ets2::sii_crypto::decrypt_sii_bytes;
use crate::ets2::sii_parser::{rewrite_profile_active_mods, version_pattern_matches};
use crate::ets2::steam_api::{load_cache, now_unix_secs, save_cache, WorkshopMeta};
use crate::store::PackStore;
use crate::types::{
    AppSettings, ApplyDiffResult, ApplyProfileResult, BackupEntry, ConflictReport, CrashLogReport,
    GameId, ModInfo, Modpack, ModpackItem, ProfileActiveMod, ProfileInfo, ShareExportResult,
    ShareImportPreview, SystemStatus,
};

#[derive(Debug, Clone)]
pub struct HashJob {
    pub package_id: String,
    pub file_path: String,
    pub is_dir: bool,
    pub mtime_secs: u64,
    pub size_bytes: u64,
    pub paths_hash: u64,
}

pub type HashJobResult = HashMap<String, (String, u64, u64, u64, String)>;

fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension(format!("{}.tmp", Uuid::new_v4()));
    {
        let mut f = File::create(&tmp).map_err(|e| e.to_string())?;
        f.write_all(bytes).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            e.to_string()
        })?;
        f.sync_all().map_err(|e| {
            let _ = fs::remove_file(&tmp);
            e.to_string()
        })?;
    }
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })
}

pub fn run_hash_jobs(
    jobs: &[HashJob],
    progress: Option<&Arc<AtomicUsize>>,
    cancel: Option<&Arc<AtomicBool>>,
) -> HashJobResult {
    let mut out = HashMap::new();
    for job in jobs {
        if cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false) {
            break;
        }
        let p = Path::new(&job.file_path);
        let fp = if job.is_dir {
            compute_full_dir_fingerprint(p)
        } else {
            compute_full_file_fingerprint(p)
        };
        if let Some(hash) = fp {
            out.insert(
                job.package_id.clone(),
                (
                    job.file_path.clone(),
                    job.mtime_secs,
                    job.size_bytes,
                    job.paths_hash,
                    hash,
                ),
            );
        }
        if let Some(p_cnt) = progress {
            p_cnt.fetch_add(1, Ordering::Relaxed);
        }
    }
    out
}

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
    pub scan_warnings: Vec<String>,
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
        let (mut mods, internal_paths_by_pkg, scan_warnings) =
            scan_all_mods(&paths, &known_titles, &mut scan_cache);
        let sha_cache = load_sha256_cache(&store.data_dir);
        for m in &mut mods {
            if let Some(ref ws_id) = m.workshop_id {
                if let Some(meta) = ws_cache.get(ws_id) {
                    if meta.time_updated > 0 {
                        m.workshop_updated_at = Some(meta.time_updated);
                    }
                }
            }
            if let Some(cached) = sha_cache.get(&m.file_path) {
                let paths_hash = scan_cache
                    .get(&m.file_path)
                    .map(|c| c.paths_hash)
                    .unwrap_or(0);
                if cached.mtime_secs == m.local_mtime_secs
                    && cached.size_bytes == m.size_bytes
                    && cached.paths_hash == paths_hash
                {
                    m.content_fingerprint = Some(cached.hash.clone());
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
            scan_warnings,
        }
    }

    #[cfg(test)]
    pub fn new_empty_in(data_dir: PathBuf) -> Self {
        let store = PackStore::new(Some(data_dir));
        let paths = discover_ets2_paths(&AppSettings::default());
        Self {
            store,
            paths,
            mods: Vec::new(),
            mods_by_id: HashMap::new(),
            internal_paths_by_pkg: HashMap::new(),
            scan_cache: HashMap::new(),
            scan_warnings: Vec::new(),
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
        let (mut mods, internal_paths_by_pkg, scan_warnings) =
            scan_all_mods(&self.paths, &known_titles, &mut self.scan_cache);
        let sha_cache = load_sha256_cache(&self.store.data_dir);
        for m in &mut mods {
            if let Some(ref ws_id) = m.workshop_id {
                if let Some(meta) = ws_cache.get(ws_id) {
                    if meta.time_updated > 0 {
                        m.workshop_updated_at = Some(meta.time_updated);
                    }
                }
            }
            if let Some(cached) = sha_cache.get(&m.file_path) {
                let paths_hash = self
                    .scan_cache
                    .get(&m.file_path)
                    .map(|c| c.paths_hash)
                    .unwrap_or(0);
                if cached.mtime_secs == m.local_mtime_secs
                    && cached.size_bytes == m.size_bytes
                    && cached.paths_hash == paths_hash
                {
                    m.content_fingerprint = Some(cached.hash.clone());
                }
            }
        }
        self.mods_by_id = mods
            .iter()
            .map(|m| (m.package_id.clone(), m.clone()))
            .collect();
        self.mods = mods;
        self.internal_paths_by_pkg = internal_paths_by_pkg;
        self.scan_warnings = scan_warnings;
    }

    pub fn incompatible_mod_ids(&self) -> HashSet<String> {
        let Some(ref gv) = self.paths.ets2_version else {
            return HashSet::new();
        };
        self.mods
            .iter()
            .filter(|m| {
                !m.compatible_versions.is_empty()
                    && !m
                        .compatible_versions
                        .iter()
                        .any(|pat| version_pattern_matches(pat, gv))
            })
            .map(|m| m.package_id.clone())
            .collect()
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
            .ok_or_else(|| "Local mod directory is not configured.".to_string())?;
        fs::create_dir_all(&local_dir).map_err(|e| e.to_string())?;

        let valid_paths: Vec<PathBuf> = paths.into_iter().filter(|p| p.is_file()).collect();
        let entry_names: Vec<String> = valid_paths
            .iter()
            .filter_map(|p| p.to_str().map(str::to_string))
            .collect();
        check_duplicate_destinations(&entry_names)?;

        let mut staged: Vec<(PathBuf, PathBuf)> = Vec::new();
        for src in valid_paths {
            let Some(file_name) = src.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let lower = file_name.to_lowercase();
            if !lower.ends_with(".scs") && !lower.ends_with(".zip") {
                for (tmp, _) in &staged {
                    let _ = fs::remove_file(tmp);
                }
                return Err(format!(
                    "Unsupported file type: {file_name}. Only .scs and .zip are supported."
                ));
            }
            let dest = local_dir.join(file_name);
            let tmp = local_dir.join(format!("{file_name}.{}.tmp", Uuid::new_v4()));
            if let Err(e) = fs::copy(&src, &tmp) {
                let _ = fs::remove_file(&tmp);
                for (t, _) in &staged {
                    let _ = fs::remove_file(t);
                }
                return Err(e.to_string());
            }
            staged.push((tmp, dest));
        }

        commit_staged_files(&staged)?;
        let installed_ids: Vec<String> = staged
            .into_iter()
            .filter_map(|(_, dest)| {
                dest.file_stem()
                    .and_then(|s| s.to_str())
                    .map(str::to_string)
            })
            .collect();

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
            self.paths.active_game,
            pack_name,
            format!(
                "Imported from {} profile \"{}\"",
                self.paths.active_game.short_name(),
                profile.profile_name
            ),
            self.paths.ets2_version.clone(),
            Some(profile.id),
            items,
        )
    }

    pub fn is_mod_available_on_disk(&self, package_id: &str) -> bool {
        let Some(m) = self.mods_by_id.get(package_id) else {
            return false;
        };
        let p = Path::new(&m.file_path);
        match m.archive_type {
            crate::types::ArchiveType::Directory => p.is_dir(),
            crate::types::ArchiveType::Zip | crate::types::ArchiveType::Hashfs => p.is_file(),
        }
    }

    pub fn diff_profile(
        &self,
        profile_id: &str,
        pack: &Modpack,
    ) -> Result<ApplyDiffResult, String> {
        if pack.game != self.paths.active_game {
            return Err(format!(
                "Cannot apply a {} modpack to a {} profile.",
                pack.game.short_name(),
                self.paths.active_game.short_name()
            ));
        }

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

        let missing_enabled: Vec<ProfileActiveMod> = desired
            .iter()
            .filter(|m| !self.is_mod_available_on_disk(&m.package_id))
            .cloned()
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

        let shared_before: Vec<&str> = profile
            .active_mods
            .iter()
            .map(|m| m.package_id.as_str())
            .filter(|id| desired_set.contains(id))
            .collect();
        let shared_after: Vec<&str> = desired
            .iter()
            .map(|m| m.package_id.as_str())
            .filter(|id| current_set.contains(id))
            .collect();

        let mut reordered_count = 0usize;
        let mut unchanged_count = 0usize;
        for (a, b) in shared_before.iter().zip(shared_after.iter()) {
            if a != b {
                reordered_count += 1;
            } else {
                unchanged_count += 1;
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
            missing_enabled,
        })
    }

    pub fn apply_profile(
        &self,
        profile_id: &str,
        pack: &Modpack,
        force: bool,
    ) -> Result<ApplyProfileResult, String> {
        if pack.game != self.paths.active_game {
            return Err(format!(
                "Refusing cross-game apply: {} modpack cannot overwrite a {} profile.",
                pack.game.short_name(),
                self.paths.active_game.short_name()
            ));
        }

        let profile = self
            .profiles()
            .into_iter()
            .find(|p| profile_id_matches(&p.id, profile_id, self.paths.active_game))
            .ok_or_else(|| "Profile not found.".to_string())?;

        if !force && is_ets2_running(self.paths.active_game) {
            return Err(format!(
                "{} is currently running. Close it first so it does not overwrite profile.sii.",
                self.paths.active_game.short_name()
            ));
        }

        // Revalidate every enabled mod directly against the filesystem immediately before writing
        let missing: Vec<String> = pack
            .items
            .iter()
            .filter(|i| i.enabled && !self.is_mod_available_on_disk(&i.package_id))
            .map(|i| i.display_name.clone())
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "Cannot apply modpack: {} enabled mod(s) are missing or unavailable on disk: {}. Rescan, install, or disable them first.",
                missing.len(),
                missing.join(", ")
            ));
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
        write_bytes_atomic(sii_path, rewritten.as_bytes())?;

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
        if backup_game != self.paths.active_game {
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

        write_bytes_atomic(&target_sii_path, &raw)?;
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
        let mut effective_pack = pack.clone();
        if effective_pack.game_version.is_none() {
            effective_pack.game_version = self.paths.ets2_version.clone();
        }
        Ok(ShareExportResult {
            share_code: export_share_code(&effective_pack, &self.mods_by_id)?,
            text_list: export_readable_text(&effective_pack, &self.mods_by_id, false),
            text_list_with_links: export_readable_text(&effective_pack, &self.mods_by_id, true),
            json: serde_json::to_string_pretty(&effective_pack).map_err(|e| e.to_string())?,
        })
    }

    pub fn parse_share(&self, input: &str) -> Result<ShareImportPreview, String> {
        parse_shared_load_order(
            input,
            &self.mods,
            self.paths.active_game,
            self.paths.ets2_version.as_deref(),
        )
    }

    pub fn collect_hash_jobs_for_ids(&self, package_ids: &[String]) -> Vec<HashJob> {
        let mut jobs = Vec::new();
        for pkg_id in package_ids {
            let Some(m) = self.mods_by_id.get(pkg_id) else {
                continue;
            };
            let is_dir = m.archive_type == crate::types::ArchiveType::Directory;
            let cached_paths_hash = self
                .scan_cache
                .get(&m.file_path)
                .map(|c| c.paths_hash)
                .unwrap_or(0);
            let (live_mtime, live_size, live_paths_hash) = if is_dir {
                let (mt, sz, _, ph, _) = dir_stats(Path::new(&m.file_path));
                (mt, sz, ph)
            } else {
                let (mt, sz) = fs::metadata(&m.file_path)
                    .map(|meta| {
                        let mt = meta
                            .modified()
                            .ok()
                            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|d| d.as_secs())
                            .unwrap_or(0);
                        (mt, meta.len())
                    })
                    .unwrap_or((m.local_mtime_secs, m.size_bytes));
                (mt, sz, 0)
            };
            let changed = live_mtime != m.local_mtime_secs
                || live_size != m.size_bytes
                || live_paths_hash != cached_paths_hash;
            let has_full = m
                .content_fingerprint
                .as_deref()
                .map(|f| f.starts_with("sha256:"))
                .unwrap_or(false);
            if has_full && !changed {
                continue;
            }
            jobs.push(HashJob {
                package_id: m.package_id.clone(),
                file_path: m.file_path.clone(),
                is_dir,
                mtime_secs: live_mtime,
                size_bytes: live_size,
                paths_hash: live_paths_hash,
            });
        }
        jobs
    }

    pub fn apply_computed_hashes(&mut self, computed: HashJobResult) {
        if computed.is_empty() {
            return;
        }
        let mut sha_cache = load_sha256_cache(&self.store.data_dir);
        for (pkg_id, (file_path, mtime_secs, size_bytes, paths_hash, hash)) in &computed {
            sha_cache.insert(
                file_path.clone(),
                CachedSha256 {
                    mtime_secs: *mtime_secs,
                    size_bytes: *size_bytes,
                    paths_hash: *paths_hash,
                    hash: hash.clone(),
                },
            );
            if let Some(sc) = self.scan_cache.get_mut(file_path) {
                sc.mtime_secs = *mtime_secs;
                sc.size_bytes = *size_bytes;
                sc.paths_hash = *paths_hash;
            }
            if let Some(m) = self.mods_by_id.get_mut(pkg_id) {
                m.content_fingerprint = Some(hash.clone());
                m.local_mtime_secs = *mtime_secs;
                m.size_bytes = *size_bytes;
            }
        }
        for m in &mut self.mods {
            if let Some((_, mtime_secs, size_bytes, _, hash)) = computed.get(&m.package_id) {
                m.content_fingerprint = Some(hash.clone());
                m.local_mtime_secs = *mtime_secs;
                m.size_bytes = *size_bytes;
            }
        }
        let _ = save_sha256_cache(&self.store.data_dir, &sha_cache);
    }

    #[allow(dead_code)]
    pub fn compute_full_fingerprints_for_pack(&mut self, pack: &Modpack) {
        let ids: Vec<String> = pack
            .items
            .iter()
            .filter(|i| i.enabled)
            .map(|i| i.package_id.clone())
            .collect();
        let jobs = self.collect_hash_jobs_for_ids(&ids);
        let computed = run_hash_jobs(&jobs, None, None);
        self.apply_computed_hashes(computed);
    }

    #[allow(dead_code)]
    pub fn parse_share_verified(&mut self, input: &str) -> Result<ShareImportPreview, String> {
        let initial = self.parse_share(input)?;
        let need_ids: Vec<String> = initial
            .items
            .iter()
            .filter(|it| {
                it.enabled
                    && it.status == "matched"
                    && it.mp_optional != Some(true)
                    && it
                        .expected_fingerprint
                        .as_deref()
                        .map(|f| f.starts_with("sha256:"))
                        .unwrap_or(false)
            })
            .filter_map(|it| {
                it.matched_mod
                    .as_ref()
                    .map(|m| m.package_id.clone())
                    .or_else(|| it.package_id.clone())
            })
            .collect();
        if !need_ids.is_empty() {
            let jobs = self.collect_hash_jobs_for_ids(&need_ids);
            if !jobs.is_empty() {
                let computed = run_hash_jobs(&jobs, None, None);
                self.apply_computed_hashes(computed);
                return self.parse_share(input);
            }
        }
        Ok(initial)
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
            let escaped = file_path.replace('/', "\\").replace('"', "");
            hidden_command("explorer.exe")
                .raw_arg(format!("/select,\"{escaped}\""))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::GamePathOverrides;

    #[test]
    fn refuses_cross_game_apply_and_missing_enabled_mods_leaving_profile_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let ats_docs = tmp.path().join("ats_docs");
        let prof_dir = ats_docs.join("profiles").join("5141");
        fs::create_dir_all(&prof_dir).unwrap();
        let sii_path = prof_dir.join("profile.sii");
        let original = "SiiNunit\n{\nuser_profile : _nameless.1 {\n profile_name: \"QA ats\"\n active_mods: 0\n}\n}\n";
        fs::write(&sii_path, original).unwrap();

        let store = PackStore::new(Some(tmp.path().join("data")));
        let settings = AppSettings {
            active_game: GameId::Ats,
            ats_paths: GamePathOverrides {
                docs_dir: Some(ats_docs.to_string_lossy().into_owned()),
                local_mod_dir: Some(ats_docs.join("mod").to_string_lossy().into_owned()),
                steam_workshop_dir: None,
            },
            ..Default::default()
        };
        store.save_settings(settings.clone()).unwrap();
        let paths = discover_ets2_paths(&settings);
        let engine = Engine {
            store,
            paths,
            mods: Vec::new(),
            mods_by_id: HashMap::new(),
            internal_paths_by_pkg: HashMap::new(),
            scan_cache: HashMap::new(),
            scan_warnings: Vec::new(),
        };

        // 1. ETS2 pack cannot apply to ATS profile
        let ets2_pack = Modpack {
            id: "p1".into(),
            game: GameId::Ets2,
            name: "ETS2 Pack".into(),
            description: String::new(),
            game_version: None,
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: Vec::new(),
        };
        assert!(engine
            .apply_profile("ats:local:5141", &ets2_pack, true)
            .is_err());
        assert_eq!(fs::read_to_string(&sii_path).unwrap(), original);

        // 2. ATS pack with missing enabled mod cannot apply
        let ats_missing_pack = Modpack {
            game: GameId::Ats,
            items: vec![ModpackItem {
                package_id: "missing_mod".into(),
                display_name: "Missing Mod".into(),
                enabled: true,
                source: None,
                workshop_id: None,
                version: None,
                note: None,
            }],
            ..ets2_pack
        };
        let diff = engine
            .diff_profile("ats:local:5141", &ats_missing_pack)
            .unwrap();
        assert_eq!(diff.missing_enabled.len(), 1);
        assert!(engine
            .apply_profile("ats:local:5141", &ats_missing_pack, true)
            .is_err());
        assert_eq!(fs::read_to_string(&sii_path).unwrap(), original);
    }

    #[test]
    fn apply_refuses_when_cached_mod_vanishes_between_diff_and_confirm() {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("ets2_docs");
        let mod_dir = docs.join("mod");
        let prof_dir = docs.join("profiles").join("5141");
        fs::create_dir_all(&mod_dir).unwrap();
        fs::create_dir_all(&prof_dir).unwrap();

        let sii_path = prof_dir.join("profile.sii");
        let original = "SiiNunit\n{\nuser_profile : _nameless.1 {\n profile_name: \"QA\"\n active_mods: 0\n}\n}\n";
        fs::write(&sii_path, original).unwrap();

        let mod_file = mod_dir.join("vanish_mod.scs");
        fs::write(&mod_file, b"dummy").unwrap();

        let store = PackStore::new(Some(tmp.path().join("data")));
        let settings = AppSettings {
            active_game: GameId::Ets2,
            ets2_paths: GamePathOverrides {
                docs_dir: Some(docs.to_string_lossy().into_owned()),
                local_mod_dir: Some(mod_dir.to_string_lossy().into_owned()),
                steam_workshop_dir: None,
            },
            ..Default::default()
        };
        store.save_settings(settings.clone()).unwrap();
        let paths = discover_ets2_paths(&settings);
        let mut scan_cache = HashMap::new();
        let (mods, internal_paths_by_pkg, scan_warnings) =
            scan_all_mods(&paths, &HashMap::new(), &mut scan_cache);
        let mods_by_id = mods
            .iter()
            .map(|m| (m.package_id.clone(), m.clone()))
            .collect();
        let engine = Engine {
            store,
            paths,
            mods,
            mods_by_id,
            internal_paths_by_pkg,
            scan_cache,
            scan_warnings,
        };

        let pack = Modpack {
            id: "p1".into(),
            game: GameId::Ets2,
            name: "Pack".into(),
            description: String::new(),
            game_version: None,
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![ModpackItem {
                package_id: "vanish_mod".into(),
                display_name: "Vanish Mod".into(),
                enabled: true,
                source: None,
                workshop_id: None,
                version: None,
                note: None,
            }],
        };

        // Preview succeeds while file exists
        let diff = engine.diff_profile("ets2:local:5141", &pack).unwrap();
        assert!(diff.missing_enabled.is_empty());

        // Delete the mod file AFTER preview, WITHOUT rescanning engine
        fs::remove_file(&mod_file).unwrap();

        // Final apply MUST revalidate filesystem and abort, leaving profile.sii untouched
        assert!(engine
            .apply_profile("ets2:local:5141", &pack, true)
            .is_err());
        assert_eq!(fs::read_to_string(&sii_path).unwrap(), original);
    }

    #[test]
    fn fresh_recipient_automatically_verifies_identical_convoy_pack_as_ready() {
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        let tmp = tempfile::tempdir().unwrap();
        let make_env = |name: &str| {
            let docs = tmp.path().join(format!("{name}_docs"));
            let mod_dir = docs.join("mod");
            fs::create_dir_all(&mod_dir).unwrap();
            fs::write(
                docs.join("game.log.txt"),
                "00:00:01.000 : Euro Truck Simulator 2 init ver.1.58.1.4s\n",
            )
            .unwrap();
            let f = fs::File::create(mod_dir.join("shared_truck.zip")).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file(
                "manifest.sii",
                SimpleFileOptions::default().last_modified_time(zip::DateTime::default()),
            )
            .unwrap();
            zw.write_all(
                b"SiiNunit\n{\nmod_package : .p {\n display_name: \"Shared Truck\"\n package_version: \"2.0\"\n}\n}\n",
            )
            .unwrap();
            zw.finish().unwrap();

            let store = PackStore::new(Some(tmp.path().join(format!("{name}_data"))));
            let settings = AppSettings {
                active_game: GameId::Ets2,
                ets2_paths: GamePathOverrides {
                    docs_dir: Some(docs.to_string_lossy().into_owned()),
                    local_mod_dir: Some(mod_dir.to_string_lossy().into_owned()),
                    steam_workshop_dir: None,
                },
                ..Default::default()
            };
            store.save_settings(settings.clone()).unwrap();
            let paths = discover_ets2_paths(&settings);
            let mut scan_cache = HashMap::new();
            let (mods, internal_paths_by_pkg, scan_warnings) =
                scan_all_mods(&paths, &HashMap::new(), &mut scan_cache);
            let mods_by_id = mods
                .iter()
                .map(|m| (m.package_id.clone(), m.clone()))
                .collect();
            Engine {
                store,
                paths,
                mods,
                mods_by_id,
                internal_paths_by_pkg,
                scan_cache,
                scan_warnings,
            }
        };

        let mut sender = make_env("sender");
        let mut recipient = make_env("recipient");

        let pack = Modpack {
            id: "p1".into(),
            game: GameId::Ets2,
            name: "Convoy".into(),
            description: String::new(),
            game_version: Some("1.58.1.4s".into()),
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![ModpackItem {
                package_id: "shared_truck".into(),
                display_name: "Shared Truck".into(),
                enabled: true,
                source: Some(crate::types::ModSource::Local),
                workshop_id: None,
                version: Some("2.0".into()),
                note: None,
            }],
        };

        sender.compute_full_fingerprints_for_pack(&pack);
        let code = sender.export_share(&pack).unwrap().share_code;

        // Fresh recipient has never hashed before, calls parse_share_verified => Ready!
        let preview = recipient.parse_share_verified(&code).unwrap();
        assert_eq!(
            preview.convoy_readiness,
            crate::types::ConvoyReadiness::Ready
        );
        assert_eq!(preview.unverified_count, 0);
    }

    #[test]
    fn restore_backup_blocks_legacy_none_game_in_ats_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let store = PackStore::new(Some(tmp.path().join("data")));
        let prof_path = tmp.path().join("profile.sii");
        fs::write(&prof_path, b"SiiNunit {}").unwrap();
        let mut entry = store
            .create_backup(GameId::Ets2, "ets2:local:1", "Legacy", &prof_path)
            .unwrap();
        // Simulate legacy backup with missing game field (defaults to Ets2)
        entry.game = None;
        let idx_path = tmp.path().join("data").join("backups.json");
        fs::write(
            &idx_path,
            serde_json::to_string(&vec![entry.clone()]).unwrap(),
        )
        .unwrap();

        let ats_settings = AppSettings {
            active_game: GameId::Ats,
            ..Default::default()
        };
        let engine = Engine {
            store,
            paths: discover_ets2_paths(&ats_settings),
            mods: Vec::new(),
            mods_by_id: HashMap::new(),
            internal_paths_by_pkg: HashMap::new(),
            scan_cache: HashMap::new(),
            scan_warnings: Vec::new(),
        };
        assert!(engine.restore_backup(&entry.id, true).is_err());
    }

    #[test]
    fn caches_directory_mod_sha256_hashes_across_jobs() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_dir = tmp.path().join("local_mod_dir");
        fs::create_dir_all(mod_dir.join("def")).unwrap();
        fs::write(mod_dir.join("def").join("test.sii"), b"SiiNunit {}").unwrap();
        let store = PackStore::new(Some(tmp.path().join("data")));
        let settings = AppSettings {
            active_game: GameId::Ets2,
            ets2_paths: GamePathOverrides {
                docs_dir: Some(tmp.path().to_string_lossy().into_owned()),
                local_mod_dir: Some(tmp.path().to_string_lossy().into_owned()),
                steam_workshop_dir: None,
            },
            ..Default::default()
        };
        store.save_settings(settings.clone()).unwrap();
        let paths = discover_ets2_paths(&settings);
        let mut scan_cache = HashMap::new();
        let (mods, internal_paths_by_pkg, scan_warnings) =
            scan_all_mods(&paths, &HashMap::new(), &mut scan_cache);
        let mods_by_id = mods
            .iter()
            .map(|m| (m.package_id.clone(), m.clone()))
            .collect();
        let mut engine = Engine {
            store,
            paths,
            mods,
            mods_by_id,
            internal_paths_by_pkg,
            scan_cache,
            scan_warnings,
        };
        let jobs1 = engine.collect_hash_jobs_for_ids(&["local_mod_dir".into()]);
        assert_eq!(jobs1.len(), 1);
        let computed = run_hash_jobs(&jobs1, None, None);
        engine.apply_computed_hashes(computed);

        // Second call must skip re-hashing unchanged directory mod!
        let jobs2 = engine.collect_hash_jobs_for_ids(&["local_mod_dir".into()]);
        assert!(jobs2.is_empty());

        // Renaming a file inside the directory mod (same size & mtime!) MUST invalidate cached SHA-256
        let old_file = mod_dir.join("def").join("test.sii");
        let new_file = mod_dir.join("def").join("renamed.sii");
        fs::rename(&old_file, &new_file).unwrap();
        let jobs3 = engine.collect_hash_jobs_for_ids(&["local_mod_dir".into()]);
        assert_eq!(jobs3.len(), 1);
        let fp_before = engine
            .mods_by_id
            .get("local_mod_dir")
            .unwrap()
            .content_fingerprint
            .clone();
        let computed3 = run_hash_jobs(&jobs3, None, None);
        engine.apply_computed_hashes(computed3);
        let fp_after = engine
            .mods_by_id
            .get("local_mod_dir")
            .unwrap()
            .content_fingerprint
            .clone();
        assert_ne!(fp_before, fp_after);
    }
}
