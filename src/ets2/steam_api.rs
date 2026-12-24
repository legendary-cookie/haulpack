use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::types::GameId;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkshopMeta {
    pub title: String,
    pub time_updated: u64,
    pub file_size: u64,
    pub fetched_at: u64,
    #[serde(default)]
    pub consumer_app_id: u64,
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn load_cache(data_dir: &Path) -> HashMap<String, WorkshopMeta> {
    let path = data_dir.join("workshop_meta_cache.json");
    let Ok(txt) = fs::read_to_string(path) else {
        return HashMap::new();
    };
    serde_json::from_str(&txt).unwrap_or_default()
}

pub fn save_cache(data_dir: &Path, cache: &HashMap<String, WorkshopMeta>) -> Result<(), String> {
    let path = data_dir.join("workshop_meta_cache.json");
    let json = serde_json::to_string_pretty(cache).map_err(|e| e.to_string())?;
    let tmp = path.with_extension(format!("{}.tmp", Uuid::new_v4()));
    fs::write(&tmp, json).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn parse_published_file_details_json(
    body: &str,
    now_secs: u64,
) -> HashMap<String, WorkshopMeta> {
    let mut out = HashMap::new();
    let Ok(val) = serde_json::from_str::<serde_json::Value>(body) else {
        return out;
    };
    let Some(details) = val
        .get("response")
        .and_then(|r| r.get("publishedfiledetails"))
        .and_then(|d| d.as_array())
    else {
        return out;
    };

    for item in details {
        let result = item.get("result").and_then(|v| v.as_u64()).unwrap_or(0);
        if result != 1 {
            continue;
        }
        let Some(id) = item
            .get("publishedfileid")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(title) = item
            .get("title")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let time_updated = item
            .get("time_updated")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let file_size = item
            .get("file_size")
            .and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
            })
            .unwrap_or(0);

        let consumer_app_id = item
            .get("consumer_app_id")
            .and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
            })
            .unwrap_or(0);

        out.insert(
            id.to_string(),
            WorkshopMeta {
                title: title.to_string(),
                time_updated,
                file_size,
                fetched_at: now_secs,
                consumer_app_id,
            },
        );
    }

    out
}

pub fn fetch_workshop_metadata(workshop_ids: &[String]) -> HashMap<String, WorkshopMeta> {
    let mut unique: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for id in workshop_ids {
        let trimmed = id.trim();
        if !trimmed.is_empty()
            && trimmed.bytes().all(|b| b.is_ascii_digit())
            && seen.insert(trimmed.to_string())
        {
            unique.push(trimmed.to_string());
        }
    }
    if unique.is_empty() {
        return HashMap::new();
    }

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(4))
        .timeout_read(Duration::from_secs(6))
        .build();

    let mut all = HashMap::new();
    let now = now_unix_secs();
    for chunk in unique.chunks(100) {
        let count_str = chunk.len().to_string();
        let mut form: Vec<(String, String)> = Vec::with_capacity(chunk.len() + 1);
        form.push(("itemcount".to_string(), count_str));
        for (idx, id) in chunk.iter().enumerate() {
            form.push((format!("publishedfileids[{idx}]"), id.clone()));
        }
        let form_refs: Vec<(&str, &str)> =
            form.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();

        if let Ok(resp) = agent
            .post("https://api.steampowered.com/ISteamRemoteStorage/GetPublishedFileDetails/v1/")
            .send_form(&form_refs)
        {
            if let Ok(body) = resp.into_string() {
                all.extend(parse_published_file_details_json(&body, now));
            }
        }
    }

    all
}

pub fn extract_workshop_id_from_url(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.lines().count() != 1 || !trimmed.contains("steamcommunity.com") {
        return None;
    }
    let idx = trimmed.find("?id=").or_else(|| trimmed.find("&id="))?;
    let rest = &trimmed[idx + 4..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.len() >= 5 {
        Some(digits)
    } else {
        None
    }
}

pub fn parse_collection_details_json(body: &str) -> Vec<String> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let Some(children) = val
        .get("response")
        .and_then(|r| r.get("collectiondetails"))
        .and_then(|c| c.as_array())
        .and_then(|arr| arr.first())
        .and_then(|first| first.get("children"))
        .and_then(|ch| ch.as_array())
    else {
        return Vec::new();
    };
    children
        .iter()
        .filter_map(|c| {
            c.get("publishedfileid")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                .map(str::to_string)
        })
        .collect()
}

