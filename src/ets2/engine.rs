use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use uuid::Uuid;

pub use crate::ets2::conflict_export::ModFileTextRead;
#[cfg(test)]
pub use crate::ets2::conflict_export::MOD_TEXT_PREVIEW_LIMIT;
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
use crate::ets2::game_config::validate_launch_args;
use crate::ets2::hashfs::{is_valid_sha256_fingerprint, DiskProbe, FileIdentity};
use crate::ets2::mod_scanner::{get_mod_icon_bytes, scan_all_mods, CachedMod};
use crate::ets2::profile_clone::cleanup_orphan_clone_staging;
use crate::ets2::server_packages::{
    package_validated_server_bundle, validate_server_packages_dir, ServerExportValidation,
};
use crate::ets2::share_codec::{
    export_convoy_server_packages, export_readable_text, export_share_code, export_share_json,
};
use crate::ets2::sii_crypto::decrypt_sii_bytes;
use crate::ets2::sii_parser::{
    parse_profile_sii, rewrite_profile_active_mods, version_pattern_matches,
};
use crate::ets2::steam_api::{load_cache, now_unix_secs, save_cache, WorkshopMeta};
#[cfg(test)]
pub use crate::ets2::verification::HashJobOutcome;
pub use crate::ets2::verification::{
    check_mod_availability_on_disk, collect_async_verification_jobs, hydrate_cached_fingerprints,
    run_hash_jobs, EphemeralHash, HashJob, HashJobResult,
};
use crate::store::PackStore;
use crate::types::{
    AppSettings, ApplyDiffResult, ApplyProfileResult, BackupEntry, ConflictReport, CrashLogReport,
    GameId, ModInfo, Modpack, ModpackItem, ProfileActiveMod, ProfileInfo, ShareExportResult,
    ShareImportPreview, SystemStatus,
};

pub(crate) fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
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
    pub verified_identities: HashMap<String, FileIdentity>,
    pub scan_warnings: Vec<String>,
}

impl Engine {
    pub fn new() -> Self {
        Self::init(true)
    }

    /// Initializes the engine without running orphan clone-staging cleanup so headless
    /// `--smoke-test` invocations never race with an active GUI profile clone.
    pub fn new_for_smoke_test() -> Self {
        Self::init(false)
    }

    fn init(run_orphan_cleanup: bool) -> Self {
        let store = PackStore::new(None);
        Self::init_with_store(store, run_orphan_cleanup)
    }

