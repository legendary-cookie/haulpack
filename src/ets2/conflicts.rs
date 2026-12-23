use std::collections::HashMap;

use crate::types::{
    ConflictReport, DuplicateGroup, FileConflict, MapOrderWarning, ModInfo, Modpack, ModpackItem,
};

const GAME_ASSET_PREFIXES: &[&str] = &[
    "def/",
    "material/",
    "model/",
    "prefab/",
    "sound/",
    "ui/",
    "unit/",
    "vehicle/",
    "map/",
    "font/",
    "effect/",
];

fn is_game_asset_path(p: &str) -> bool {
    let lower = p.to_lowercase();
    GAME_ASSET_PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix))
}

pub fn analyze_modpack(
    pack: &Modpack,
    mods_by_id: &HashMap<String, ModInfo>,
    internal_paths_by_pkg: &HashMap<String, Vec<String>>,
    game_version: Option<&str>,
) -> ConflictReport {
    let mut missing_package_ids = Vec::new();
    let mut incompatible_package_ids = Vec::new();
    let mut name_to_ids: HashMap<String, Vec<String>> = HashMap::new();
    let mut path_owners: HashMap<String, Vec<String>> = HashMap::new();

    let target_major_minor = game_version.map(|v| {
        let parts: Vec<&str> = v.split('.').collect();
        if parts.len() >= 2 {
            format!("{}.{}", parts[0], parts[1])
        } else {
            v.to_string()
        }
    });

    for item in &pack.items {
        let Some(mod_info) = mods_by_id.get(&item.package_id) else {
            missing_package_ids.push(item.package_id.clone());
            continue;
        };

        let norm_name = mod_info.display_name.trim().to_lowercase();
        name_to_ids
            .entry(norm_name)
            .or_default()
            .push(mod_info.package_id.clone());

        if let Some(ref mm) = target_major_minor {
            if !mod_info.compatible_versions.is_empty()
                && !mod_info
                    .compatible_versions
                    .iter()
                    .any(|v| v.starts_with(mm))
            {
                incompatible_package_ids.push(mod_info.package_id.clone());
            }
        }

        if !item.enabled {
            continue;
        }

        if let Some(paths) = internal_paths_by_pkg.get(&item.package_id) {
            for p in paths {
                if !is_game_asset_path(p) {
                    continue;
                }
                path_owners
                    .entry(p.clone())
                    .or_default()
                    .push(item.package_id.clone());
            }
        }
    }

    let mut file_conflicts: Vec<FileConflict> = path_owners
        .into_iter()
        .filter(|(_, owners)| owners.len() > 1)
        .map(|(path, owners)| FileConflict {
            path,
            winner_package_id: owners[0].clone(),
            overridden_package_ids: owners[1..].to_vec(),
        })
        .collect();
    file_conflicts.sort_by(|a, b| a.path.cmp(&b.path));
    file_conflicts.truncate(300);

    let duplicates: Vec<DuplicateGroup> = name_to_ids
        .into_values()
        .filter(|ids| ids.len() > 1)
        .map(|ids| DuplicateGroup {
            display_name: mods_by_id
                .get(&ids[0])
                .map(|m| m.display_name.clone())
                .unwrap_or_else(|| ids[0].clone()),
            package_ids: ids,
        })
        .collect();

    let map_order_warnings = detect_map_order_warnings(pack, mods_by_id);

    ConflictReport {
        file_conflicts,
        duplicates,
        missing_package_ids,
        incompatible_package_ids,
        map_order_warnings,
    }
}

const PATCH_KEYWORDS: &[&str] = &["fix", "patch", "overwrite", "addon", "compat", "connector"];

