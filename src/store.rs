use std::collections::HashSet;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::de::DeserializeOwned;
use serde::Serialize;
use uuid::Uuid;

use crate::types::{AppSettings, BackupEntry, GameId, Modpack, ModpackItem};

pub struct PackStore {
    #[allow(dead_code)]
    pub data_dir: PathBuf,
    packs_file: PathBuf,
    settings_file: PathBuf,
    backups_index_file: PathBuf,
    pub backups_dir: PathBuf,
    last_warning: Mutex<Option<String>>,
    corrupt_files: Mutex<HashSet<PathBuf>>,
}

fn normalize_backup_profile_key(profile_id: &str) -> String {
    if let Some(stripped) = profile_id.strip_prefix("ets2:local:") {
        format!("local:{stripped}")
    } else {
        profile_id.to_string()
    }
}

pub fn resolve_data_dir(
    custom_data_dir: Option<PathBuf>,
    env_data_dir: Option<PathBuf>,
    exe_dir: Option<&Path>,
    portable_flag: bool,
) -> PathBuf {
    if let Some(dir) = custom_data_dir.or(env_data_dir) {
        return dir;
    }
    if let Some(ed) = exe_dir {
        if portable_flag || ed.join("portable.txt").is_file() {
            return ed.join("haulpack_data");
        }
    }
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("HaulPack")
}

impl PackStore {
    pub fn new(custom_data_dir: Option<PathBuf>) -> Self {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        let portable_flag = std::env::args().any(|a| a == "--portable");
        let data_dir = resolve_data_dir(
            custom_data_dir,
            std::env::var_os("HAULPACK_DATA_DIR").map(PathBuf::from),
            exe_dir.as_deref(),
            portable_flag,
        );
        let packs_file = data_dir.join("modpacks.json");
        let settings_file = data_dir.join("settings.json");
        let backups_index_file = data_dir.join("backups.json");
        let backups_dir = data_dir.join("backups");

        let _ = fs::create_dir_all(&data_dir);
        let _ = fs::create_dir_all(&backups_dir);

        Self {
            data_dir,
            packs_file,
            settings_file,
            backups_index_file,
            backups_dir,
            last_warning: Mutex::new(None),
            corrupt_files: Mutex::new(HashSet::new()),
        }
    }

    pub fn take_warning(&self) -> Option<String> {
        self.last_warning.lock().ok().and_then(|mut g| g.take())
    }

    #[allow(dead_code)]
    pub fn is_any_file_corrupt(&self) -> bool {
        self.corrupt_files
            .lock()
            .map(|s| !s.is_empty())
            .unwrap_or(false)
    }

    pub fn corrupt_warning(&self) -> Option<String> {
        let mut files: Vec<String> = self
            .corrupt_files
            .lock()
            .ok()?
            .iter()
            .filter_map(|p| p.file_name().and_then(|s| s.to_str()).map(str::to_string))
            .collect();
        if files.is_empty() {
            return None;
        }
        files.sort_unstable();
        Some(format!(
            "Recovery mode: corrupt or unreadable store file(s) detected ({}). Writes are blocked to protect your data; inspect the .corrupt.bak copy in {}.",
            files.join(", "),
            self.data_dir.display()
        ))
    }

    fn preserve_corrupt_file(&self, path: &Path, reason: &str) -> String {
        let file_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("data.json");
        let already_preserved = self
            .corrupt_files
            .lock()
            .map(|s| s.contains(path))
            .unwrap_or(false);

        let copy_note = if already_preserved {
            "Original bytes already preserved in existing .corrupt.bak backup".to_string()
        } else if path.exists() {
            let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
            let bak = path.with_file_name(format!("{file_name}.{stamp}.corrupt.bak"));
            match fs::copy(path, &bak) {
                Ok(_) => format!("Original bytes preserved at {}", bak.display()),
                Err(ce) => format!("Failed to copy recovery backup ({ce})"),
            }
        } else {
            "File could not be accessed".into()
        };
        let msg = format!(
            "Corrupt or unreadable {file_name} ({reason}). {copy_note}. Writes to {file_name} are blocked until repaired or removed."
        );
        if let Ok(mut set) = self.corrupt_files.lock() {
            set.insert(path.to_path_buf());
        }
        if !already_preserved {
            if let Ok(mut w) = self.last_warning.lock() {
                *w = Some(msg.clone());
            }
        }
        msg
    }

