use std::collections::HashMap;
use std::io::{Read, Write};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use serde::{Deserialize, Serialize};

use crate::ets2::mod_scanner::workshop_id_to_package_id;
use crate::ets2::sii_parser::parse_profile_sii;
use crate::types::{ModInfo, Modpack, ShareImportPreview, ShareParsedItem};

#[derive(Serialize, Deserialize)]
struct CompactShareItem {
    p: String,
    d: String,
    e: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    w: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    v: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    o: Option<bool>,
}

#[derive(Serialize, Deserialize)]
struct CompactSharePayload {
    v: u8,
    n: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    g: Option<String>,
    m: Vec<CompactShareItem>,
}

fn package_id_to_workshop_id(package_id: &str) -> Option<String> {
    let hex = package_id.strip_prefix("mod_workshop_package.")?;
    if hex.len() != 16 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(hex, 16).ok().map(|n| n.to_string())
}

pub fn export_share_code(
    pack: &Modpack,
    mods_by_id: &HashMap<String, ModInfo>,
) -> Result<String, String> {
    let payload = CompactSharePayload {
        v: 1,
        n: pack.name.clone(),
        g: pack.game_version.clone(),
        m: pack
            .items
            .iter()
            .map(|item| {
                let info = mods_by_id.get(&item.package_id);
                let version = info
                    .map(|m| m.version.clone())
                    .or_else(|| item.version.clone())
                    .filter(|s| !s.trim().is_empty());
                let mp_optional = info.and_then(|m| m.mp_optional);
                CompactShareItem {
                    p: item.package_id.clone(),
                    d: item.display_name.clone(),
                    e: if item.enabled { 1 } else { 0 },
                    w: item.workshop_id.clone(),
                    v: version,
                    o: mp_optional,
                }
            })
            .collect(),
    };
    let json = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&json).map_err(|e| e.to_string())?;
    let compressed = encoder.finish().map_err(|e| e.to_string())?;
    Ok(format!("HAULPACK1:{}", URL_SAFE_NO_PAD.encode(compressed)))
}

pub fn export_readable_text(
    pack: &Modpack,
    mods_by_id: &HashMap<String, ModInfo>,
    include_links: bool,
) -> String {
    let mut lines = vec![
        format!("=== {} ({} mods) ===", pack.name, pack.items.len()),
        format!(
            "Priority: #01 (TOP / Highest Priority) -> #{:02} (BOTTOM / Lowest Priority)",
            pack.items.len()
        ),
        String::new(),
    ];

    for (idx, item) in pack.items.iter().enumerate() {
        let rank = format!("{:02}", idx + 1);
        let state = if item.enabled { "[ON]" } else { "[OFF]" };
        let ws_id = item
            .workshop_id
            .clone()
            .or_else(|| {
                mods_by_id
                    .get(&item.package_id)
                    .and_then(|m| m.workshop_id.clone())
            })
            .or_else(|| package_id_to_workshop_id(&item.package_id));
        let link = match (include_links, ws_id) {
            (true, Some(id)) => {
                format!(" (https://steamcommunity.com/sharedfiles/filedetails/?id={id})")
            }
            _ => String::new(),
        };
        lines.push(format!("#{rank} {state} {}{link}", item.display_name));
    }

    lines.join("\n")
}

fn versions_match(expected: &str, actual: &str) -> bool {
    let norm = |s: &str| s.trim().trim_start_matches(['v', 'V']).to_lowercase();
    let e = norm(expected);
    let a = norm(actual);
    e.is_empty() || a.is_empty() || e == a
}