fn promods_tier(name_lower: &str, pkg_lower: &str) -> Option<u8> {
    if !name_lower.contains("promods") && !pkg_lower.contains("promods") {
        return None;
    }
    if contains_word(name_lower, PATCH_KEYWORDS) {
        return None;
    }
    for skip in [
        "middle east",
        "me-",
        "great steppe",
        "tgs-",
        "cabin",
        "trailer",
        "tcp",
    ] {
        if name_lower.contains(skip) || pkg_lower.contains(skip) {
            return None;
        }
    }
    let combined = format!("{name_lower} {pkg_lower}");
    if contains_word(&combined, &["defmap"]) {
        Some(0)
    } else if contains_word(&combined, &["def"]) {
        Some(1)
    } else if contains_word(&combined, &["map"]) && !contains_word(&combined, &["background"]) {
        Some(2)
    } else if contains_word(&combined, &["model", "models"]) {
        Some(3)
    } else if contains_word(&combined, &["media"]) {
        Some(4)
    } else if contains_word(&combined, &["asset", "assets"]) {
        Some(5)
    } else {
        None
    }
}

fn extract_base_prefix(name_lower: &str) -> Option<String> {
    let before_sep = name_lower
        .split(['-', ':', '('])
        .next()
        .unwrap_or(name_lower);
    let mut tokens = Vec::new();
    for tok in before_sep.split(|c: char| !c.is_alphanumeric()) {
        if tok.is_empty() {
            continue;
        }
        if PATCH_KEYWORDS.contains(&tok) {
            break;
        }
        tokens.push(tok);
    }
    if tokens.len() >= 2 {
        let joined = tokens.join(" ");
        if joined.len() >= 6 {
            return Some(joined);
        }
    }
    None
}

fn detect_map_order_warnings(
    pack: &Modpack,
    mods_by_id: &HashMap<String, ModInfo>,
) -> Vec<MapOrderWarning> {
    let mut warnings = Vec::new();
    let enabled: Vec<(usize, &ModpackItem, Option<&ModInfo>, String)> = pack
        .items
        .iter()
        .enumerate()
        .filter(|(_, i)| i.enabled)
        .map(|(idx, i)| {
            let info = mods_by_id.get(&i.package_id);
            let name = info
                .map(|m| m.display_name.clone())
                .unwrap_or_else(|| i.display_name.clone());
            (idx, i, info, name)
        })
        .collect();

    // 1. ProMods base tier order: Def -> Map -> Models -> Media -> Assets
    let pm_items: Vec<(usize, u8, &str, &str)> = enabled
        .iter()
        .filter_map(|(idx, item, _, name)| {
            let tier = promods_tier(&name.to_lowercase(), &item.package_id.to_lowercase())?;
            Some((*idx, tier, item.package_id.as_str(), name.as_str()))
        })
        .collect();
    for i in 0..pm_items.len() {
        for j in (i + 1)..pm_items.len() {
            let (_, tier_a, pkg_a, name_a) = pm_items[i];
            let (_, tier_b, pkg_b, name_b) = pm_items[j];
            if tier_a > tier_b && warnings.len() < 10 {
                warnings.push(MapOrderWarning {
                    message: format!(
                        "ProMods order: \"{name_b}\" should load ABOVE \"{name_a}\" (Def -> Map -> Models -> Media -> Assets)."
                    ),
                    package_ids: vec![pkg_b.to_string(), pkg_a.to_string()],
                });
            }
        }
    }

    // 2. Patch / Fix / Overwrite below Base Mod
    for (pos_p, (_, item_p, _, name_p)) in enabled.iter().enumerate() {
        let lower_p = name_p.to_lowercase();
        if !contains_word(&lower_p, PATCH_KEYWORDS) {
            continue;
        }
        let Some(prefix) = extract_base_prefix(&lower_p) else {
            continue;
        };
        for (_, item_b, _, name_b) in enabled.iter().take(pos_p) {
            let lower_b = name_b.to_lowercase();
            if contains_word(&lower_b, PATCH_KEYWORDS) {
                continue;
            }
            if lower_b.starts_with(&prefix) && warnings.len() < 10 {
                warnings.push(MapOrderWarning {
                    message: format!(
                        "Patch order: \"{name_p}\" loads BELOW \"{name_b}\". Move patches/overwrites above their base mod."
                    ),
                    package_ids: vec![item_p.package_id.clone(), item_b.package_id.clone()],
                });
                break;
            }
        }
    }

    // 3. Map Background below Maps
    for (pos_bg, (_, item_bg, _, name_bg)) in enabled.iter().enumerate() {
        let lower_bg = name_bg.to_lowercase();
        if !(lower_bg.contains("background") && lower_bg.contains("map")) {
            continue;
        }
        let has_map_above = enabled.iter().take(pos_bg).any(|(_, _, info, name_m)| {
            let lm = name_m.to_lowercase();
            !lm.contains("background")
                && (lm.contains("promods")
                    || info
                        .map(|m| m.categories.iter().any(|c| c.eq_ignore_ascii_case("map")))
                        .unwrap_or(false))
        });
        if has_map_above && warnings.len() < 10 {
            warnings.push(MapOrderWarning {
                message: format!("Map background: \"{name_bg}\" should load ABOVE map mods."),
                package_ids: vec![item_bg.package_id.clone()],
            });
        }
    }

    warnings
}

