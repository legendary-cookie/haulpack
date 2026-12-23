use std::fs;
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
}

impl PackStore {
    pub fn new(custom_data_dir: Option<PathBuf>) -> Self {
        let data_dir = custom_data_dir
            .or_else(|| std::env::var_os("HAULPACK_DATA_DIR").map(PathBuf::from))
            .unwrap_or_else(|| {
                dirs::data_dir()
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join("HaulPack")
            });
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
        }
    }

    pub fn take_warning(&self) -> Option<String> {
        self.last_warning.lock().ok().and_then(|mut g| g.take())
    }

    fn read_json<T: DeserializeOwned + Default>(&self, path: &Path) -> T {
        let Ok(txt) = fs::read_to_string(path) else {
            return T::default();
        };
        match serde_json::from_str(&txt) {
            Ok(v) => v,
            Err(e) => {
                let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
                let file_name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("data.json");
                let bak = path.with_file_name(format!("{file_name}.{stamp}.corrupt.bak"));
                let _ = fs::copy(path, &bak);
                if let Ok(mut w) = self.last_warning.lock() {
                    *w = Some(format!(
                        "Corrupt {} ({e}); saved backup to {}",
                        file_name,
                        bak.display()
                    ));
                }
                T::default()
            }
        }
    }

    fn write_json_atomic<T: Serialize>(&self, path: &Path, val: &T) -> Result<(), String> {
        let json = serde_json::to_string_pretty(val).map_err(|e| e.to_string())?;
        let tmp = path.with_extension(format!("{}.tmp", Uuid::new_v4()));
        fs::write(&tmp, json).map_err(|e| e.to_string())?;
        fs::rename(&tmp, path).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn get_settings(&self) -> AppSettings {
        self.read_json(&self.settings_file)
    }

    pub fn save_settings(&self, settings: AppSettings) -> Result<AppSettings, String> {
        self.write_json_atomic(&self.settings_file, &settings)?;
        Ok(settings)
    }

    pub fn list_packs(&self) -> Vec<Modpack> {
        self.read_json(&self.packs_file)
    }

    pub fn get_pack(&self, id: &str) -> Option<Modpack> {
        self.list_packs().into_iter().find(|p| p.id == id)
    }

    pub fn create_pack(
        &self,
        name: String,
        description: String,
        game_version: Option<String>,
        target_profile_id: Option<String>,
        items: Vec<ModpackItem>,
    ) -> Result<Modpack, String> {
        let now = chrono::Utc::now().to_rfc3339();
        let pack = Modpack {
            id: Uuid::new_v4().to_string(),
            name,
            description,
            game_version,
            target_profile_id,
            created_at: now.clone(),
            updated_at: now,
            items,
        };
        let mut packs = self.list_packs();
        packs.insert(0, pack.clone());
        self.write_json_atomic(&self.packs_file, &packs)?;
        Ok(pack)
    }

    pub fn save_pack(&self, mut pack: Modpack) -> Result<Modpack, String> {
        let mut packs = self.list_packs();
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
        let packs = self.list_packs();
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
        let raw_bytes = fs::read(raw_profile_sii_path).map_err(|e| e.to_string())?;
        fs::write(&dest, &raw_bytes).map_err(|e| e.to_string())?;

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

        let mut list = self.list_backups();
        list.insert(0, entry.clone());
        list.truncate(100);
        self.write_json_atomic(&self.backups_index_file, &list)?;
        Ok(entry)
    }

    pub fn get_backup(&self, id: &str) -> Option<BackupEntry> {
        self.list_backups().into_iter().find(|b| b.id == id)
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

        // Restore backup
        let raw_backup = fs::read(&backup.file_path).unwrap();
        fs::write(&prof_path, raw_backup).unwrap();
        assert_eq!(fs::read(&prof_path).unwrap(), encrypted);
    }

    #[test]
    fn corrupt_json_creates_bak_and_warning() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        fs::create_dir_all(&data_dir).unwrap();
        fs::write(data_dir.join("modpacks.json"), "{ not valid json").unwrap();

        let store = PackStore::new(Some(data_dir.clone()));
        let packs = store.list_packs();
        assert!(packs.is_empty());
        assert!(store.take_warning().is_some());
        let has_bak = fs::read_dir(&data_dir)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().contains(".corrupt.bak"));
        assert!(has_bak);
    }
}