pub fn fetch_workshop_collection(
    collection_id: &str,
    expected_game: GameId,
) -> Result<(String, Vec<(String, String)>), String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout_read(Duration::from_secs(8))
        .build();
    let resp = agent
        .post("https://api.steampowered.com/ISteamRemoteStorage/GetCollectionDetails/v1/")
        .send_form(&[
            ("collectioncount", "1"),
            ("publishedfileids[0]", collection_id),
        ])
        .map_err(|e| format!("Steam API request failed: {e}"))?;
    let body = resp
        .into_string()
        .map_err(|e| format!("Failed to read Steam response: {e}"))?;
    let child_ids = parse_collection_details_json(&body);
    if child_ids.is_empty() {
        return Err("Not a Steam Workshop Collection (or collection is private/empty).".into());
    }

    let mut all_ids = Vec::with_capacity(child_ids.len() + 1);
    all_ids.push(collection_id.to_string());
    all_ids.extend(child_ids.iter().cloned());
    let meta = fetch_workshop_metadata(&all_ids);

    if let Ok(expected_app) = expected_game.steam_app_id().parse::<u64>() {
        if let Some(col_meta) = meta.get(collection_id) {
            if col_meta.consumer_app_id != 0 && col_meta.consumer_app_id != expected_app {
                return Err(format!(
                    "This Workshop Collection belongs to Steam AppID {}, not {} ({}). Switch games before importing.",
                    col_meta.consumer_app_id,
                    expected_game.short_name(),
                    expected_app
                ));
            }
        }
    }

    let collection_title = meta
        .get(collection_id)
        .map(|m| m.title.clone())
        .unwrap_or_else(|| format!("Workshop Collection #{collection_id}"));
    let items = child_ids
        .into_iter()
        .map(|id| {
            let title = meta
                .get(&id)
                .map(|m| m.title.clone())
                .unwrap_or_else(|| format!("Workshop Mod #{id}"));
            (id, title)
        })
        .collect();
    Ok((collection_title, items))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_workshop_id_and_parses_collection_json() {
        assert_eq!(
            extract_workshop_id_from_url(
                "https://steamcommunity.com/sharedfiles/filedetails/?id=2950904973"
            ),
            Some("2950904973".into())
        );
        assert_eq!(
            extract_workshop_id_from_url(
                "https://steamcommunity.com/sharedfiles/filedetails/?searchtext=truck&id=2950904973"
            ),
            Some("2950904973".into())
        );
        assert_eq!(
            extract_workshop_id_from_url(
                "https://steamcommunity.com/workshop/browse/?searchid=2950904973"
            ),
            None
        );
        assert_eq!(extract_workshop_id_from_url("not a url"), None);

        let json = r#"{
            "response": {
                "result": 1,
                "collectiondetails": [{
                    "publishedfileid": "123456",
                    "result": 1,
                    "children": [
                        { "publishedfileid": "2950904973", "sortorder": 0 },
                        { "publishedfileid": "645553604", "sortorder": 1 }
                    ]
                }]
            }
        }"#;
        assert_eq!(
            parse_collection_details_json(json),
            vec!["2950904973".to_string(), "645553604".to_string()]
        );
    }

    #[test]
    fn parses_steam_published_file_details_and_skips_errors() {
        let json = r#"{
            "response": {
                "result": 1,
                "resultcount": 2,
                "publishedfiledetails": [
                    {
                        "publishedfileid": "2950904973",
                        "result": 1,
                        "title": "Waze Navigation",
                        "time_updated": 1700000000,
                        "file_size": "1025755"
                    },
                    {
                        "publishedfileid": "9999999999",
                        "result": 9
                    }
                ]
            }
        }"#;
        let parsed = parse_published_file_details_json(json, 1750000000);
        assert_eq!(parsed.len(), 1);
        let meta = parsed.get("2950904973").unwrap();
        assert_eq!(meta.title, "Waze Navigation");
        assert_eq!(meta.time_updated, 1700000000);
        assert_eq!(meta.file_size, 1025755);
        assert_eq!(meta.fetched_at, 1750000000);
    }
}