fn contains_word(haystack: &str, words: &[&str]) -> bool {
    words.iter().any(|w| {
        haystack
            .split(|c: char| !c.is_alphanumeric())
            .any(|tok| tok == *w)
    })
}

fn get_priority_bucket(item: &ModpackItem, mod_info: Option<&ModInfo>) -> u8 {
    let name = mod_info
        .map(|m| m.display_name.to_lowercase())
        .unwrap_or_else(|| item.display_name.to_lowercase());
    let cats: Vec<String> = mod_info
        .map(|m| m.categories.iter().map(|c| c.to_lowercase()).collect())
        .unwrap_or_default();

    if contains_word(
        &name,
        &["fix", "patch", "overwrite", "addon", "compat", "connector"],
    ) {
        return 0;
    }
    if cats.iter().any(|c| c == "ui")
        || contains_word(&name, &["ui", "hud", "waze", "navigation", "mirror"])
    {
        return 1;
    }
    if cats.iter().any(|c| c == "sound") || contains_word(&name, &["sound", "horn"]) {
        return 2;
    }
    if cats.iter().any(|c| c == "graphics")
        || contains_word(
            &name,
            &["weather", "graphics", "flare", "light", "lamp", "skybox"],
        )
    {
        return 3;
    }
    if cats.iter().any(|c| c == "physics" || c == "other") {
        return 4;
    }
    if cats.iter().any(|c| c == "ai_traffic") || contains_word(&name, &["traffic"]) {
        return 5;
    }
    if cats.iter().any(|c| {
        matches!(
            c.as_str(),
            "tuning_parts" | "interior" | "paint_job" | "parts"
        )
    }) {
        return 6;
    }
    if cats.iter().any(|c| c == "truck" || c == "trailer") {
        return 7;
    }
    if cats.iter().any(|c| c == "map")
        || contains_word(&name, &["promods", "map", "roextended", "rusmap"])
    {
        return 8;
    }
    4
}