fn match_mod<'a>(
    all_mods: &'a [ModInfo],
    package_id: Option<&str>,
    workshop_id: Option<&str>,
    display_name: Option<&str>,
) -> Option<&'a ModInfo> {
    if let Some(pkg) = package_id {
        if let Some(m) = all_mods
            .iter()
            .find(|m| m.package_id.eq_ignore_ascii_case(pkg))
        {
            return Some(m);
        }
    }
    if let Some(ws) = workshop_id {
        if let Some(m) = all_mods
            .iter()
            .find(|m| m.workshop_id.as_deref() == Some(ws))
        {
            return Some(m);
        }
    }
    if let Some(name) = display_name {
        let norm = name.trim().to_lowercase();
        if !norm.is_empty() {
            if let Some(m) = all_mods
                .iter()
                .find(|m| m.display_name.trim().to_lowercase() == norm)
            {
                return Some(m);
            }
        }
    }
    None
}

pub fn parse_shared_load_order(
    raw_input: &str,
    all_mods: &[ModInfo],
) -> Result<ShareImportPreview, String> {
    let trimmed = raw_input.trim();
    if trimmed.is_empty() {
        return Ok(ShareImportPreview {
            detected_format: "text".into(),
            pack_name: None,
            game_version: None,
            items: Vec::new(),
        });
    }

    if let Some(encoded) = trimmed.strip_prefix("HAULPACK1:") {
        let bytes = URL_SAFE_NO_PAD
            .decode(encoded.trim())
            .map_err(|e| format!("Invalid HAULPACK1 share code: {e}"))?;
        let mut decoder = DeflateDecoder::new(&bytes[..]);
        let mut json_str = String::new();
        decoder
            .read_to_string(&mut json_str)
            .map_err(|e| format!("Corrupt HAULPACK1 share code: {e}"))?;
        let payload: CompactSharePayload =
            serde_json::from_str(&json_str).map_err(|e| format!("Invalid share payload: {e}"))?;

        let items = payload
            .m
            .into_iter()
            .map(|entry| {
                let ws_id = entry.w.or_else(|| package_id_to_workshop_id(&entry.p));
                let matched = match_mod(all_mods, Some(&entry.p), ws_id.as_deref(), Some(&entry.d));
                let version_mismatch = match (matched, entry.v.as_deref()) {
                    (Some(m), Some(exp)) => !versions_match(exp, &m.version),
                    _ => false,
                };
                ShareParsedItem {
                    raw: format!("{}|{}", entry.p, entry.d),
                    package_id: Some(matched.map(|m| m.package_id.clone()).unwrap_or(entry.p)),
                    display_name: matched.map(|m| m.display_name.clone()).unwrap_or(entry.d),
                    workshop_url: ws_id.as_ref().map(|id| {
                        format!("https://steamcommunity.com/sharedfiles/filedetails/?id={id}")
                    }),
                    workshop_id: ws_id,
                    enabled: entry.e == 1,
                    status: if matched.is_some() {
                        "matched".into()
                    } else {
                        "missing".into()
                    },
                    matched_mod: matched.cloned(),
                    expected_version: entry.v,
                    version_mismatch,
                    mp_optional: entry.o,
                }
            })
            .collect();

        return Ok(ShareImportPreview {
            detected_format: "haulpack1".into(),
            pack_name: Some(payload.n),
            game_version: payload.g,
            items,
        });
    }

    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
            let arr = if let Some(a) = val.as_array() {
                Some(a)
            } else {
                val.get("items").and_then(|v| v.as_array())
            };
            if let Some(raw_items) = arr {
                let items = raw_items
                    .iter()
                    .map(|entry| {
                        let pkg = entry
                            .get("packageId")
                            .or_else(|| entry.get("p"))
                            .and_then(|v| v.as_str())
                            .map(str::to_string);
                        let name = entry
                            .get("displayName")
                            .or_else(|| entry.get("name"))
                            .and_then(|v| v.as_str())
                            .map(str::to_string)
                            .or_else(|| pkg.clone())
                            .unwrap_or_else(|| "Unknown Mod".into());
                        let ws_id = entry
                            .get("workshopId")
                            .and_then(|v| v.as_str())
                            .map(str::to_string)
                            .or_else(|| pkg.as_deref().and_then(package_id_to_workshop_id));
                        let enabled = entry
                            .get("enabled")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(true);
                        let matched =
                            match_mod(all_mods, pkg.as_deref(), ws_id.as_deref(), Some(&name));
                        ShareParsedItem {
                            raw: entry.to_string(),
                            package_id: matched.map(|m| m.package_id.clone()).or(pkg),
                            display_name: matched.map(|m| m.display_name.clone()).unwrap_or(name),
                            workshop_url: ws_id.as_ref().map(|id| {
                                format!(
                                    "https://steamcommunity.com/sharedfiles/filedetails/?id={id}"
                                )
                            }),
                            workshop_id: ws_id,
                            enabled,
                            status: if matched.is_some() {
                                "matched".into()
                            } else {
                                "missing".into()
                            },
                            matched_mod: matched.cloned(),
                            expected_version: None,
                            version_mismatch: false,
                            mp_optional: None,
                        }
                    })
                    .collect();

                return Ok(ShareImportPreview {
                    detected_format: "json".into(),
                    pack_name: val.get("name").and_then(|v| v.as_str()).map(str::to_string),
                    game_version: val
                        .get("gameVersion")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                    items,
                });
            }
        }
    }

    if trimmed.contains("active_mods[") {
        let parsed = parse_profile_sii(trimmed);
        let items = parsed
            .active_mods
            .into_iter()
            .map(|entry| {
                let ws_id = package_id_to_workshop_id(&entry.package_id);
                let matched = match_mod(
                    all_mods,
                    Some(&entry.package_id),
                    ws_id.as_deref(),
                    Some(&entry.display_name),
                );
                ShareParsedItem {
                    raw: format!("{}|{}", entry.package_id, entry.display_name),
                    package_id: Some(
                        matched
                            .map(|m| m.package_id.clone())
                            .unwrap_or(entry.package_id),
                    ),
                    display_name: matched
                        .map(|m| m.display_name.clone())
                        .unwrap_or(entry.display_name),
                    workshop_url: ws_id.as_ref().map(|id| {
                        format!("https://steamcommunity.com/sharedfiles/filedetails/?id={id}")
                    }),
                    workshop_id: ws_id,
                    enabled: true,
                    status: if matched.is_some() {
                        "matched".into()
                    } else {
                        "missing".into()
                    },
                    matched_mod: matched.cloned(),
                    expected_version: None,
                    version_mismatch: false,
                    mp_optional: None,
                }
            })
            .collect();

        return Ok(ShareImportPreview {
            detected_format: "profile_sii".into(),
            pack_name: if parsed.profile_name.is_empty() {
                Some("Imported Profile".into())
            } else {
                Some(parsed.profile_name)
            },
            game_version: None,
            items,
        });
    }

    // Plain text / Discord / Reddit list
    let mut items = Vec::new();
    for raw_line in trimmed.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with("===") || line.starts_with("Priority:") {
            continue;
        }
        let enabled = !line.to_uppercase().contains("[OFF]");

        let ws_id_from_url = line
            .split("steamcommunity.com/sharedfiles/filedetails/?id=")
            .nth(1)
            .map(|s| {
                s.chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect::<String>()
            })
            .filter(|s| !s.is_empty());

        let pkg_from_line = line
            .split("mod_workshop_package.")
            .nth(1)
            .map(|s| s.chars().take(16).collect::<String>())
            .filter(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(|h| format!("mod_workshop_package.{}", h.to_uppercase()));

        let ws_id =
            ws_id_from_url.or_else(|| pkg_from_line.as_deref().and_then(package_id_to_workshop_id));
        let package_id =
            pkg_from_line.or_else(|| ws_id.as_deref().and_then(workshop_id_to_package_id));

        let mut cleaned = line.to_string();
        // Strip leading #01, 1., -, *
        cleaned = cleaned
            .trim_start_matches('#')
            .trim_start_matches(|c: char| c.is_ascii_digit())
            .trim_start_matches(['.', ')', ':', '-', '*', '•', ' '])
            .to_string();
        cleaned = cleaned
            .replace("[ON]", "")
            .replace("[OFF]", "")
            .replace("[on]", "")
            .replace("[off]", "");
        if let Some(idx) = cleaned.find("(http") {
            cleaned = cleaned[..idx].to_string();
        } else if let Some(idx) = cleaned.find("http") {
            cleaned = cleaned[..idx].to_string();
        }
        let cleaned = cleaned.trim().to_string();

        if cleaned.is_empty() && package_id.is_none() {
            continue;
        }

        let matched = match_mod(
            all_mods,
            package_id.as_deref(),
            ws_id.as_deref(),
            Some(&cleaned),
        );

        items.push(ShareParsedItem {
            raw: line.to_string(),
            package_id: matched.map(|m| m.package_id.clone()).or(package_id.clone()),
            display_name: matched.map(|m| m.display_name.clone()).unwrap_or_else(|| {
                if cleaned.is_empty() {
                    package_id.unwrap_or_else(|| "Unknown Mod".into())
                } else {
                    cleaned
                }
            }),
            workshop_url: ws_id
                .as_ref()
                .map(|id| format!("https://steamcommunity.com/sharedfiles/filedetails/?id={id}")),
            workshop_id: ws_id,
            enabled,
            status: if matched.is_some() {
                "matched".into()
            } else {
                "missing".into()
            },
            matched_mod: matched.cloned(),
            expected_version: None,
            version_mismatch: false,
            mp_optional: None,
        });
    }

    Ok(ShareImportPreview {
        detected_format: "text".into(),
        pack_name: None,
        game_version: None,
        items,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ArchiveType, ModSource, ModpackItem};

    #[test]
    fn roundtrips_haulpack1_share_code() {
        let mods = vec![ModInfo {
            package_id: "mod_workshop_package.00000000267A5DC4".into(),
            display_name: "SiSL's Mega Pack".into(),
            author: "SiSL".into(),
            version: "3.3".into(),
            categories: vec![],
            compatible_versions: vec![],
            description: String::new(),
            source: ModSource::Workshop,
            workshop_id: Some("645553604".into()),
            workshop_url: None,
            file_path: "/tmp".into(),
            has_icon: false,
            archive_type: ArchiveType::Directory,
            size_bytes: 10,
            modified_at: String::new(),
            local_mtime_secs: 0,
            mp_optional: None,
            workshop_updated_at: None,
        }];
        let pack = Modpack {
            id: "p1".into(),
            name: "Convoy".into(),
            description: String::new(),
            game_version: Some("1.58".into()),
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![ModpackItem {
                package_id: "mod_workshop_package.00000000267A5DC4".into(),
                display_name: "SiSL's Mega Pack".into(),
                enabled: true,
                source: Some(ModSource::Workshop),
                workshop_id: Some("645553604".into()),
                version: None,
                note: None,
            }],
        };

        let mut mods_map = HashMap::new();
        mods_map.insert(mods[0].package_id.clone(), mods[0].clone());
        let code = export_share_code(&pack, &mods_map).unwrap();
        assert!(code.starts_with("HAULPACK1:"));
        let preview = parse_shared_load_order(&code, &mods).unwrap();
        assert_eq!(preview.detected_format, "haulpack1");
        assert_eq!(preview.items.len(), 1);
        assert_eq!(preview.items[0].status, "matched");
        assert!(!preview.items[0].version_mismatch);

        // Version mismatch check
        let mut older_mods = mods.clone();
        older_mods[0].version = "3.2".into();
        let mismatch_preview = parse_shared_load_order(&code, &older_mods).unwrap();
        assert!(mismatch_preview.items[0].version_mismatch);
    }
}