    fn init_with_store(store: PackStore, run_orphan_cleanup: bool) -> Self {
        let paths = discover_ets2_paths(&store.get_settings());
        if run_orphan_cleanup {
            if let Some(ref docs) = paths.ets2_docs_dir {
                cleanup_orphan_clone_staging(docs);
            }
        }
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
        let verified_identities =
            hydrate_cached_fingerprints(&store.data_dir, &mut mods, &scan_cache, &ws_cache);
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
            verified_identities,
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
            verified_identities: HashMap::new(),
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
        let verified_identities = hydrate_cached_fingerprints(
            &self.store.data_dir,
            &mut mods,
            &self.scan_cache,
            &ws_cache,
        );
        self.mods_by_id = mods
            .iter()
            .map(|m| (m.package_id.clone(), m.clone()))
            .collect();
        self.mods = mods;
        self.internal_paths_by_pkg = internal_paths_by_pkg;
        self.verified_identities = verified_identities;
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
        matches!(check_mod_availability_on_disk(m), DiskProbe::Present(_))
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

        let reordered_count = compute_lis_reordered_count(&shared_before, &shared_after);
        let unchanged_count = shared_before.len().saturating_sub(reordered_count);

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
        // Read profile.sii once so the backup and the rewritten output originate from the exact same bytes.
        let raw = fs::read(sii_path).map_err(|e| e.to_string())?;
        let dec = decrypt_sii_bytes(&raw)?;
        let backup = self.store.create_backup_from_bytes(
            self.paths.active_game,
            &profile.id,
            &profile.profile_name,
            sii_path,
            &raw,
        )?;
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
        if backup.size_bytes > 0 && raw.len() as u64 != backup.size_bytes {
            return Err(format!(
                "Backup file size mismatch (on disk {} bytes vs recorded {} bytes); aborting restore to prevent profile corruption.",
                raw.len(),
                backup.size_bytes
            ));
        }
        let dec = decrypt_sii_bytes(&raw)
            .map_err(|e| format!("Backup file is not a valid profile.sii: {e}"))?;
        if !dec.text.contains("SiiNunit")
            || !dec.text.contains("user_profile")
            || !dec.text.contains('{')
            || !dec.text.contains('}')
        {
            return Err(
                "Backup file does not contain a complete user_profile SiiNunit block.".into(),
            );
        }
        let parsed = parse_profile_sii(&dec.text);
        if parsed.profile_name.trim().is_empty() {
            return Err("Backup file is missing a valid profile_name inside user_profile.".into());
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
        self.export_share_inner(pack, None, false)
    }

    pub fn export_share_after_worker(
        &self,
        pack: &Modpack,
        ephemeral_fresh: Option<&HashMap<String, EphemeralHash>>,
    ) -> Result<ShareExportResult, String> {
        self.export_share_inner(pack, ephemeral_fresh, true)
    }

    fn export_share_inner(
        &self,
        pack: &Modpack,
        ephemeral_fresh: Option<&HashMap<String, EphemeralHash>>,
        trust_worker_dir_state: bool,
    ) -> Result<ShareExportResult, String> {
        let mut effective_pack = pack.clone();
        if effective_pack.game_version.is_none() {
            effective_pack.game_version = self.paths.ets2_version.clone();
        }
        // Live-check disk availability & identity for ALL pack items (enabled AND disabled)
        // so stale or uncertain hashes can never leak into any export format.
        let mut live_mods_by_id = self.mods_by_id.clone();
        for item in &effective_pack.items {
            if let Some(m) = live_mods_by_id.get_mut(&item.package_id) {
                let is_dir = m.archive_type == crate::types::ArchiveType::Directory;
                let probe = if trust_worker_dir_state && is_dir {
                    let p = Path::new(&m.file_path);
                    if !p.is_dir() {
                        DiskProbe::Missing
                    } else if !item.enabled {
                        // Never walk a disabled directory mod synchronously on the UI thread;
                        // treat as unprobed so any stale sha256 fingerprint is stripped cleanly.
                        DiskProbe::Unreadable("Disabled directory mod not probed by worker".into())
                    } else if let Some(id) = self.verified_identities.get(&m.file_path) {
                        DiskProbe::Present(id.clone())
                    } else if let Some(eh) = ephemeral_fresh
                        .and_then(|map| map.get(&m.package_id))
                        .filter(|eh| eh.file_path == m.file_path)
                    {
                        DiskProbe::Present(eh.identity.clone())
                    } else {
                        DiskProbe::Unreadable("Directory not verified by worker".into())
                    }
                } else {
                    check_mod_availability_on_disk(m)
                };
                match probe {
                    DiskProbe::Present(live_id) => {
                        let persistent_ok = live_id.identity_certain
                            && self.verified_identities.get(&m.file_path) == Some(&live_id);
                        if persistent_ok {
                            // Keep verified persistent sha256 fingerprint
                        } else if let Some(eh) =
                            ephemeral_fresh.and_then(|map| map.get(&m.package_id))
                        {
                            if eh.file_path == m.file_path
                                && eh.identity == live_id
                                && is_valid_sha256_fingerprint(&eh.hash)
                            {
                                m.content_fingerprint = Some(eh.hash.clone());
                            } else if m
                                .content_fingerprint
                                .as_deref()
                                .map(is_valid_sha256_fingerprint)
                                .unwrap_or(false)
                            {
                                m.content_fingerprint = None;
                            }
                        } else if m
                            .content_fingerprint
                            .as_deref()
                            .map(is_valid_sha256_fingerprint)
                            .unwrap_or(false)
                        {
                            m.content_fingerprint = None;
                        }
                    }
                    DiskProbe::Missing | DiskProbe::Unreadable(_) => {
                        m.content_fingerprint = None;
                    }
                }
            }
        }
        let (server_packages_sii, server_packages_summary) =
            export_convoy_server_packages(&effective_pack, &live_mods_by_id);
        Ok(ShareExportResult {
            share_code: export_share_code(&effective_pack, &live_mods_by_id)?,
            text_list: export_readable_text(&effective_pack, &live_mods_by_id, false),
            text_list_with_links: export_readable_text(&effective_pack, &live_mods_by_id, true),
            json: export_share_json(&effective_pack, &live_mods_by_id)?,
            server_packages_sii,
            server_packages_summary,
        })
    }

    pub fn validate_server_export(&self, dir: &Path, pack: &Modpack) -> ServerExportValidation {
        validate_server_packages_dir(dir, pack, &self.mods_by_id)
    }

    #[allow(dead_code)]
    pub fn package_server_bundle(
        &self,
        dir: &Path,
        pack: &Modpack,
        dest_zip: &Path,
    ) -> Result<ServerExportValidation, String> {
        package_validated_server_bundle(dir, pack, &self.mods_by_id, dest_zip)
    }

    pub fn list_mod_files(&self, package_id: &str) -> &[String] {
        self.internal_paths_by_pkg
            .get(package_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn read_mod_file_text_info(
        &self,
        package_id: &str,
        internal_path: &str,
    ) -> Result<ModFileTextRead, String> {
        crate::ets2::conflict_export::read_mod_file_text_info(self, package_id, internal_path)
    }

    #[allow(dead_code)]
    pub fn read_mod_file_text(
        &self,
        package_id: &str,
        internal_path: &str,
    ) -> Result<String, String> {
        self.read_mod_file_text_info(package_id, internal_path)
            .map(|r| r.text)
    }

    pub fn export_full_conflict_comparison(
        &self,
        winner_package_id: &str,
        overridden_package_id: &str,
        internal_path: &str,
    ) -> Result<(PathBuf, PathBuf, bool), String> {
        crate::ets2::conflict_export::export_full_conflict_comparison(
            self,
            winner_package_id,
            overridden_package_id,
            internal_path,
        )
    }

    pub fn open_exported_diff_file(&self, path: &Path) -> Result<(), String> {
        crate::ets2::conflict_export::open_exported_diff_file(self, path)
    }

    #[cfg(test)]
    pub fn clone_profile(&self, profile_id: &str, new_name: &str) -> Result<ProfileInfo, String> {
        crate::ets2::profile_clone::clone_profile_with_hook(self, profile_id, new_name, |_| Ok(()))
    }

    #[cfg(test)]
    pub(crate) fn clone_profile_with_hook<F>(
        &self,
        profile_id: &str,
        new_name: &str,
        before_publish: F,
    ) -> Result<ProfileInfo, String>
    where
        F: FnOnce(&Path) -> Result<(), String>,
    {
        crate::ets2::profile_clone::clone_profile_with_hook(
            self,
            profile_id,
            new_name,
            before_publish,
        )
    }

    pub fn parse_share(&self, input: &str) -> Result<ShareImportPreview, String> {
        self.parse_share_with_ephemeral(input, None)
    }

    pub fn parse_share_with_ephemeral(
        &self,
        input: &str,
        ephemeral_fresh: Option<&HashMap<String, EphemeralHash>>,
    ) -> Result<ShareImportPreview, String> {
        self.parse_share_inner(input, ephemeral_fresh, false)
    }

    pub fn parse_share_after_worker(
        &self,
        input: &str,
        ephemeral_fresh: Option<&HashMap<String, EphemeralHash>>,
    ) -> Result<ShareImportPreview, String> {
        self.parse_share_inner(input, ephemeral_fresh, true)
    }

    fn parse_share_inner(
        &self,
        input: &str,
        ephemeral_fresh: Option<&HashMap<String, EphemeralHash>>,
        trust_worker_dir_state: bool,
    ) -> Result<ShareImportPreview, String> {
        let mut preview = crate::ets2::share_codec::parse_shared_load_order(
            input,
            &self.mods,
            self.paths.active_game,
            self.paths.ets2_version.as_deref(),
        )?;
        crate::ets2::verification::revalidate_share_preview_against_disk(
            self,
            &mut preview,
            ephemeral_fresh,
            trust_worker_dir_state,
        );
        Ok(preview)
    }

    pub fn invalidate_all_fingerprints_for_ids(&mut self, package_ids: &[String]) {
        crate::ets2::verification::invalidate_all_fingerprints_for_ids(self, package_ids);
    }

    #[allow(dead_code)]
    pub fn invalidate_unavailable_or_stale_fingerprints(&mut self, package_ids: &[String]) {
        crate::ets2::verification::invalidate_unavailable_or_stale_fingerprints(self, package_ids);
    }

    #[allow(dead_code)]
    pub fn collect_hash_jobs_for_ids(&self, package_ids: &[String]) -> Vec<HashJob> {
        self.collect_hash_jobs_for_ids_forced(package_ids, false)
    }

    pub fn collect_hash_jobs_for_ids_forced(
        &self,
        package_ids: &[String],
        force: bool,
    ) -> Vec<HashJob> {
        crate::ets2::verification::collect_hash_jobs_for_ids_forced(self, package_ids, force)
    }

    pub fn collect_async_verification_jobs(
        &self,
        package_ids: &[String],
        force: bool,
    ) -> Vec<HashJob> {
        collect_async_verification_jobs(self, package_ids, force)
    }

    pub fn apply_computed_hashes(
        &mut self,
        computed: HashJobResult,
    ) -> HashMap<String, EphemeralHash> {
        crate::ets2::verification::apply_computed_hashes(self, computed)
    }

    #[allow(dead_code)]
    pub fn compute_full_fingerprints_for_pack(&mut self, pack: &Modpack) {
        crate::ets2::verification::compute_full_fingerprints_for_pack(self, pack);
    }

    #[allow(dead_code)]
    pub fn parse_share_verified(&mut self, input: &str) -> Result<ShareImportPreview, String> {
        self.parse_share_verified_forced(input, false)
    }

    #[allow(dead_code)]
    pub fn parse_share_verified_forced(
        &mut self,
        input: &str,
        force: bool,
    ) -> Result<ShareImportPreview, String> {
        crate::ets2::verification::parse_share_verified_forced(self, input, force)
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
        let settings = self.store.get_settings();
        let raw_args = match self.paths.active_game {
            GameId::Ets2 => &settings.ets2_launch_args,
            GameId::Ats => &settings.ats_launch_args,
        };
        let args = validate_launch_args(raw_args)?;
        let app_id = self.paths.active_game.steam_app_id();
        let url = if args.is_empty() {
            format!("steam://rungameid/{app_id}")
        } else {
            let joined = args.join("%20");
            format!("steam://rungameid/{app_id}//{joined}")
        };
        open_external_url(&url)
    }
}

/// Computes how many items must move to transform `before` order into `after` order
/// using Longest Increasing Subsequence (LIS).
pub fn compute_lis_reordered_count(before: &[&str], after: &[&str]) -> usize {
    if before.len() <= 1 || before.len() != after.len() {
        return 0;
    }
    let pos_after: HashMap<&str, usize> =
        after.iter().enumerate().map(|(i, &id)| (id, i)).collect();
    let seq: Vec<usize> = before
        .iter()
        .filter_map(|id| pos_after.get(id).copied())
        .collect();
    if seq.is_empty() {
        return 0;
    }
    let mut tails: Vec<usize> = Vec::new();
    for x in seq {
        match tails.binary_search(&x) {
            Ok(_) => {}
            Err(idx) => {
                if idx == tails.len() {
                    tails.push(x);
                } else {
                    tails[idx] = x;
                }
            }
        }
    }
    before.len().saturating_sub(tails.len())
}

#[derive(Debug, Clone)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub release_url: String,
}

fn parse_semver(v: &str) -> (u64, u64, u64) {
    let clean = v.trim().trim_start_matches(['v', 'V']);
    let mut parts = clean.split('.').map(|s| {
        let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.parse::<u64>().unwrap_or(0)
    });
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

pub fn check_for_updates() -> Result<UpdateCheckResult, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(5))
        .timeout_read(std::time::Duration::from_secs(5))
        .build();
    let resp = agent
        .get("https://api.github.com/repos/legendary-cookie/haulpack/releases/latest")
        .set(
            "User-Agent",
            concat!("ALL-TS-Mod-Manager/", env!("CARGO_PKG_VERSION")),
        )
        .call()
        .map_err(|e| format!("Update check failed: {e}"))?;
    let body = resp
        .into_string()
        .map_err(|e| format!("Failed to read update response: {e}"))?;
    let val: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| format!("Invalid update response JSON: {e}"))?;
    let latest_version = val
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or(env!("CARGO_PKG_VERSION"))
        .trim_start_matches(['v', 'V'])
        .to_string();
    let release_url = val
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or("https://github.com/legendary-cookie/haulpack/releases")
        .to_string();
    let current_version = env!("CARGO_PKG_VERSION").to_string();
    let update_available = parse_semver(&latest_version) > parse_semver(&current_version);
    Ok(UpdateCheckResult {
        current_version,
        latest_version,
        update_available,
        release_url,
    })
}

