use std::collections::{HashMap, HashSet};

use crate::ets2::sii_parser::version_pattern_matches;
use crate::types::{
    ConflictReport, DependencyHint, DuplicateGroup, FileConflict, MapOrderWarning, ModInfo,
    Modpack, ModpackItem,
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

    for item in &pack.items {
        let Some(mod_info) = mods_by_id.get(&item.package_id) else {
            missing_package_ids.push(item.package_id.clone());
            continue;
        };
        if !item.enabled {
            continue;
        }

        let norm_name = mod_info.display_name.trim().to_lowercase();
        name_to_ids
            .entry(norm_name)
            .or_default()
            .push(mod_info.package_id.clone());

        if let Some(gv) = game_version {
            if !mod_info.compatible_versions.is_empty()
                && !mod_info
                    .compatible_versions
                    .iter()
                    .any(|pat| version_pattern_matches(pat, gv))
            {
                incompatible_package_ids.push(mod_info.package_id.clone());
            }
        }

        if let Some(paths) = internal_paths_by_pkg.get(&item.package_id) {
            for p in paths {
                if !is_game_asset_path(p) {
                    continue;
                }
                path_owners
                    .entry(p.to_lowercase())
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
    let total_file_conflicts = file_conflicts.len();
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
    let mut dependency_hints = detect_file_dependencies(pack, mods_by_id, internal_paths_by_pkg);
    if has_dependency_cycle(&pack.items, internal_paths_by_pkg) {
        dependency_hints.push(DependencyHint {
            mod_package_id: String::new(),
            related_package_id: None,
            message: "Dependency cycle detected: Auto-Sort cannot satisfy all circular addon/base dependencies simultaneously. Adjust order manually.".into(),
        });
    }

    ConflictReport {
        file_conflicts,
        total_file_conflicts,
        duplicates,
        missing_package_ids,
        incompatible_package_ids,
        map_order_warnings,
        dependency_hints,
    }
}

const VANILLA_TRUCK_IDS: &[&str] = &[
    "daf.2021",
    "daf.xd",
    "daf.xf",
    "daf.xf_electric",
    "daf.xf_euro6",
    "iveco.hiway",
    "iveco.stralis",
    "iveco.sway",
    "man.tgx",
    "man.tgx_2020",
    "man.tgx_euro6",
    "mercedes.actros",
    "mercedes.actros2014",
    "renault.magnum",
    "renault.premium",
    "renault.t",
    "renault.etech_t",
    "scania.r",
    "scania.r_2016",
    "scania.s_2016",
    "scania.s_2024e",
    "scania.streamline",
    "volvo.fh16",
    "volvo.fh16_2012",
    "volvo.fh16_2021",
    "volvo.fh16_2024",
    "volvo.fh_2021",
    "volvo.fh_2024",
    "freightliner.cascadia2019",
    "freightliner.cascadia2024",
    "intnational.9900i",
    "intnational.lonestar",
    "intnational.lt",
    "kenworth.t680",
    "kenworth.t680_2022",
    "kenworth.w900",
    "mack.anthem",
    "mack.pinnacle",
    "peterbilt.389",
    "peterbilt.579",
    "volvo.vnl",
    "volvo.vnl2018",
    "westernstar.49x",
    "westernstar.57x",
    "westernstar.5700xe",
];

const VANILLA_TRAILER_PREFIXES: &[&str] = &[
    "scs.",
    "krone.",
    "schwarzmuller.",
    "feldbinder.",
    "wielton.",
    "tirsan.",
    "kassbohrer.",
    "koegel.",
    "kogel.",
    "schmitz.",
    "lodeking.",
    "prestige.",
    "fontaine.",
    "wabash.",
];

fn is_vanilla_trailer(id: &str) -> bool {
    VANILLA_TRAILER_PREFIXES.iter().any(|p| id.starts_with(p))
}

type DepProviders = HashMap<String, (usize, String)>;
type DepAddonUses = Vec<(usize, String, String, &'static str)>;

fn collect_dependency_edges(
    pack_items: &[ModpackItem],
    internal_paths_by_pkg: &HashMap<String, Vec<String>>,
) -> (DepProviders, DepAddonUses) {
    let mut providers: HashMap<String, (usize, String)> = HashMap::new();
    let mut addon_uses: Vec<(usize, String, String, &'static str)> = Vec::new();
    let mut seen_uses: HashSet<(String, String)> = HashSet::new();

    for (idx, item) in pack_items.iter().enumerate() {
        if !item.enabled {
            continue;
        }
        let Some(paths) = internal_paths_by_pkg.get(&item.package_id) else {
            continue;
        };
        let mut provided_here: HashSet<String> = HashSet::new();
        let mut used_here: HashSet<(String, &'static str)> = HashSet::new();

        for p in paths {
            let lower = p.to_lowercase();
            if let Some(rest) = lower.strip_prefix("def/vehicle/truck/") {
                if let Some((truck_id, sub)) = rest.split_once('/') {
                    if !truck_id.is_empty() && !VANILLA_TRUCK_IDS.contains(&truck_id) {
                        let key = format!("truck:{truck_id}");
                        if sub == "data.sii" || sub.starts_with("chassis/") {
                            provided_here.insert(key);
                        } else if sub.starts_with("accessory/")
                            || sub.starts_with("paint_job/")
                            || sub.starts_with("interior/")
                        {
                            used_here.insert((key, "custom truck"));
                        }
                    }
                }
            } else if let Some(rest) = lower.strip_prefix("def/vehicle/trailer_owned/") {
                if let Some((trailer_id, sub)) = rest.split_once('/') {
                    if !trailer_id.is_empty() && !is_vanilla_trailer(trailer_id) {
                        let key = format!("trailer:{trailer_id}");
                        if sub == "data.sii" || sub.starts_with("chassis/") {
                            provided_here.insert(key);
                        } else if sub.starts_with("accessory/")
                            || sub.starts_with("paint_job/")
                            || sub.starts_with("body/")
                        {
                            used_here.insert((key, "custom trailer"));
                        }
                    }
                }
            }
        }

        for key in &provided_here {
            providers
                .entry(key.clone())
                .or_insert((idx, item.package_id.clone()));
        }
        for (key, kind) in used_here {
            if !provided_here.contains(&key)
                && seen_uses.insert((item.package_id.clone(), key.clone()))
            {
                addon_uses.push((idx, item.package_id.clone(), key, kind));
            }
        }
    }

    (providers, addon_uses)
}

fn detect_file_dependencies(
    pack: &Modpack,
    mods_by_id: &HashMap<String, ModInfo>,
    internal_paths_by_pkg: &HashMap<String, Vec<String>>,
) -> Vec<DependencyHint> {
    let (providers, addon_uses) = collect_dependency_edges(&pack.items, internal_paths_by_pkg);

    let name_of = |pkg: &str| -> String {
        mods_by_id
            .get(pkg)
            .map(|m| m.display_name.clone())
            .unwrap_or_else(|| pkg.to_string())
    };

    let mut hints = Vec::new();
    for (addon_idx, addon_pkg, key, kind) in addon_uses {
        if hints.len() >= 15 {
            break;
        }
        let target_id = key.split_once(':').map(|(_, id)| id).unwrap_or(&key);
        let addon_name = name_of(&addon_pkg);
        match providers.get(&key) {
            None => hints.push(DependencyHint {
                mod_package_id: addon_pkg,
                related_package_id: None,
                message: format!(
                    "Missing base {kind}: \"{addon_name}\" modifies '{target_id}', which is not active in this pack."
                ),
            }),
            Some((prov_idx, prov_pkg)) if *prov_idx < addon_idx => {
                let prov_name = name_of(prov_pkg);
                hints.push(DependencyHint {
                    mod_package_id: addon_pkg,
                    related_package_id: Some(prov_pkg.clone()),
                    message: format!(
                        "Addon order: \"{addon_name}\" modifies {kind} '{target_id}' and should load ABOVE \"{prov_name}\"."
                    ),
                });
            }
            _ => {}
        }
    }

    hints
}

const PATCH_KEYWORDS: &[&str] = &["fix", "patch", "overwrite", "addon", "compat"];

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
    } else if contains_word(&combined, &["model", "models"])
        || combined.split(|c: char| !c.is_alphanumeric()).any(|tok| {
            tok.strip_prefix("model")
                .map(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
                .unwrap_or(false)
        })
    {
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

    if contains_word(&name, &["fix", "patch", "overwrite", "addon", "compat"]) {
        return 0;
    }
    if name.contains("background") && name.contains("map") {
        return 8;
    }
    if contains_word(&name, &["connector"]) {
        return 9;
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
        return 9;
    }
    4
}

fn has_dependency_cycle(
    items: &[ModpackItem],
    internal_paths_by_pkg: &HashMap<String, Vec<String>>,
) -> bool {
    let n = items.len();
    if n <= 1 || internal_paths_by_pkg.is_empty() {
        return false;
    }
    let pos_by_pkg: HashMap<&str, usize> = items
        .iter()
        .enumerate()
        .map(|(i, it)| (it.package_id.as_str(), i))
        .collect();
    let (providers, addon_uses) = collect_dependency_edges(items, internal_paths_by_pkg);
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut indeg: Vec<usize> = vec![0; n];
    let mut edges_seen: HashSet<(usize, usize)> = HashSet::new();
    for (_, addon_pkg, key, _) in addon_uses {
        if let Some((_, prov_pkg)) = providers.get(&key) {
            if let (Some(&u), Some(&v)) = (
                pos_by_pkg.get(addon_pkg.as_str()),
                pos_by_pkg.get(prov_pkg.as_str()),
            ) {
                if u != v && edges_seen.insert((u, v)) {
                    adj[u].push(v);
                    indeg[v] += 1;
                }
            }
        }
    }
    if edges_seen.is_empty() {
        return false;
    }
    let mut queue: Vec<usize> = (0..n).filter(|&i| indeg[i] == 0).collect();
    let mut visited = 0usize;
    while let Some(u) = queue.pop() {
        visited += 1;
        for &v in &adj[u] {
            indeg[v] -= 1;
            if indeg[v] == 0 {
                queue.push(v);
            }
        }
    }
    visited != n
}

pub fn auto_sort_mods(
    items: &[ModpackItem],
    mods_by_id: &HashMap<String, ModInfo>,
    internal_paths_by_pkg: &HashMap<String, Vec<String>>,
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
            let sub = if bucket == 9 {
                if contains_word(&name_lower, &["connector"]) {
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
    let sorted: Vec<ModpackItem> = indexed.into_iter().map(|(_, _, _, item)| item).collect();

    let n = sorted.len();
    if n <= 1 || internal_paths_by_pkg.is_empty() {
        return sorted;
    }
    let pos_by_pkg: HashMap<&str, usize> = sorted
        .iter()
        .enumerate()
        .map(|(i, it)| (it.package_id.as_str(), i))
        .collect();
    let (providers, addon_uses) = collect_dependency_edges(&sorted, internal_paths_by_pkg);
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut indeg: Vec<usize> = vec![0; n];
    let mut edges_seen: HashSet<(usize, usize)> = HashSet::new();

    for (_, addon_pkg, key, _) in addon_uses {
        if let Some((_, prov_pkg)) = providers.get(&key) {
            if let (Some(&u), Some(&v)) = (
                pos_by_pkg.get(addon_pkg.as_str()),
                pos_by_pkg.get(prov_pkg.as_str()),
            ) {
                if u != v && edges_seen.insert((u, v)) {
                    adj[u].push(v);
                    indeg[v] += 1;
                }
            }
        }
    }

    if edges_seen.is_empty() {
        return sorted;
    }

    let mut heap = std::collections::BinaryHeap::new();
    for (i, &d) in indeg.iter().enumerate() {
        if d == 0 {
            heap.push(std::cmp::Reverse(i));
        }
    }
    let mut included = vec![false; n];
    let mut order = Vec::with_capacity(n);
    while let Some(std::cmp::Reverse(u)) = heap.pop() {
        order.push(u);
        included[u] = true;
        for &v in &adj[u] {
            indeg[v] -= 1;
            if indeg[v] == 0 {
                heap.push(std::cmp::Reverse(v));
            }
        }
    }

    if order.len() != n {
        // Still apply topological order to acyclic nodes; append cyclic remainder in bucket order
        for (i, &inc) in included.iter().enumerate() {
            if !inc {
                order.push(i);
            }
        }
    }
    order.into_iter().map(|i| sorted[i].clone()).collect()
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
                icon_rel_path: None,
                archive_type: ArchiveType::Zip,
                size_bytes: 1,
                modified_at: String::new(),
                local_mtime_secs: 0,
                mp_optional: None,
                workshop_updated_at: None,
                content_fingerprint: None,
                dlc_dependencies: vec![],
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
                icon_rel_path: None,
                archive_type: ArchiveType::Zip,
                size_bytes: 1,
                modified_at: String::new(),
                local_mtime_secs: 0,
                mp_optional: None,
                workshop_updated_at: None,
                content_fingerprint: None,
                dlc_dependencies: vec![],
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
            game: crate::types::GameId::Ets2,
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
            game: crate::types::GameId::Ets2,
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

        let sorted = auto_sort_mods(&pack.items, &HashMap::new(), &HashMap::new());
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

    #[test]
    fn detects_missing_custom_truck_and_addon_below_base_truck() {
        let mut paths = HashMap::new();
        paths.insert(
            "rjl_addon".into(),
            vec!["def/vehicle/truck/scania.rjl/accessory/exhaust/pipe.sii".into()],
        );
        let pack_missing = Modpack {
            id: "1".into(),
            game: crate::types::GameId::Ets2,
            name: "T".into(),
            description: String::new(),
            game_version: None,
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![mk_item("rjl_addon", "RJL Exhaust Addon")],
        };
        let rep1 = analyze_modpack(&pack_missing, &HashMap::new(), &paths, None);
        assert_eq!(rep1.dependency_hints.len(), 1);
        assert!(rep1.dependency_hints[0]
            .message
            .contains("Missing base custom truck"));

        paths.insert(
            "rjl_base".into(),
            vec!["def/vehicle/truck/scania.rjl/data.sii".into()],
        );
        let pack_wrong_order = Modpack {
            items: vec![
                mk_item("rjl_base", "Scania RJL"),
                mk_item("rjl_addon", "RJL Exhaust"),
            ],
            ..pack_missing
        };
        let rep2 = analyze_modpack(&pack_wrong_order, &HashMap::new(), &paths, None);
        assert_eq!(rep2.dependency_hints.len(), 1);
        assert!(rep2.dependency_hints[0].message.contains("Addon order"));

        let topo = auto_sort_mods(&pack_wrong_order.items, &HashMap::new(), &paths);
        assert_eq!(topo[0].package_id, "rjl_addon");
        assert_eq!(topo[1].package_id, "rjl_base");

        let mut trailer_paths = HashMap::new();
        trailer_paths.insert(
            "kast_addon".into(),
            vec!["def/vehicle/trailer_owned/kast.ekeri/accessory/mudflap.sii".into()],
        );
        let pack_trailer = Modpack {
            items: vec![mk_item("kast_addon", "Kast Ekeri Mudflap")],
            ..pack_wrong_order
        };
        let rep3 = analyze_modpack(&pack_trailer, &HashMap::new(), &trailer_paths, None);
        assert_eq!(rep3.dependency_hints.len(), 1);
        assert!(rep3.dependency_hints[0]
            .message
            .contains("Missing base custom trailer"));
    }

    #[test]
    fn case_insensitive_conflicts_connector_bucket_model1_and_partial_cycle_sort() {
        // 1. Case-insensitive path conflicts + disabled excluded from missing/duplicates
        let mut mods = HashMap::new();
        for id in ["a", "b"] {
            mods.insert(
                id.into(),
                ModInfo {
                    package_id: id.into(),
                    display_name: id.to_uppercase(),
                    author: "A".into(),
                    version: "1.0".into(),
                    categories: vec![],
                    compatible_versions: vec![],
                    description: String::new(),
                    source: ModSource::Local,
                    workshop_id: None,
                    workshop_url: None,
                    file_path: format!("/{id}"),
                    has_icon: false,
                    icon_rel_path: None,
                    archive_type: ArchiveType::Zip,
                    size_bytes: 1,
                    modified_at: String::new(),
                    local_mtime_secs: 0,
                    mp_optional: None,
                    workshop_updated_at: None,
                    content_fingerprint: None,
                    dlc_dependencies: vec![],
                },
            );
        }
        let mut paths = HashMap::new();
        paths.insert("a".into(), vec!["def/world/Flare.sii".into()]);
        paths.insert("b".into(), vec!["def/world/flare.sii".into()]);
        let mut disabled_missing = mk_item("missing_disabled", "Missing Disabled");
        disabled_missing.enabled = false;
        let pack = Modpack {
            id: "1".into(),
            game: crate::types::GameId::Ets2,
            name: "T".into(),
            description: String::new(),
            game_version: None,
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![mk_item("a", "A"), mk_item("b", "B"), disabled_missing],
        };
        let rep = analyze_modpack(&pack, &mods, &paths, None);
        assert_eq!(report_conflicts_count(&rep), 1);
        assert_eq!(
            rep.missing_package_ids,
            vec!["missing_disabled".to_string()]
        );

        // 2. ProMods model1/model2 recognition + connector placed right above maps (not above UI)
        assert_eq!(
            promods_tier("promods model 1 package", "promods-model1-v270"),
            Some(3)
        );
        assert_eq!(
            promods_tier("promods media package", "promods-media-v270"),
            Some(4)
        );
        let sorted = auto_sort_mods(
            &[
                mk_item("pm_map", "ProMods Map Package"),
                mk_item("conn", "ProMods RusMap Connector"),
                mk_item("ui", "Waze Navigation HUD"),
            ],
            &HashMap::new(),
            &HashMap::new(),
        );
        let ids: Vec<&str> = sorted.iter().map(|i| i.package_id.as_str()).collect();
        assert_eq!(ids, vec!["ui", "conn", "pm_map"]);

        // 3. Cycle among 2 mods must NOT discard topological ordering of acyclic addon/base mods
        let mut cyc_paths = HashMap::new();
        cyc_paths.insert(
            "cyc_a".into(),
            vec![
                "def/vehicle/truck/cyc.a/data.sii".into(),
                "def/vehicle/truck/cyc.b/accessory/x.sii".into(),
            ],
        );
        cyc_paths.insert(
            "cyc_b".into(),
            vec![
                "def/vehicle/truck/cyc.b/data.sii".into(),
                "def/vehicle/truck/cyc.a/accessory/y.sii".into(),
            ],
        );
        cyc_paths.insert(
            "good_base".into(),
            vec!["def/vehicle/truck/good.t/data.sii".into()],
        );
        cyc_paths.insert(
            "good_addon".into(),
            vec!["def/vehicle/truck/good.t/accessory/pipe.sii".into()],
        );
        let res = auto_sort_mods(
            &[
                mk_item("good_base", "Good Base"),
                mk_item("good_addon", "Good Addon"),
                mk_item("cyc_a", "Cycle A"),
                mk_item("cyc_b", "Cycle B"),
            ],
            &HashMap::new(),
            &cyc_paths,
        );
        let pos_addon = res
            .iter()
            .position(|i| i.package_id == "good_addon")
            .unwrap();
        let pos_base = res
            .iter()
            .position(|i| i.package_id == "good_base")
            .unwrap();
        assert!(pos_addon < pos_base);
    }

    fn report_conflicts_count(rep: &ConflictReport) -> usize {
        rep.total_file_conflicts
    }

    #[test]
    fn background_map_sorts_above_connector_above_map_base_without_bogus_patch_warning() {
        let items = vec![
            mk_item("map_base", "RusMap Base Map"),
            mk_item("conn", "RusMap ProMods Road Connector"),
            mk_item("bg", "ProMods Background Map"),
        ];
        let sorted = auto_sort_mods(&items, &HashMap::new(), &HashMap::new());
        let ids: Vec<&str> = sorted.iter().map(|i| i.package_id.as_str()).collect();
        assert_eq!(ids, vec!["bg", "conn", "map_base"]);

        let pack = Modpack {
            id: "1".into(),
            game: crate::types::GameId::Ets2,
            name: "Map Combo".into(),
            description: String::new(),
            game_version: None,
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![
                mk_item("rusmap_base", "RusMap Base"),
                mk_item("rusmap_conn", "RusMap Base - Road Connector"),
            ],
        };
        let rep = analyze_modpack(&pack, &HashMap::new(), &HashMap::new(), None);
        assert!(
            !rep.map_order_warnings
                .iter()
                .any(|w| w.message.contains("Patch order")),
            "Connector must not trigger bogus Patch order warning: {:?}",
            rep.map_order_warnings
        );
    }
}