pub fn auto_sort_mods(
    items: &[ModpackItem],
    mods_by_id: &HashMap<String, ModInfo>,
) -> Vec<ModpackItem> {
    let mut indexed: Vec<(u8, u8, usize, ModpackItem)> = items
        .iter()
        .enumerate()
        .map(|(idx, item)| {
            let info = mods_by_id.get(&item.package_id);
            let name_lower = info
                .map(|m| m.display_name.to_lowercase())
                .unwrap_or_else(|| item.display_name.to_lowercase());
            let bucket = get_priority_bucket(item, info);
            let sub = if bucket == 8 {
                if name_lower.contains("background") && name_lower.contains("map") {
                    0
                } else if let Some(tier) =
                    promods_tier(&name_lower, &item.package_id.to_lowercase())
                {
                    10 + tier
                } else {
                    1
                }
            } else {
                0
            };
            (bucket, sub, idx, item.clone())
        })
        .collect();

    indexed.sort_by_key(|(bucket, sub, idx, _)| (*bucket, *sub, *idx));
    indexed.into_iter().map(|(_, _, _, item)| item).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ArchiveType, ModSource};

    #[test]
    fn detects_conflicts_with_ui_index_zero_as_winner() {
        let mut mods = HashMap::new();
        mods.insert(
            "top_mod".into(),
            ModInfo {
                package_id: "top_mod".into(),
                display_name: "Top Overwrite".into(),
                author: "A".into(),
                version: "1.0".into(),
                categories: vec![],
                compatible_versions: vec![],
                description: String::new(),
                source: ModSource::Local,
                workshop_id: None,
                workshop_url: None,
                file_path: "/a".into(),
                has_icon: false,
                archive_type: ArchiveType::Zip,
                size_bytes: 1,
                modified_at: String::new(),
                local_mtime_secs: 0,
                mp_optional: None,
                workshop_updated_at: None,
            },
        );
        mods.insert(
            "base_mod".into(),
            ModInfo {
                package_id: "base_mod".into(),
                display_name: "Base Map".into(),
                author: "B".into(),
                version: "1.0".into(),
                categories: vec!["map".into()],
                compatible_versions: vec![],
                description: String::new(),
                source: ModSource::Local,
                workshop_id: None,
                workshop_url: None,
                file_path: "/b".into(),
                has_icon: false,
                archive_type: ArchiveType::Zip,
                size_bytes: 1,
                modified_at: String::new(),
                local_mtime_secs: 0,
                mp_optional: None,
                workshop_updated_at: None,
            },
        );

        let mut paths = HashMap::new();
        paths.insert(
            "top_mod".into(),
            vec!["def/world/flare.sii".into(), "manifest.sii".into()],
        );
        paths.insert(
            "base_mod".into(),
            vec!["def/world/flare.sii".into(), "manifest.sii".into()],
        );

        let pack = Modpack {
            id: "1".into(),
            name: "Test".into(),
            description: String::new(),
            game_version: None,
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![
                ModpackItem {
                    package_id: "top_mod".into(),
                    display_name: "Top Overwrite".into(),
                    enabled: true,
                    source: None,
                    workshop_id: None,
                    version: None,
                    note: None,
                },
                ModpackItem {
                    package_id: "base_mod".into(),
                    display_name: "Base Map".into(),
                    enabled: true,
                    source: None,
                    workshop_id: None,
                    version: None,
                    note: None,
                },
            ],
        };

        let report = analyze_modpack(&pack, &mods, &paths, None);
        assert_eq!(report.file_conflicts.len(), 1);
        assert_eq!(report.file_conflicts[0].winner_package_id, "top_mod");
    }

    fn mk_item(id: &str, name: &str) -> ModpackItem {
        ModpackItem {
            package_id: id.into(),
            display_name: name.into(),
            enabled: true,
            source: None,
            workshop_id: None,
            version: None,
            note: None,
        }
    }

    #[test]
    fn detects_promods_and_patch_order_warnings_and_autosort_fixes_them() {
        let pack = Modpack {
            id: "1".into(),
            name: "Map Combo".into(),
            description: String::new(),
            game_version: None,
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![
                mk_item("promods-assets", "ProMods Assets Package"),
                mk_item("promods-def", "ProMods Definition Package"),
                mk_item("virotic_base", "Virotic LED Package"),
                mk_item("virotic_ovr", "Virotic LED Package - Flare Overwrite"),
            ],
        };

        let report = analyze_modpack(&pack, &HashMap::new(), &HashMap::new(), None);
        assert_eq!(report.map_order_warnings.len(), 2);
        assert!(report.map_order_warnings[0]
            .message
            .contains("ProMods order"));
        assert!(report.map_order_warnings[1].message.contains("Patch order"));

        let sorted = auto_sort_mods(&pack.items, &HashMap::new());
        let ids: Vec<&str> = sorted.iter().map(|i| i.package_id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "virotic_ovr",
                "virotic_base",
                "promods-def",
                "promods-assets"
            ]
        );
    }
}
