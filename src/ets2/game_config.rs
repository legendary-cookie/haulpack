use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use uuid::Uuid;

use crate::ets2::discovery::is_ets2_running;
use crate::types::GameId;

#[derive(Debug, Clone, Default)]
pub struct GameConfigValues {
    pub exists: bool,
    pub g_save_format: Option<String>,
    pub r_buffer_page_size: Option<u32>,
    pub g_developer: Option<String>,
    pub g_console: Option<String>,
}

impl GameConfigValues {
    pub fn has_save_format_warning(&self) -> bool {
        self.g_save_format.as_deref() == Some("1")
    }

    pub fn has_buffer_warning(&self) -> bool {
        match self.r_buffer_page_size {
            Some(v) => v < 30,
            None => false,
        }
    }

    pub fn needs_recommended(&self) -> bool {
        self.exists
            && (self.g_save_format.as_deref() != Some("2")
                || self.r_buffer_page_size.unwrap_or(0) < 30
                || self.g_developer.as_deref() != Some("1")
                || self.g_console.as_deref() != Some("1"))
    }
}

fn parse_uset_value(line: &str, key: &str) -> Option<String> {
    let trimmed = line.trim();
    let rest = trimmed.strip_prefix("uset")?;
    let rest = rest.trim_start();
    let after_key = rest.strip_prefix(key)?;
    if !after_key
        .chars()
        .next()
        .map(char::is_whitespace)
        .unwrap_or(false)
    {
        return None;
    }
    let val = after_key.trim().trim_matches('"');
    Some(val.to_string())
}

pub fn read_game_config(docs_dir: Option<&Path>) -> GameConfigValues {
    let Some(docs) = docs_dir else {
        return GameConfigValues::default();
    };
    let cfg_path = docs.join("config.cfg");
    let Ok(txt) = fs::read_to_string(&cfg_path) else {
        return GameConfigValues::default();
    };
    let mut vals = GameConfigValues {
        exists: true,
        ..Default::default()
    };
    for line in txt.lines() {
        if let Some(v) = parse_uset_value(line, "g_save_format") {
            vals.g_save_format = Some(v);
        } else if let Some(v) = parse_uset_value(line, "r_buffer_page_size") {
            vals.r_buffer_page_size = v.parse::<u32>().ok();
        } else if let Some(v) = parse_uset_value(line, "g_developer") {
            vals.g_developer = Some(v);
        } else if let Some(v) = parse_uset_value(line, "g_console") {
            vals.g_console = Some(v);
        }
    }
    vals
}

pub fn apply_recommended_game_config_for_game(
    docs_dir: &Path,
    active_game: GameId,
) -> Result<GameConfigValues, String> {
    if is_ets2_running(active_game) {
        return Err(format!(
            "Cannot modify config.cfg while {} is running. Please close the game first.",
            active_game.short_name()
        ));
    }
    apply_recommended_game_config(docs_dir)
}

pub fn apply_recommended_game_config(docs_dir: &Path) -> Result<GameConfigValues, String> {
    let cfg_path = docs_dir.join("config.cfg");
    if !cfg_path.is_file() {
        return Err("config.cfg not found in the game documents folder.".into());
    }
    let meta_before = fs::metadata(&cfg_path).map_err(|e| e.to_string())?;
    let mtime_before = meta_before.modified().ok();
    let len_before = meta_before.len();
    let raw = fs::read_to_string(&cfg_path).map_err(|e| e.to_string())?;
    let eol = if raw.contains("\r\n") { "\r\n" } else { "\n" };

    // Backup atomically with a short UUID suffix so two edits in the same second never collide
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
    let short_id = Uuid::new_v4().simple().to_string();
    let bak_path = docs_dir.join(format!("config.cfg.{stamp}_{}.bak", &short_id[..8]));
    let bak_tmp = docs_dir.join(format!("config.cfg.{}.tmp", Uuid::new_v4()));
    {
        let mut f = File::create(&bak_tmp).map_err(|e| e.to_string())?;
        f.write_all(raw.as_bytes()).map_err(|e| {
            let _ = fs::remove_file(&bak_tmp);
            e.to_string()
        })?;
        f.sync_all().map_err(|e| {
            let _ = fs::remove_file(&bak_tmp);
            e.to_string()
        })?;
    }
    fs::rename(&bak_tmp, &bak_path).map_err(|e| {
        let _ = fs::remove_file(&bak_tmp);
        e.to_string()
    })?;

    let desired: [(&str, &str); 4] = [
        ("g_save_format", "2"),
        ("r_buffer_page_size", "50"),
        ("g_developer", "1"),
        ("g_console", "1"),
    ];
    let mut found = [false; 4];
    let mut out_lines: Vec<String> = Vec::new();
    for line in raw.split('\n').map(|l| l.trim_end_matches('\r')) {
        let mut replaced = false;
        for (idx, (key, val)) in desired.iter().enumerate() {
            if parse_uset_value(line, key).is_some() {
                if *key == "r_buffer_page_size" {
                    if let Some(cur) =
                        parse_uset_value(line, key).and_then(|s| s.parse::<u32>().ok())
                    {
                        if cur >= 50 {
                            out_lines.push(line.to_string());
                            found[idx] = true;
                            replaced = true;
                            break;
                        }
                    }
                }
                out_lines.push(format!("uset {key} \"{val}\""));
                found[idx] = true;
                replaced = true;
                break;
            }
        }
        if !replaced {
            out_lines.push(line.to_string());
        }
    }
    for (idx, (key, val)) in desired.iter().enumerate() {
        if !found[idx] {
            out_lines.push(format!("uset {key} \"{val}\""));
        }
    }

    let next = out_lines.join(eol);
    let tmp = docs_dir.join(format!("config.cfg.{}.tmp", Uuid::new_v4()));
    {
        let mut f = File::create(&tmp).map_err(|e| e.to_string())?;
        f.write_all(next.as_bytes()).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            e.to_string()
        })?;
        f.sync_all().map_err(|e| {
            let _ = fs::remove_file(&tmp);
            e.to_string()
        })?;
    }
    let meta_after = fs::metadata(&cfg_path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })?;
    if meta_after.modified().ok() != mtime_before || meta_after.len() != len_before {
        let _ = fs::remove_file(&tmp);
        return Err(
            "config.cfg changed while preparing the update. Please retry after closing the game."
                .into(),
        );
    }
    fs::rename(&tmp, &cfg_path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })?;
    Ok(read_game_config(Some(docs_dir)))
}