fn validate_external_url(url: &str) -> Result<(), String> {
    if url.is_empty()
        || url.chars().any(|c| {
            c.is_control()
                || c.is_whitespace()
                || matches!(
                    c,
                    '"' | '\'' | '\\' | '&' | '|' | '^' | '<' | '>' | ';' | '`' | '$'
                )
        })
    {
        return Err("Blocked external URL: contains disallowed characters.".into());
    }

    let is_valid_workshop = url
        .strip_prefix("https://steamcommunity.com/sharedfiles/filedetails/?id=")
        .map(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        .unwrap_or(false);

    let is_valid_launch = if url == "steam://rungameid/227300" || url == "steam://rungameid/270880"
    {
        true
    } else if let Some(rest) = url
        .strip_prefix("steam://rungameid/227300//")
        .or_else(|| url.strip_prefix("steam://rungameid/270880//"))
    {
        !rest.is_empty()
            && rest.split("%20").all(|tok| {
                !tok.is_empty() && !tok.contains('%') && validate_launch_args(tok).is_ok()
            })
    } else {
        false
    };

    let is_valid_release = if url == "https://github.com/legendary-cookie/haulpack/releases" {
        true
    } else if let Some(rest) =
        url.strip_prefix("https://github.com/legendary-cookie/haulpack/releases/")
    {
        !rest.is_empty()
            && !rest.contains("..")
            && !rest.contains('%')
            && rest
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-'))
    } else {
        false
    };

    if !is_valid_workshop && !is_valid_launch && !is_valid_release {
        return Err(
            "Blocked external URL: only Steam Workshop item IDs, ALL TS Mod Manager releases, or ETS2/ATS launch URLs are allowed."
                .into(),
        );
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn shell_execute_open(url: &str) -> Result<(), String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};

    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: *mut core::ffi::c_void,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> isize;
    }

    const SW_SHOWNORMAL: i32 = 1;
    let op_wide: Vec<u16> = OsStr::new("open").encode_wide().chain(Some(0)).collect();
    let url_wide: Vec<u16> = OsStr::new(url).encode_wide().chain(Some(0)).collect();
    let rc = unsafe {
        ShellExecuteW(
            null_mut(),
            op_wide.as_ptr(),
            url_wide.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    if rc <= 32 {
        Err(format!("Failed to open URL (ShellExecuteW code {rc})."))
    } else {
        Ok(())
    }
}

pub fn open_external_url(url: &str) -> Result<(), String> {
    validate_external_url(url)?;
    #[cfg(windows)]
    {
        shell_execute_open(url)?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(url)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(url)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ets2::hashfs::load_sha256_cache;
    use crate::ets2::mod_scanner::probe_mod_disk_state;
    use crate::ets2::profile_clone::hex_encode_lower;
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
            verified_identities: HashMap::new(),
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
            verified_identities: HashMap::new(),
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

    use crate::types::ConvoyReadiness::{NotReady, Ready};
    use std::time::{Duration, UNIX_EPOCH};
    fn qa130_pair() -> (tempfile::TempDir, Engine, Engine, Modpack) {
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
            zw.start_file(
                "test.sii",
                SimpleFileOptions::default().last_modified_time(zip::DateTime::default()),
            )
            .unwrap();
            zw.write_all(b"test").unwrap();
            zw.finish().unwrap();

            let store = PackStore::new(Some(tmp.path().join(format!("{name}_data"))));
            let settings = AppSettings {
                active_game: GameId::Ets2,
                ets2_paths: GamePathOverrides {
                    docs_dir: Some(docs.to_string_lossy().into_owned()),
                    local_mod_dir: Some(mod_dir.to_string_lossy().into_owned()),
                    steam_workshop_dir: Some(docs.to_string_lossy().into_owned()),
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
                verified_identities: HashMap::new(),
                scan_warnings,
            }
        };

        let sender = make_env("sender");
        let recipient = make_env("recipient");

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

        (tmp, sender, recipient, pack)
    }
    #[test]
    fn qa130_same_second() {
        let (_tmp, mut a, mut b, p) = qa130_pair();
        a.compute_full_fingerprints_for_pack(&p);
        let exp = a.export_share(&p).unwrap();
        let f = PathBuf::from(&b.mods_by_id["shared_truck"].file_path);
        let set_time = |n: u64| {
            fs::File::options()
                .write(true)
                .open(&f)
                .unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_millis(1790000000000 + n))
                .unwrap()
        };
        set_time(100);
        b.refresh();
        assert_eq!(
            b.parse_share_verified(&exp.share_code)
                .unwrap()
                .convoy_readiness,
            Ready
        );
        let mut bytes = fs::read(&f).unwrap();
        let ix: Vec<_> = bytes
            .windows(8)
            .enumerate()
            .filter(|(_, x)| *x == b"test.sii")
            .map(|(i, _)| i)
            .collect();
        assert_eq!(ix.len(), 2);
        for i in ix {
            bytes[i] = b'b';
        }
        fs::write(&f, bytes).unwrap();
        set_time(850);
        b.refresh();
        let preview = b.parse_share_verified(&exp.share_code).unwrap();
        println!("same second after change {:?}", preview.convoy_readiness);
        assert_eq!(preview.convoy_readiness, NotReady);
    }

    #[test]
    fn qa130_removed() {
        let (_tmp, mut a, mut b, p) = qa130_pair();
        a.compute_full_fingerprints_for_pack(&p);
        let exp = a.export_share(&p).unwrap();
        assert_eq!(
            b.parse_share_verified(&exp.share_code)
                .unwrap()
                .convoy_readiness,
            Ready
        );
        fs::rename(
            PathBuf::from(&b.mods_by_id["shared_truck"].file_path),
            _tmp.path().join("missing.hold"),
        )
        .unwrap();
        assert!(!b.is_mod_available_on_disk("shared_truck"));
        let status = b
            .parse_share_verified(&exp.share_code)
            .unwrap()
            .convoy_readiness;
        println!("after disappearance {:?}", status);
        assert_eq!(status, NotReady);
    }
    #[test]
    fn qa130_server_cap() {
        let (_tmp, _, _, mut p) = qa130_pair();
        let mut i = p.items[0].clone();
        p.items = (0..101)
            .map(|n| {
                i.package_id = format!("mod{n}");
                i.clone()
            })
            .collect();
        let (data, report) =
            crate::ets2::share_codec::export_convoy_server_packages(&p, &Default::default());
        println!(
            "server cap {report} entries={}",
            data.matches("mod_list[").count()
        );
        assert!(report.contains("WARNING"));
        assert!(data.is_empty(), "over-cap payload still available");
    }
    #[test]
    fn fresh_recipient_automatically_verifies_identical_convoy_pack_as_ready() {
        let (_tmp, mut sender, mut recipient, pack) = qa130_pair();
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
            verified_identities: HashMap::new(),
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
            verified_identities: HashMap::new(),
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

    #[test]
    fn lis_reordered_count_reports_single_move_not_entire_list() {
        let before: Vec<&str> = vec!["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"];
        let mut after = before.clone();
        let moved = after.remove(9);
        after.insert(0, moved);
        assert_eq!(compute_lis_reordered_count(&before, &after), 1);
    }

    #[test]
    fn clones_local_profile_and_reads_mod_files_across_dir_and_zip() {
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("ets2_docs");
        let mod_dir = docs.join("mod");
        let prof_dir = docs.join("profiles").join("4d61696e"); // "Main"
        fs::create_dir_all(&mod_dir).unwrap();
        fs::create_dir_all(&prof_dir).unwrap();
        fs::write(
            prof_dir.join("profile.sii"),
            "SiiNunit\n{\nuser_profile : _nameless.1 {\n profile_name: \"Main\"\n active_mods: 0\n}\n}\n",
        )
        .unwrap();

        let dir_mod = mod_dir.join("dir_mod");
        fs::create_dir_all(dir_mod.join("def")).unwrap();
        fs::write(dir_mod.join("def").join("hello.sii"), "dir_content").unwrap();

        {
            let f = fs::File::create(mod_dir.join("zip_mod.zip")).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("def/hello.sii", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"zip_content").unwrap();
            zw.finish().unwrap();
        }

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
            verified_identities: HashMap::new(),
            scan_warnings,
        };

        assert_eq!(
            engine
                .read_mod_file_text("dir_mod", "def/hello.sii")
                .unwrap(),
            "dir_content"
        );
        assert_eq!(
            engine
                .read_mod_file_text("zip_mod", "def/hello.sii")
                .unwrap(),
            "zip_content"
        );
        assert!(engine
            .list_mod_files("dir_mod")
            .contains(&"def/hello.sii".to_string()));
        assert!(engine
            .read_mod_file_text("dir_mod", "../escape.txt")
            .is_err());

        let cloned = engine
            .clone_profile("ets2:local:4d61696e", "Convoy Copy")
            .unwrap();
        assert_eq!(cloned.profile_name, "Convoy Copy");
        let local_profiles: Vec<_> = engine
            .profiles()
            .into_iter()
            .filter(|p| p.storage_type == "local")
            .collect();
        assert_eq!(local_profiles.len(), 2);
        assert!(local_profiles.iter().any(|p| p.profile_name == "Main"));
        assert!(local_profiles
            .iter()
            .any(|p| p.profile_name == "Convoy Copy"));

        // Attempting to clone over an existing destination must fail WITHOUT deleting or modifying it
        let sentinel_dir = docs
            .join("profiles")
            .join(hex_encode_lower(b"Existing Profile"));
        fs::create_dir_all(&sentinel_dir).unwrap();
        let sentinel_sii = sentinel_dir.join("profile.sii");
        let sentinel_content = "SiiNunit\n{\nuser_profile : _nameless.9 {\n profile_name: \"Existing Profile\"\n active_mods: 0\n}\n}\n";
        fs::write(&sentinel_sii, sentinel_content).unwrap();

        let err = engine
            .clone_profile("ets2:local:4d61696e", "Existing Profile")
            .unwrap_err();
        assert!(err.contains("already exists"));
        assert!(sentinel_dir.is_dir());
        assert_eq!(fs::read_to_string(&sentinel_sii).unwrap(), sentinel_content);
    }

    #[test]
    fn validate_external_url_rejects_shell_metacharacters() {
        assert!(
            validate_external_url("https://github.com/legendary-cookie/haulpack/releases").is_ok()
        );
        assert!(validate_external_url(
            "https://github.com/legendary-cookie/haulpack/releases/tag/v1.3.0"
        )
        .is_ok());
        assert!(validate_external_url(
            "https://steamcommunity.com/sharedfiles/filedetails/?id=123456"
        )
        .is_ok());
        assert!(validate_external_url("steam://rungameid/227300").is_ok());
        assert!(validate_external_url("steam://rungameid/227300//-nointro%20-homedir").is_ok());

        for bad in [
            "https://github.com/legendary-cookie/haulpack/releases/tag/v1.0&calc.exe",
            "https://github.com/legendary-cookie/haulpack/releases/tag/v1.0|whoami",
            "https://github.com/legendary-cookie/haulpack/releases/tag/v1.0;id",
            "https://github.com/legendary-cookie/haulpack/releases/tag/v1.0^x",
            "https://github.com/legendary-cookie/haulpack/releases/tag/v1.0%0d%0a",
            "https://github.com/legendary-cookie/haulpack/releases/tag/v1.0$(evil)",
            "https://github.com/legendary-cookie/haulpack/releases/tag/v1.0`id`",
            "https://github.com/legendary-cookie/haulpack/releases/tag/v1.0?a=b",
            "https://github.com/legendary-cookie/haulpack/releases/../secret",
            "https://steamcommunity.com/sharedfiles/filedetails/?id=123&x=1",
            "steam://rungameid/227300//-nointro%20$(calc)",
        ] {
            assert!(
                validate_external_url(bad).is_err(),
                "Expected URL to be rejected: {bad}"
            );
        }
    }

    #[test]
    fn v1_sha256_cache_migrates_and_invalidates_legacy_entries() {
        let (_tmp, mut a, mut b, p) = qa130_pair();
        a.compute_full_fingerprints_for_pack(&p);
        let exp = a.export_share(&p).unwrap();

        let b_mod = b.mods_by_id["shared_truck"].clone();
        // Write a legacy v1 flat sha256_cache.json containing a bogus/stale hash matching whole-second mtime & size
        let legacy_json = serde_json::json!({
            b_mod.file_path.clone(): {
                "mtimeSecs": b_mod.local_mtime_secs,
                "sizeBytes": b_mod.size_bytes,
                "pathsHash": 0,
                "hash": "sha256:0000000000000000000000000000000000000000000000000000000000000000"
            }
        });
        fs::write(
            b.store.data_dir.join("sha256_cache.json"),
            serde_json::to_string_pretty(&legacy_json).unwrap(),
        )
        .unwrap();

        // Refresh must migrate & discard legacy v1 entry (NOT load bogus sha256!)
        b.refresh();
        assert!(
            !b.mods_by_id["shared_truck"]
                .content_fingerprint
                .as_deref()
                .unwrap_or("")
                .starts_with("sha256:"),
            "Legacy v1 cache entry must be invalidated during migration"
        );
        // Verification then recomputes real SHA-256 and reaches Ready
        let preview = b.parse_share_verified(&exp.share_code).unwrap();
        assert_eq!(preview.convoy_readiness, Ready);
    }

    #[test]
    fn missing_unreadable_and_post_hash_changed_files_invalidate_cache_and_never_report_ready() {
        let (_tmp, mut a, mut b, p) = qa130_pair();
        a.compute_full_fingerprints_for_pack(&p);
        let exp = a.export_share(&p).unwrap();

        // Reach Ready and confirm v2 cache persisted
        assert_eq!(
            b.parse_share_verified(&exp.share_code)
                .unwrap()
                .convoy_readiness,
            Ready
        );
        let f = PathBuf::from(&b.mods_by_id["shared_truck"].file_path);
        assert!(load_sha256_cache(&b.store.data_dir)
            .contains_key(&b.mods_by_id["shared_truck"].file_path));

        // 1. Force full verification still creates a job even when cached
        let forced_jobs = b.collect_hash_jobs_for_ids_forced(&["shared_truck".into()], true);
        assert_eq!(forced_jobs.len(), 1);
        let unforced_jobs = b.collect_hash_jobs_for_ids(&["shared_truck".into()]);
        assert!(unforced_jobs.is_empty());

        // 2. Unreadable outcome invalidates saved & in-memory digest and leaves item unverified (PartiallyVerified)
        let mut unreadable_res = HashMap::new();
        unreadable_res.insert(
            "shared_truck".into(),
            HashJobOutcome::Unreadable {
                file_path: b.mods_by_id["shared_truck"].file_path.clone(),
                reason: "simulated sharing lock".into(),
            },
        );
        b.apply_computed_hashes(unreadable_res);
        assert!(b.mods_by_id["shared_truck"].content_fingerprint.is_none());
        assert!(load_sha256_cache(&b.store.data_dir).is_empty());
        let after_unreadable = b.parse_share(&exp.share_code).unwrap();
        assert_eq!(
            after_unreadable.convoy_readiness,
            crate::types::ConvoyReadiness::PartiallyVerified
        );

        // 3. Background hash finishes AFTER file vanishes -> apply_computed_hashes rechecks disk and discards it
        let jobs = b.collect_hash_jobs_for_ids(&["shared_truck".into()]);
        let computed = run_hash_jobs(&jobs, None, None);
        fs::remove_file(&f).unwrap();
        b.apply_computed_hashes(computed);
        assert!(b.mods_by_id["shared_truck"].content_fingerprint.is_none());
        assert!(load_sha256_cache(&b.store.data_dir).is_empty());
        assert_eq!(
            b.parse_share(&exp.share_code).unwrap().convoy_readiness,
            NotReady
        );
    }

    #[test]
    fn mod_file_read_reports_512kib_truncation_and_external_diff_exports_complete_change() {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("ets2_docs");
        let mod_dir = docs.join("mod");
        let mod_a = mod_dir.join("mod_winner");
        let mod_b = mod_dir.join("mod_overridden");
        fs::create_dir_all(mod_a.join("def")).unwrap();
        fs::create_dir_all(mod_b.join("def")).unwrap();

        // Build > 512 KiB files whose ONLY difference is near the very end (> 512 KiB and > 400 lines)
        let pad = "same_line_padding_0123456789_abcdef_0123456789_abcdef\n".repeat(10_500);
        assert!(pad.len() > MOD_TEXT_PREVIEW_LIMIT);
        let text_a = format!("{pad}winner_tail_change\n");
        let text_b = format!("{pad}overridden_tail_change\n");
        fs::write(mod_a.join("def").join("big.sii"), &text_a).unwrap();
        fs::write(mod_b.join("def").join("big.sii"), &text_b).unwrap();

        let store = PackStore::new(Some(tmp.path().join("data")));
        let settings = AppSettings {
            active_game: GameId::Ets2,
            ets2_paths: GamePathOverrides {
                docs_dir: Some(docs.to_string_lossy().into_owned()),
                local_mod_dir: Some(mod_dir.to_string_lossy().into_owned()),
                steam_workshop_dir: Some(docs.to_string_lossy().into_owned()),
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
            verified_identities: HashMap::new(),
            scan_warnings,
        };

        let info = engine
            .read_mod_file_text_info("mod_winner", "def/big.sii")
            .unwrap();
        assert!(info.truncated);
        assert_eq!(info.bytes_read, MOD_TEXT_PREVIEW_LIMIT);
        assert_eq!(info.total_bytes, Some(text_a.len() as u64));

        let (diff_path, export_dir, truncated) = engine
            .export_full_conflict_comparison("mod_winner", "mod_overridden", "def/big.sii")
            .unwrap();
        assert!(!truncated);
        let diff_txt = fs::read_to_string(&diff_path).unwrap();
        assert!(diff_txt.contains("winner_tail_change"));
        assert!(diff_txt.contains("overridden_tail_change"));
        assert_eq!(
            fs::read_to_string(export_dir.join("winner_big.sii")).unwrap(),
            text_a
        );
        assert_eq!(
            fs::read_to_string(export_dir.join("overridden_big.sii")).unwrap(),
            text_b
        );
    }

    #[test]
    fn atomic_profile_clone_validates_nested_saves_and_hides_interrupted_staging() {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("ets2_docs");
        let prof_dir = docs.join("profiles").join("4d61696e"); // "Main"
        let save_slot = prof_dir.join("save").join("1");
        fs::create_dir_all(&save_slot).unwrap();
        fs::write(
            prof_dir.join("profile.sii"),
            "SiiNunit\n{\nuser_profile : _nameless.1 {\n profile_name: \"Main\"\n active_mods: 1\n active_mods[0]: \"m1|Mod 1\"\n}\n}\n",
        )
        .unwrap();
        fs::write(
            save_slot.join("info.sii"),
            "SiiNunit\n{\nsave_container : _nameless.1 {\n name: \"Autosave\"\n}\n}\n",
        )
        .unwrap();
        fs::write(
            save_slot.join("game.sii"),
            b"SiiNunit\n{\neconomy : _nameless.1 {\n}\n}\n",
        )
        .unwrap();

        let store = PackStore::new(Some(tmp.path().join("data")));
        let settings = AppSettings {
            active_game: GameId::Ets2,
            ets2_paths: GamePathOverrides {
                docs_dir: Some(docs.to_string_lossy().into_owned()),
                local_mod_dir: Some(docs.join("mod").to_string_lossy().into_owned()),
                steam_workshop_dir: Some(docs.to_string_lossy().into_owned()),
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
            verified_identities: HashMap::new(),
            scan_warnings: Vec::new(),
        };

        // 1. Simulate interruption right before atomic publish: destination must NOT exist & staging cleaned
        let target_hex = hex_encode_lower(b"Interrupted Clone");
        let target_dir = docs.join("profiles").join(&target_hex);
        let res = engine.clone_profile_with_hook(
            "ets2:local:4d61696e",
            "Interrupted Clone",
            |stage_dir| {
                // During staging, stage_dir MUST live outside `profiles/` so it's never enumerated
                assert!(!stage_dir.starts_with(docs.join("profiles")));
                assert!(stage_dir.join("save").join("1").join("game.sii").is_file());
                assert!(!target_dir.exists());
                Err("simulated crash before publish".into())
            },
        );
        assert!(res.is_err());
        assert!(!target_dir.exists());
        let local_after_abort: Vec<_> = engine
            .profiles()
            .into_iter()
            .filter(|p| p.storage_type == "local")
            .collect();
        assert_eq!(local_after_abort.len(), 1);
        assert_eq!(local_after_abort[0].profile_name, "Main");

        // 2. Even an uncleaned crashed staging dir (e.g. SIGKILL/power loss) must NOT appear in profiles()
        let orphan_stage = docs.join(".haulpack_clone_staging").join("clone_orphan");
        fs::create_dir_all(&orphan_stage).unwrap();
        fs::write(
            orphan_stage.join("profile.sii"),
            "SiiNunit\n{\nuser_profile : _nameless.1 {\n profile_name: \"Orphan\"\n active_mods: 0\n}\n}\n",
        )
        .unwrap();
        let local_with_orphan: Vec<_> = engine
            .profiles()
            .into_iter()
            .filter(|p| p.storage_type == "local")
            .collect();
        assert_eq!(local_with_orphan.len(), 1);

        // 3. Normal atomic clone publishes complete profile + nested saves byte-for-byte
        let cloned = engine
            .clone_profile("ets2:local:4d61696e", "Atomic Clone")
            .unwrap();
        assert_eq!(cloned.profile_name, "Atomic Clone");
        assert_eq!(cloned.active_mods.len(), 1);
        let cloned_dir = Path::new(&cloned.profile_sii_path).parent().unwrap();
        assert_eq!(
            fs::read(cloned_dir.join("save").join("1").join("game.sii")).unwrap(),
            b"SiiNunit\n{\neconomy : _nameless.1 {\n}\n}\n"
        );
    }

    #[test]
    fn uncertain_identity_and_malformed_sha256_are_never_cached_or_trusted() {
        let (_tmp, mut a, mut b, p) = qa130_pair();
        a.compute_full_fingerprints_for_pack(&p);
        let exp = a.export_share(&p).unwrap();

        let b_mod = b.mods_by_id["shared_truck"].clone();
        // Inject an uncertain identity directly into apply_computed_hashes -> must NOT enter verified_identities or disk cache!
        let probe = probe_mod_disk_state(Path::new(&b_mod.file_path), false);
        let DiskProbe::Present(mut uncertain_id) = probe else {
            panic!("expected present file");
        };
        uncertain_id.identity_certain = false;
        let fake_hash =
            "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string();
        let mut fake_res = HashMap::new();
        fake_res.insert(
            "shared_truck".into(),
            HashJobOutcome::Computed {
                file_path: b_mod.file_path.clone(),
                identity: uncertain_id,
                hash: fake_hash.clone(),
            },
        );
        let _ = b.apply_computed_hashes(fake_res);
        assert!(b.verified_identities.is_empty());
        assert!(load_sha256_cache(&b.store.data_dir).is_empty());
        // Subsequent plain parse_share must NOT report Ready from uncached/uncertain state
        assert_ne!(
            b.parse_share(&exp.share_code).unwrap().convoy_readiness,
            Ready
        );

        // Malformed sha256 digest (not 64 hex chars) must never validate
        assert!(!is_valid_sha256_fingerprint("sha256:short"));
        assert!(!is_valid_sha256_fingerprint(
            "sha256:zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"
        ));
        assert!(is_valid_sha256_fingerprint(&fake_hash));
    }

    #[test]
    fn directory_mod_same_size_subsecond_edit_invalidates_cached_sha256() {
        let tmp = tempfile::tempdir().unwrap();
        let make_dir_env = |name: &str| {
            let docs = tmp.path().join(format!("{name}_docs"));
            let mod_dir = docs.join("mod");
            let unpacked = mod_dir.join("dir_truck");
            fs::create_dir_all(&unpacked).unwrap();
            fs::write(
                docs.join("game.log.txt"),
                "00:00:01.000 : Euro Truck Simulator 2 init ver.1.58.1.4s\n",
            )
            .unwrap();
            fs::write(
                unpacked.join("manifest.sii"),
                "SiiNunit\n{\nmod_package : .p {\n display_name: \"Dir Truck\"\n package_version: \"1.0\"\n}\n}\n",
            )
            .unwrap();
            fs::write(unpacked.join("data.sii"), b"AAAA").unwrap();

            let store = PackStore::new(Some(tmp.path().join(format!("{name}_data"))));
            let settings = AppSettings {
                active_game: GameId::Ets2,
                ets2_paths: GamePathOverrides {
                    docs_dir: Some(docs.to_string_lossy().into_owned()),
                    local_mod_dir: Some(mod_dir.to_string_lossy().into_owned()),
                    steam_workshop_dir: Some(docs.to_string_lossy().into_owned()),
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
                verified_identities: HashMap::new(),
                scan_warnings,
            }
        };

        let mut a = make_dir_env("dir_a");
        let mut b = make_dir_env("dir_b");
        let pack = Modpack {
            id: "dp1".into(),
            game: GameId::Ets2,
            name: "Dir Convoy".into(),
            description: String::new(),
            game_version: Some("1.58.1.4s".into()),
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![ModpackItem {
                package_id: "dir_truck".into(),
                display_name: "Dir Truck".into(),
                enabled: true,
                source: Some(crate::types::ModSource::Local),
                workshop_id: None,
                version: Some("1.0".into()),
                note: None,
            }],
        };
        a.compute_full_fingerprints_for_pack(&pack);
        let exp = a.export_share(&pack).unwrap();

        let data_file = PathBuf::from(&b.mods_by_id["dir_truck"].file_path).join("data.sii");
        File::options()
            .write(true)
            .open(&data_file)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_millis(1790000000100))
            .unwrap();
        b.refresh();
        assert_eq!(
            b.parse_share_verified(&exp.share_code)
                .unwrap()
                .convoy_readiness,
            Ready
        );

        // Same-size edit preserving the EXACT same mtime (still changes NTFS ChangeTime!)
        fs::write(&data_file, b"BBBB").unwrap();
        File::options()
            .write(true)
            .open(&data_file)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_millis(1790000000100))
            .unwrap();
        b.refresh();
        assert_eq!(
            b.parse_share_verified(&exp.share_code)
                .unwrap()
                .convoy_readiness,
            NotReady
        );
    }

    #[test]
    fn restore_backup_rejects_truncated_siinunit_backup_and_preserves_profile() {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("ets2_docs");
        let prof_dir = docs.join("profiles").join("4d61696e");
        fs::create_dir_all(&prof_dir).unwrap();
        let sii_path = prof_dir.join("profile.sii");
        let original = "SiiNunit\n{\nuser_profile : _nameless.1 {\n profile_name: \"Main\"\n active_mods: 0\n}\n}\n";
        fs::write(&sii_path, original).unwrap();

        let store = PackStore::new(Some(tmp.path().join("data")));
        let settings = AppSettings {
            active_game: GameId::Ets2,
            ets2_paths: GamePathOverrides {
                docs_dir: Some(docs.to_string_lossy().into_owned()),
                local_mod_dir: Some(docs.join("mod").to_string_lossy().into_owned()),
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
            verified_identities: HashMap::new(),
            scan_warnings: Vec::new(),
        };

        let bak = engine
            .store
            .create_backup(GameId::Ets2, "ets2:local:4d61696e", "Main", &sii_path)
            .unwrap();

        // Corrupt backup file down to bare 8-byte "SiiNunit"
        fs::write(&bak.file_path, b"SiiNunit").unwrap();
        let err = engine.restore_backup(&bak.id, true).unwrap_err();
        assert!(
            err.contains("size mismatch") || err.contains("user_profile"),
            "Truncated backup must be rejected, got: {err}"
        );
        assert_eq!(fs::read_to_string(&sii_path).unwrap(), original);
    }

    #[test]
    fn smoke_test_engine_skips_orphan_clone_staging_cleanup() {
        #[cfg(windows)]
        fn backdate_dir_mtime(dir: &Path, secs_ago: u64) {
            use std::os::windows::ffi::OsStrExt;
            #[repr(C)]
            struct FileTime {
                low: u32,
                high: u32,
            }
            extern "system" {
                fn CreateFileW(
                    lp_file_name: *const u16,
                    dw_desired_access: u32,
                    dw_share_mode: u32,
                    lp_security_attributes: *const std::ffi::c_void,
                    dw_creation_disposition: u32,
                    dw_flags_and_attributes: u32,
                    h_template_file: *mut std::ffi::c_void,
                ) -> *mut std::ffi::c_void;
                fn SetFileTime(
                    h_file: *mut std::ffi::c_void,
                    lp_creation_time: *const FileTime,
                    lp_last_access_time: *const FileTime,
                    lp_last_write_time: *const FileTime,
                ) -> i32;
                fn CloseHandle(h_object: *mut std::ffi::c_void) -> i32;
            }
            const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
            const FILE_SHARE_ALL: u32 = 0x0000_0007;
            const OPEN_EXISTING: u32 = 3;
            const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
            const INVALID_HANDLE: *mut std::ffi::c_void = -1isize as *mut std::ffi::c_void;

            let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
            let target_unix = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
                .saturating_sub(secs_ago);
            // Windows FILETIME epoch is 1601-01-01 (11_644_473_600 s before Unix epoch) in 100ns ticks
            let ticks: u64 = (target_unix + 11_644_473_600) * 10_000_000;
            let ft = FileTime {
                low: ticks as u32,
                high: (ticks >> 32) as u32,
            };
            unsafe {
                let h = CreateFileW(
                    wide.as_ptr(),
                    FILE_WRITE_ATTRIBUTES,
                    FILE_SHARE_ALL,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_BACKUP_SEMANTICS,
                    std::ptr::null_mut(),
                );
                assert_ne!(h, INVALID_HANDLE, "CreateFileW on dir failed");
                let ok = SetFileTime(h, std::ptr::null(), std::ptr::null(), &ft);
                CloseHandle(h);
                assert_ne!(ok, 0, "SetFileTime on dir failed");
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let setup_docs = |label: &str| -> (PathBuf, PathBuf, PackStore) {
            let docs = tmp.path().join(format!("{label}_docs"));
            let stale_clone = docs.join(".haulpack_clone_staging").join("clone_in_flight");
            fs::create_dir_all(&stale_clone).unwrap();
            fs::write(stale_clone.join("save.sii"), b"active").unwrap();
            #[cfg(windows)]
            {
                backdate_dir_mtime(&stale_clone, 600);
                let age = std::time::SystemTime::now()
                    .duration_since(fs::metadata(&stale_clone).unwrap().modified().unwrap())
                    .unwrap();
                assert!(
                    age >= std::time::Duration::from_secs(500),
                    "Staging dir mtime must actually be backdated past 60s (got {age:?})"
                );
            }
            let store = PackStore::new(Some(tmp.path().join(format!("{label}_data"))));
            let settings = AppSettings {
                active_game: GameId::Ets2,
                ets2_paths: GamePathOverrides {
                    docs_dir: Some(docs.to_string_lossy().into_owned()),
                    local_mod_dir: Some(docs.join("mod").to_string_lossy().into_owned()),
                    steam_workshop_dir: Some(docs.join("ws").to_string_lossy().into_owned()),
                },
                ..Default::default()
            };
            store.save_settings(settings).unwrap();
            (docs, stale_clone, store)
        };

        // 1. Negative test: smoke-test / screenshot init (run_orphan_cleanup = false) preserves aged staging dir
        let (_docs_smoke, stale_smoke, store_smoke) = setup_docs("smoke");
        let _smoke_eng = Engine::init_with_store(store_smoke, false);
        assert!(
            stale_smoke.is_dir(),
            "Cleanup-disabled init must never delete clone staging directories"
        );

        // 2. Positive control: normal GUI init (run_orphan_cleanup = true) removes the equivalently aged orphan dir
        #[cfg(windows)]
        {
            let (_docs_gui, stale_gui, store_gui) = setup_docs("gui");
            let _gui_eng = Engine::init_with_store(store_gui, true);
            assert!(
                !stale_gui.exists(),
                "Positive control: cleanup-enabled init must remove aged orphan clone_* dir"
            );
        }
    }

    #[test]
    fn scales_to_500_mods_conflict_sort_and_share_under_budget() {
        use crate::ets2::conflicts::{analyze_modpack, auto_sort_mods};
        use crate::ets2::share_codec::{export_share_code, parse_shared_load_order};
        use crate::types::{ArchiveType, ConvoyReadiness, ModSource};

        let mut mods_by_id = HashMap::new();
        let mut all_mods = Vec::with_capacity(500);
        let mut internal_paths = HashMap::new();
        let mut items = Vec::with_capacity(500);

        for i in 0..500 {
            let pkg_id = format!("scale_mod_{i:04}");
            let cat = match i % 5 {
                0 => "Map",
                1 => "Truck",
                2 => "Sound",
                3 => "Graphics",
                _ => "UI",
            };
            let info = ModInfo {
                package_id: pkg_id.clone(),
                display_name: format!("Scale Mod {i:04}"),
                author: "Benchmark".into(),
                version: "1.0".into(),
                categories: vec![cat.into()],
                source: ModSource::Local,
                archive_type: ArchiveType::Zip,
                file_path: format!("C:/mods/{pkg_id}.scs"),
                size_bytes: 1024 * (i as u64 + 1),
                compatible_versions: vec!["1.62.*".into()],
                dlc_dependencies: Vec::new(),
                description: String::new(),
                has_icon: false,
                workshop_id: None,
                workshop_url: None,
                workshop_updated_at: None,
                modified_at: "2026-12-25T00:00:00Z".into(),
                local_mtime_secs: 1_790_000_000,
                content_fingerprint: Some(format!("sha256:{i:064x}")),
                mp_optional: Some(i % 10 == 0),
            };
            all_mods.push(info.clone());
            mods_by_id.insert(pkg_id.clone(), info);
            // Create deliberate file overlaps across pairs and map/patch layers
            internal_paths.insert(
                pkg_id.clone(),
                vec![
                    format!("def/vehicle/shared_{:02}.sii", i % 50),
                    format!("def/mod_unique_{i:04}.sii"),
                ],
            );
            items.push(ModpackItem {
                package_id: pkg_id,
                display_name: format!("Scale Mod {i:04}"),
                enabled: true,
                source: Some(ModSource::Local),
                workshop_id: None,
                version: Some("1.0".into()),
                note: None,
            });
        }

        let pack = Modpack {
            id: "scale_500".into(),
            game: GameId::Ets2,
            name: "500-Mod Stress Pack".into(),
            description: String::new(),
            game_version: Some("1.62.4.2".into()),
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items,
        };

        let start = std::time::Instant::now();
        let report = analyze_modpack(&pack, &mods_by_id, &internal_paths, Some("1.62.4.2"));
        assert!(report.total_file_conflicts > 0);
        let sorted = auto_sort_mods(&pack.items, &mods_by_id, &internal_paths);
        assert_eq!(sorted.len(), 500);
        let code = export_share_code(&pack, &mods_by_id).unwrap();
        let parsed =
            parse_shared_load_order(&code, &all_mods, GameId::Ets2, Some("1.62.4.2")).unwrap();
        let elapsed = start.elapsed();

        assert_eq!(parsed.items.len(), 500);
        assert_eq!(parsed.convoy_readiness, ConvoyReadiness::Ready);
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "500-mod analyze + autosort + share roundtrip took too long: {elapsed:?}"
        );
    }
}