    fn read_json_checked<T: DeserializeOwned + Default>(&self, path: &Path) -> Result<T, String> {
        let raw = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
            Err(e) => return Err(self.preserve_corrupt_file(path, &e.to_string())),
        };
        let txt = match String::from_utf8(raw) {
            Ok(s) => s,
            Err(e) => return Err(self.preserve_corrupt_file(path, &format!("invalid UTF-8: {e}"))),
        };
        match serde_json::from_str(&txt) {
            Ok(v) => {
                if let Ok(mut set) = self.corrupt_files.lock() {
                    set.remove(path);
                }
                Ok(v)
            }
            Err(e) => Err(self.preserve_corrupt_file(path, &e.to_string())),
        }
    }

    fn read_json<T: DeserializeOwned + Default>(&self, path: &Path) -> T {
        self.read_json_checked(path).unwrap_or_default()
    }

    fn write_json_atomic<T: Serialize>(&self, path: &Path, val: &T) -> Result<(), String> {
        if let Ok(set) = self.corrupt_files.lock() {
            if set.contains(path) {
                let file_name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("storage file");
                return Err(format!(
                    "Refusing to overwrite corrupted {file_name}. Repair or move it after inspecting the .corrupt.bak copy."
                ));
            }
        }
        let json = serde_json::to_string_pretty(val).map_err(|e| e.to_string())?;
        let tmp = path.with_extension(format!("{}.tmp", Uuid::new_v4()));
        {
            let mut f = fs::File::create(&tmp).map_err(|e| e.to_string())?;
            f.write_all(json.as_bytes()).map_err(|e| {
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
        })?;
        Ok(())
    }

    pub fn get_settings(&self) -> AppSettings {
        self.read_json(&self.settings_file)
    }

    pub fn save_settings(&self, settings: AppSettings) -> Result<AppSettings, String> {
        // Ensure existing settings file is not corrupt before overwriting
        let _: AppSettings = self.read_json_checked(&self.settings_file)?;
        self.write_json_atomic(&self.settings_file, &settings)?;
        Ok(settings)
    }

    pub fn list_packs(&self) -> Vec<Modpack> {
        let mut packs: Vec<Modpack> = self.read_json(&self.packs_file);
        for p in &mut packs {
            if let Some(ref pid) = p.target_profile_id {
                if pid.starts_with("ats:") {
                    p.game = GameId::Ats;
                }
            }
        }
        packs
    }

    pub fn list_packs_checked(&self) -> Result<Vec<Modpack>, String> {
        let mut packs: Vec<Modpack> = self.read_json_checked(&self.packs_file)?;
        for p in &mut packs {
            if let Some(ref pid) = p.target_profile_id {
                if pid.starts_with("ats:") {
                    p.game = GameId::Ats;
                }
            }
        }
        Ok(packs)
    }

    pub fn save_all_packs_atomic(&self, packs: &[Modpack]) -> Result<(), String> {
        let _: Vec<Modpack> = self.read_json_checked(&self.packs_file)?;
        self.write_json_atomic(&self.packs_file, &packs)
    }

    pub fn get_pack(&self, id: &str) -> Option<Modpack> {
        self.list_packs().into_iter().find(|p| p.id == id)
    }

    pub fn create_pack(
        &self,
        game: GameId,
        name: String,
        description: String,
        game_version: Option<String>,
        target_profile_id: Option<String>,
        items: Vec<ModpackItem>,
    ) -> Result<Modpack, String> {
        let mut packs: Vec<Modpack> = self.read_json_checked(&self.packs_file)?;
        let now = chrono::Utc::now().to_rfc3339();
        let pack = Modpack {
            id: Uuid::new_v4().to_string(),
            game,
            name,
            description,
            game_version,
            target_profile_id,
            created_at: now.clone(),
            updated_at: now,
            items,
        };
        packs.insert(0, pack.clone());
        self.write_json_atomic(&self.packs_file, &packs)?;
        Ok(pack)
    }

    pub fn save_pack(&self, mut pack: Modpack) -> Result<Modpack, String> {
        let mut packs: Vec<Modpack> = self.read_json_checked(&self.packs_file)?;
        let existing_idx = packs.iter().position(|p| p.id == pack.id);
        pack.updated_at = chrono::Utc::now().to_rfc3339();
        if let Some(idx) = existing_idx {
            pack.created_at = packs[idx].created_at.clone();
            packs[idx] = pack.clone();
        } else {
            packs.insert(0, pack.clone());
        }
        self.write_json_atomic(&self.packs_file, &packs)?;
        Ok(pack)
    }

    pub fn delete_pack(&self, id: &str) -> Result<bool, String> {
        let packs: Vec<Modpack> = self.read_json_checked(&self.packs_file)?;
        let len_before = packs.len();
        let next: Vec<Modpack> = packs.into_iter().filter(|p| p.id != id).collect();
        if next.len() == len_before {
            return Ok(false);
        }
        self.write_json_atomic(&self.packs_file, &next)?;
        Ok(true)
    }

    pub fn duplicate_pack(&self, id: &str) -> Result<Option<Modpack>, String> {
        let Some(src) = self.get_pack(id) else {
            return Ok(None);
        };
        let copy = self.create_pack(
            src.game,
            format!("{} (Copy)", src.name),
            src.description,
            src.game_version,
            src.target_profile_id,
            src.items,
        )?;
        Ok(Some(copy))
    }

    pub fn list_backups(&self) -> Vec<BackupEntry> {
        self.read_json(&self.backups_index_file)
    }

    pub fn create_backup(
        &self,
        game: GameId,
        profile_id: &str,
        profile_name: &str,
        raw_profile_sii_path: &Path,
    ) -> Result<BackupEntry, String> {
        let raw_bytes = fs::read(raw_profile_sii_path).map_err(|e| e.to_string())?;
        self.create_backup_from_bytes(
            game,
            profile_id,
            profile_name,
            raw_profile_sii_path,
            &raw_bytes,
        )
    }

    pub fn create_backup_from_bytes(
        &self,
        game: GameId,
        profile_id: &str,
        profile_name: &str,
        raw_profile_sii_path: &Path,
        raw_bytes: &[u8],
    ) -> Result<BackupEntry, String> {
        let mut list: Vec<BackupEntry> = self.read_json_checked(&self.backups_index_file)?;
        let safe_profile: String = profile_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let dir = self.backups_dir.join(safe_profile);
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

        let id = Uuid::new_v4().to_string();
        let stamp = chrono::Utc::now().format("%Y-%m-%dT%H-%M-%SZ").to_string();
        let dest = dir.join(format!("{stamp}_{}.profile.sii", &id[..8]));
        let tmp = dir.join(format!("{}.tmp", Uuid::new_v4()));
        {
            let mut f = fs::File::create(&tmp).map_err(|e| e.to_string())?;
            f.write_all(raw_bytes).map_err(|e| {
                let _ = fs::remove_file(&tmp);
                e.to_string()
            })?;
            f.sync_all().map_err(|e| {
                let _ = fs::remove_file(&tmp);
                e.to_string()
            })?;
        }
        fs::rename(&tmp, &dest).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            e.to_string()
        })?;

        let entry = BackupEntry {
            id,
            profile_id: profile_id.to_string(),
            profile_name: profile_name.to_string(),
            created_at: chrono::Utc::now().to_rfc3339(),
            file_path: dest.to_string_lossy().into_owned(),
            size_bytes: raw_bytes.len() as u64,
            game: Some(game),
            profile_sii_path: Some(raw_profile_sii_path.to_string_lossy().into_owned()),
        };

        list.insert(0, entry.clone());
        const MAX_BACKUPS_PER_PROFILE: usize = 25;
        let mut counts_by_profile: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        for b in &list {
            let key = normalize_backup_profile_key(&b.profile_id);
            *counts_by_profile.entry(key).or_insert(0) += 1;
        }
        let mut seen_by_profile: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        let mut kept = Vec::with_capacity(list.len());
        let mut dropped = Vec::new();
        for b in list {
            let key = normalize_backup_profile_key(&b.profile_id);
            let total_for_prof = counts_by_profile.get(&key).copied().unwrap_or(0);
            let idx_in_prof = {
                let c = seen_by_profile.entry(key).or_insert(0);
                let cur = *c;
                *c += 1;
                cur
            };
            let is_oldest = idx_in_prof + 1 == total_for_prof;
            if idx_in_prof < MAX_BACKUPS_PER_PROFILE || is_oldest {
                kept.push(b);
            } else {
                dropped.push(b);
            }
        }
        self.write_json_atomic(&self.backups_index_file, &kept)?;
        for old in dropped {
            let old_path = Path::new(&old.file_path);
            if is_safe_prunable_backup(&self.backups_dir, old_path) {
                let _ = fs::remove_file(old_path);
            }
        }
        Ok(entry)
    }

    pub fn get_backup(&self, id: &str) -> Option<BackupEntry> {
        self.list_backups().into_iter().find(|b| b.id == id)
    }
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        meta.file_type().is_symlink()
            || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn is_safe_prunable_backup(backups_dir: &Path, candidate: &Path) -> bool {
    use std::path::Component;
    if candidate
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return false;
    }
    let Some(file_name) = candidate.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    if !file_name.ends_with(".profile.sii") {
        return false;
    }
    let Ok(meta) = fs::symlink_metadata(candidate) else {
        return false;
    };
    if is_symlink_or_reparse(&meta) || !meta.file_type().is_file() {
        return false;
    }
    if let Some(parent) = candidate.parent() {
        let Ok(parent_meta) = fs::symlink_metadata(parent) else {
            return false;
        };
        if is_symlink_or_reparse(&parent_meta) || !parent_meta.file_type().is_dir() {
            return false;
        }
    }
    let Ok(canon_backups) = fs::canonicalize(backups_dir) else {
        return false;
    };
    let Ok(canon_candidate) = fs::canonicalize(candidate) else {
        return false;
    };
    if !canon_candidate.starts_with(&canon_backups) {
        return false;
    }
    // Backups live either directly inside backups_dir or one profile subdirectory deep
    // (backups_dir/<safe_profile>/<timestamp>_<id8>.profile.sii).
    match canon_candidate.parent() {
        Some(p) if p == canon_backups.as_path() => true,
        Some(p) if p.parent() == Some(canon_backups.as_path()) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ets2::sii_crypto::{decrypt_sii_bytes, encrypt_scsc_for_test};
    use crate::ets2::sii_parser::{parse_profile_sii, rewrite_profile_active_mods};
    use crate::types::ProfileActiveMod;

    #[test]
    fn e2e_apply_backup_and_restore_profile_sii() {
        let tmp = tempfile::tempdir().unwrap();
        let store = PackStore::new(Some(tmp.path().join("data")));
        let prof_path = tmp.path().join("profile.sii");
        let original_sii = "SiiNunit\n{\nuser_profile : _nameless.1 {\n profile_name: \"Test\"\n active_mods: 0\n}\n}\n";
        let encrypted = encrypt_scsc_for_test(original_sii);
        fs::write(&prof_path, &encrypted).unwrap();

        let backup = store
            .create_backup(GameId::Ets2, "ets2:local:54657374", "Test", &prof_path)
            .unwrap();

        let dec = decrypt_sii_bytes(&fs::read(&prof_path).unwrap()).unwrap();
        let rewritten = rewrite_profile_active_mods(
            &dec.text,
            &[ProfileActiveMod {
                package_id: "mod_a".into(),
                display_name: "Mod A".into(),
            }],
        )
        .unwrap();
        fs::write(&prof_path, rewritten).unwrap();

        let parsed = parse_profile_sii(&fs::read_to_string(&prof_path).unwrap());
        assert_eq!(parsed.active_mods.len(), 1);
        assert_eq!(parsed.active_mods[0].package_id, "mod_a");

        let raw_backup = fs::read(&backup.file_path).unwrap();
        fs::write(&prof_path, raw_backup).unwrap();
        assert_eq!(fs::read(&prof_path).unwrap(), encrypted);
    }

    #[test]
    fn corrupt_json_and_invalid_utf8_block_writes_and_preserve_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        fs::create_dir_all(&data_dir).unwrap();

        // Case 1: Invalid UTF-8 bytes in modpacks.json
        let bad_bytes = vec![0xFF, 0xFE, 0x00, 0xD8, b'{'];
        let mp_path = data_dir.join("modpacks.json");
        fs::write(&mp_path, &bad_bytes).unwrap();

        let store = PackStore::new(Some(data_dir.clone()));
        let create_res = store.create_pack(
            GameId::Ets2,
            "New".into(),
            String::new(),
            None,
            None,
            vec![],
        );
        assert!(create_res.is_err());
        assert_eq!(fs::read(&mp_path).unwrap(), bad_bytes);
        assert!(store.take_warning().is_some());
        let has_bak = fs::read_dir(&data_dir)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().contains(".corrupt.bak"));
        assert!(has_bak);

        // Case 2: Malformed JSON in backups.json blocks backup overwrite
        let bk_path = data_dir.join("backups.json");
        fs::write(&bk_path, b"{ broken json").unwrap();
        let dummy_sii = tmp.path().join("profile.sii");
        fs::write(&dummy_sii, b"SiiNunit {}").unwrap();
        assert!(store
            .create_backup(GameId::Ets2, "ets2:local:1", "P", &dummy_sii)
            .is_err());
        assert_eq!(fs::read(&bk_path).unwrap(), b"{ broken json");
        assert!(store.is_any_file_corrupt());
        assert!(store.corrupt_warning().is_some());

        // Repeated reads must NOT spam extra .corrupt.bak copies for the same file
        let bak_count_before = fs::read_dir(&data_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains("modpacks.json"))
            .filter(|e| e.file_name().to_string_lossy().contains(".corrupt.bak"))
            .count();
        let _ = store.list_packs();
        let _ = store.list_packs();
        let bak_count_after = fs::read_dir(&data_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains("modpacks.json"))
            .filter(|e| e.file_name().to_string_lossy().contains(".corrupt.bak"))
            .count();
        assert_eq!(bak_count_before, 1);
        assert_eq!(bak_count_after, 1);
    }

    #[test]
    fn truncating_backups_deletes_dropped_files_from_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let store = PackStore::new(Some(tmp.path().join("data")));
        let prof_path = tmp.path().join("profile.sii");
        fs::write(&prof_path, b"SiiNunit {}").unwrap();

        let mut profile_a_paths = Vec::new();
        for i in 0..30 {
            let entry = store
                .create_backup(GameId::Ets2, "ets2:local:A", &format!("A{i}"), &prof_path)
                .unwrap();
            profile_a_paths.push(PathBuf::from(entry.file_path));
        }

        let mut profile_b_paths = Vec::new();
        for i in 0..2 {
            let entry = store
                .create_backup(GameId::Ets2, "ets2:local:B", &format!("B{i}"), &prof_path)
                .unwrap();
            profile_b_paths.push(PathBuf::from(entry.file_path));
        }

        let all = store.list_backups();
        let count_a = all
            .iter()
            .filter(|b| b.profile_id == "ets2:local:A")
            .count();
        let count_b = all
            .iter()
            .filter(|b| b.profile_id == "ets2:local:B")
            .count();
        // Profile A keeps 25 newest + 1 earliest original = 26
        assert_eq!(count_a, 26);
        // Earliest original backup (#0) MUST always be preserved!
        assert!(profile_a_paths[0].exists());
        // Intermediate backups (#1..#4) must be pruned from disk
        for p in &profile_a_paths[1..5] {
            assert!(!p.exists());
        }
        // 25 newest backups (#5..#29) must remain on disk
        for p in &profile_a_paths[5..] {
            assert!(p.exists());
        }
        // Profile B is isolated and keeps both of its backups
        assert_eq!(count_b, 2);
        assert!(profile_b_paths[0].exists());
        assert!(profile_b_paths[1].exists());
    }

    #[test]
    fn portable_mode_and_legacy_backup_key_normalization() {
        let tmp = tempfile::tempdir().unwrap();
        let exe_dir = tmp.path().join("app");
        fs::create_dir_all(&exe_dir).unwrap();
        assert_eq!(
            resolve_data_dir(None, None, Some(&exe_dir), true),
            exe_dir.join("haulpack_data")
        );
        fs::write(exe_dir.join("portable.txt"), b"").unwrap();
        assert_eq!(
            resolve_data_dir(None, None, Some(&exe_dir), false),
            exe_dir.join("haulpack_data")
        );
        assert_eq!(
            normalize_backup_profile_key("ets2:local:54657374"),
            normalize_backup_profile_key("local:54657374")
        );
    }

    #[test]
    fn pruning_rejects_path_traversal_and_non_backup_extensions() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let store = PackStore::new(Some(data_dir.clone()));

        let outside_txt = data_dir.join("outside.txt");
        let outside_sii = data_dir.join("outside.profile.sii");
        fs::write(&outside_txt, b"keep-txt").unwrap();
        fs::write(&outside_sii, b"keep-sii").unwrap();

        let prof_path = tmp.path().join("profile.sii");
        fs::write(&prof_path, b"SiiNunit {}").unwrap();

        // Seed 26 normal backups for the same profile so older entries get pruned
        for i in 0..26 {
            store
                .create_backup(GameId::Ets2, "ets2:local:T", &format!("T{i}"), &prof_path)
                .unwrap();
        }

        // Tamper backups.json by inserting traversal entries in the prunable middle slot
        let mut list: Vec<BackupEntry> =
            serde_json::from_str(&fs::read_to_string(data_dir.join("backups.json")).unwrap())
                .unwrap();
        let traversal_txt = store.backups_dir.join("..").join("outside.txt");
        let traversal_sii = store.backups_dir.join("..").join("outside.profile.sii");
        for (idx, bad_path) in [traversal_txt, traversal_sii].into_iter().enumerate() {
            list.insert(
                25,
                BackupEntry {
                    id: format!("evil-{idx}"),
                    profile_id: "ets2:local:T".into(),
                    profile_name: "Evil".into(),
                    created_at: chrono::Utc::now().to_rfc3339(),
                    file_path: bad_path.to_string_lossy().into_owned(),
                    size_bytes: 8,
                    game: Some(GameId::Ets2),
                    profile_sii_path: Some(prof_path.to_string_lossy().into_owned()),
                },
            );
        }
        fs::write(
            data_dir.join("backups.json"),
            serde_json::to_string_pretty(&list).unwrap(),
        )
        .unwrap();

        // Trigger pruning
        store
            .create_backup(GameId::Ets2, "ets2:local:T", "Final", &prof_path)
            .unwrap();

        assert_eq!(fs::read(&outside_txt).unwrap(), b"keep-txt");
        assert_eq!(fs::read(&outside_sii).unwrap(), b"keep-sii");
        assert!(!is_safe_prunable_backup(
            &store.backups_dir,
            &store.backups_dir.join("not_a_backup.txt")
        ));
        assert!(!is_safe_prunable_backup(
            &store.backups_dir,
            &store.backups_dir.join("..").join("outside.profile.sii")
        ));
    }
}