pub fn validate_launch_args(input: &str) -> Result<Vec<String>, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    const FORBIDDEN: &[char] = &[
        ';', '&', '|', '`', '$', '<', '>', '(', ')', '{', '}', '\n', '\r', '"', '\'',
    ];
    if let Some(bad) = trimmed.chars().find(|c| FORBIDDEN.contains(c)) {
        return Err(format!(
            "Launch arguments contain disallowed character '{bad}'."
        ));
    }
    let tokens: Vec<String> = trimmed.split_whitespace().map(|s| s.to_string()).collect();
    for tok in &tokens {
        if !tok
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '=' | '.' | ',' | ':'))
        {
            return Err(format!("Unsupported launch argument token: '{tok}'."));
        }
    }
    Ok(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_updates_config_cfg_atomically_with_backup() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = tmp.path().join("config.cfg");
        fs::write(
            &cfg,
            "uset g_save_format \"1\"\r\nuset r_buffer_page_size \"10\"\r\nuset g_developer \"0\"\r\n",
        )
        .unwrap();

        let before = read_game_config(Some(tmp.path()));
        assert!(before.exists);
        assert!(before.has_save_format_warning());
        assert!(before.has_buffer_warning());
        assert!(before.needs_recommended());

        let after = apply_recommended_game_config(tmp.path()).unwrap();
        assert_eq!(after.g_save_format.as_deref(), Some("2"));
        assert_eq!(after.r_buffer_page_size, Some(50));
        assert_eq!(after.g_developer.as_deref(), Some("1"));
        assert_eq!(after.g_console.as_deref(), Some("1"));
        assert!(!after.needs_recommended());

        let has_bak = fs::read_dir(tmp.path())
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().ends_with(".bak"));
        assert!(has_bak);
    }

    #[test]
    fn preserves_higher_buffer_page_size() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(
            tmp.path().join("config.cfg"),
            "uset r_buffer_page_size \"100\"\n",
        )
        .unwrap();
        let after = apply_recommended_game_config(tmp.path()).unwrap();
        assert_eq!(after.r_buffer_page_size, Some(100));
    }

    #[test]
    fn rapid_config_backups_do_not_collide() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("config.cfg"), "uset g_save_format \"1\"\n").unwrap();
        apply_recommended_game_config(tmp.path()).unwrap();
        apply_recommended_game_config(tmp.path()).unwrap();
        let bak_count = fs::read_dir(tmp.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".bak"))
            .count();
        assert_eq!(bak_count, 2);
    }

    #[test]
    fn validates_launch_args_safely() {
        assert_eq!(
            validate_launch_args("-nointro -mm_pool_size 8192").unwrap(),
            vec!["-nointro", "-mm_pool_size", "8192"]
        );
        assert!(validate_launch_args("-nointro; calc.exe").is_err());
        assert!(validate_launch_args("-nointro && whoami").is_err());
        assert!(validate_launch_args("$(evil)").is_err());
        assert!(validate_launch_args("").unwrap().is_empty());
    }
}
