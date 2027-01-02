use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum GameId {
    #[default]
    Ets2,
    Ats,
}

impl GameId {
    pub fn docs_folder_name(&self) -> &'static str {
        match self {
            GameId::Ets2 => "Euro Truck Simulator 2",
            GameId::Ats => "American Truck Simulator",
        }
    }

    pub fn steam_app_id(&self) -> &'static str {
        match self {
            GameId::Ets2 => "227300",
            GameId::Ats => "270880",
        }
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn exe_name(&self) -> &'static str {
        match self {
            GameId::Ets2 => "eurotrucks2.exe",
            GameId::Ats => "amtrucks.exe",
        }
    }

    pub fn short_name(&self) -> &'static str {
        match self {
            GameId::Ets2 => "ETS2",
            GameId::Ats => "ATS",
        }
    }

    pub fn log_init_prefix(&self) -> &'static str {
        match self {
            GameId::Ets2 => "Euro Truck Simulator 2 init ver.",
            GameId::Ats => "American Truck Simulator init ver.",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ModSource {
    Workshop,
    Local,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ArchiveType {
    Directory,
    Zip,
    Hashfs,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModInfo {
    pub package_id: String,
    pub display_name: String,
    pub author: String,
    pub version: String,
    pub categories: Vec<String>,
    pub compatible_versions: Vec<String>,
    pub description: String,
    pub source: ModSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workshop_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workshop_url: Option<String>,
    pub file_path: String,
    pub has_icon: bool,
    #[serde(skip)]
    pub icon_rel_path: Option<String>,
    pub archive_type: ArchiveType,
    pub size_bytes: u64,
    pub modified_at: String,
    #[serde(default)]
    pub local_mtime_secs: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mp_optional: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workshop_updated_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dlc_dependencies: Vec<String>,
}

impl ModInfo {
    pub fn has_pending_workshop_update(&self) -> bool {
        if self.source != ModSource::Workshop {
            return false;
        }
        let Some(remote) = self.workshop_updated_at else {
            return false;
        };
        remote > 0
            && self.local_mtime_secs > 0
            && remote > self.local_mtime_secs.saturating_add(300)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModpackItem {
    pub package_id: String,
    pub display_name: String,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<ModSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workshop_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Modpack {
    pub id: String,
    #[serde(default)]
    pub game: GameId,
    pub name: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub game_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_profile_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub items: Vec<ModpackItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProfileActiveMod {
    pub package_id: String,
    pub display_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileInfo {
    pub id: String,
    pub hex_name: String,
    pub decoded_name: String,
    pub profile_name: String,
    pub company_name: String,
    pub storage_type: String,
    pub profile_sii_path: String,
    pub active_mods: Vec<ProfileActiveMod>,
    pub mod_count: usize,
    pub last_modified: String,
    #[serde(default)]
    pub is_corrupted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unreadable_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileConflict {
    pub path: String,
    pub winner_package_id: String,
    pub overridden_package_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateGroup {
    pub display_name: String,
    pub package_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapOrderWarning {
    pub message: String,
    pub package_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DependencyHint {
    pub mod_package_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub related_package_id: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictReport {
    pub file_conflicts: Vec<FileConflict>,
    #[serde(default)]
    pub total_file_conflicts: usize,
    pub duplicates: Vec<DuplicateGroup>,
    pub missing_package_ids: Vec<String>,
    pub incompatible_package_ids: Vec<String>,
    #[serde(default)]
    pub map_order_warnings: Vec<MapOrderWarning>,
    #[serde(default)]
    pub dependency_hints: Vec<DependencyHint>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConvoyReadiness {
    Ready,
    #[default]
    PartiallyVerified,
    NotReady,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateRowConflict {
    pub package_id: String,
    pub display_name: String,
    /// 1-based row indices where this enabled package appears.
    pub rows: Vec<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct IdentityConflict {
    /// 1-based row index in the pack or share preview.
    pub row: usize,
    pub package_id: String,
    pub workshop_id: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareParsedItem {
    pub raw: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package_id: Option<String>,
    pub display_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workshop_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workshop_url: Option<String>,
    pub enabled: bool,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched_mod: Option<ModInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_version: Option<String>,
    #[serde(default)]
    pub version_mismatch: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_fingerprint: Option<String>,
    #[serde(default)]
    pub fingerprint_mismatch: bool,
    #[serde(default)]
    pub unverified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mp_optional: Option<bool>,
    /// Index into `ShareImportPreview::duplicate_conflicts` when this enabled row belongs to a conflict group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duplicate_conflict_group: Option<usize>,
    /// Explicit parse-time identity conflict (e.g., multiple conflicting Workshop tokens on one text line).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_conflict_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareImportPreview {
    pub detected_format: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game: Option<GameId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pack_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub game_version: Option<String>,
    pub items: Vec<ShareParsedItem>,
    #[serde(default)]
    pub convoy_readiness: ConvoyReadiness,
    #[serde(default)]
    pub unverified_count: usize,
    #[serde(default)]
    pub game_version_mismatch: bool,
    #[serde(default)]
    pub game_mismatch: bool,
    #[serde(default)]
    pub duplicate_conflicts: Vec<DuplicateRowConflict>,
    #[serde(default)]
    pub identity_conflicts: Vec<IdentityConflict>,
    #[serde(default)]
    pub is_empty_pack: bool,
    #[serde(default)]
    pub has_no_enabled_mods: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupEntry {
    pub id: String,
    pub profile_id: String,
    pub profile_name: String,
    pub created_at: String,
    pub file_path: String,
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game: Option<GameId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_sii_path: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GamePathOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docs_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_mod_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steam_workshop_dir: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    #[serde(default)]
    pub active_game: GameId,
    #[serde(default)]
    pub light_theme: bool,
    #[serde(default = "default_true")]
    pub check_updates_on_startup: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dismissed_update_version: Option<String>,
    #[serde(default)]
    pub ets2_paths: GamePathOverrides,
    #[serde(default)]
    pub ats_paths: GamePathOverrides,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ets2_docs_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_mod_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steam_workshop_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steam_userdata_dir: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ets2_launch_args: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ats_launch_args: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            active_game: GameId::default(),
            light_theme: false,
            check_updates_on_startup: true,
            dismissed_update_version: None,
            ets2_paths: GamePathOverrides::default(),
            ats_paths: GamePathOverrides::default(),
            ets2_docs_dir: None,
            local_mod_dir: None,
            steam_workshop_dir: None,
            steam_userdata_dir: None,
            ets2_launch_args: String::new(),
            ats_launch_args: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemStatus {
    pub ets2_docs_dir: Option<String>,
    pub local_mod_dir: Option<String>,
    pub steam_workshop_dir: Option<String>,
    pub steam_userdata_dir: Option<String>,
    pub ets2_version: Option<String>,
    pub ets2_running: bool,
    pub mod_count: usize,
    pub profile_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModCompatStatus {
    /// `manifest.sii` declares `compatible_versions[]` and at least one matches the detected game version.
    Compatible,
    /// `manifest.sii` declares `compatible_versions[]` and NONE match the detected game version.
    Outdated,
    /// `manifest.sii` omits `compatible_versions[]` (universal / not version-locked).
    Universal,
    /// `manifest.sii` declares `compatible_versions[]`, but `game.log.txt` has not reported a game version yet.
    GameVersionUnknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CompatCountSummary {
    pub compatible: usize,
    pub outdated: usize,
    pub universal: usize,
    pub unknown: usize,
}

impl CompatCountSummary {
    fn record(&mut self, status: ModCompatStatus) {
        match status {
            ModCompatStatus::Compatible => self.compatible += 1,
            ModCompatStatus::Outdated => self.outdated += 1,
            ModCompatStatus::Universal => self.universal += 1,
            ModCompatStatus::GameVersionUnknown => self.unknown += 1,
        }
    }
}

/// Precomputed Mod Library compatibility breakdown cached whenever mods or game version change,
/// avoiding repeated per-frame pattern parsing and vector allocations in the UI render loop.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CachedLibraryCompatCounts {
    pub all: CompatCountSummary,
    pub workshop: CompatCountSummary,
    pub local: CompatCountSummary,
}

impl CachedLibraryCompatCounts {
    pub fn compute(mods: &[ModInfo], game_version: Option<&str>) -> Self {
        let mut out = Self::default();
        for m in mods {
            let status = evaluate_mod_compatibility(&m.compatible_versions, game_version);
            out.all.record(status);
            match m.source {
                ModSource::Workshop => out.workshop.record(status),
                ModSource::Local => out.local.record(status),
            }
        }
        out
    }
}

pub fn evaluate_mod_compatibility(
    compatible_versions: &[String],
    game_version: Option<&str>,
) -> ModCompatStatus {
    if compatible_versions.is_empty() {
        return ModCompatStatus::Universal;
    }
    let Some(gv) = game_version.map(str::trim).filter(|s| !s.is_empty()) else {
        return ModCompatStatus::GameVersionUnknown;
    };
    if compatible_versions
        .iter()
        .any(|pat| crate::ets2::sii_parser::version_pattern_matches(pat, gv))
    {
        ModCompatStatus::Compatible
    } else {
        ModCompatStatus::Outdated
    }
}

pub fn format_compat_versions_summary(compatible_versions: &[String]) -> String {
    if compatible_versions.len() <= 8 {
        return compatible_versions.join(", ");
    }
    let mut sorted: Vec<&String> = compatible_versions.iter().collect();
    sorted.sort_by_key(|v| {
        v.trim()
            .trim_start_matches(['v', 'V'])
            .split('.')
            .map(|seg| {
                let digits: String = seg.chars().take_while(|c| c.is_ascii_digit()).collect();
                digits.parse::<u32>().unwrap_or(u32::MAX)
            })
            .collect::<Vec<u32>>()
    });
    let head = [sorted[0].as_str(), sorted[1].as_str()];
    let tail_start = sorted.len() - 4;
    let tail: Vec<&str> = sorted[tail_start..].iter().map(|s| s.as_str()).collect();
    format!(
        "{}, …, {} ({} versions)",
        head.join(", "),
        tail.join(", "),
        sorted.len()
    )
}

pub fn format_compat_tooltip(
    compatible_versions: &[String],
    game_version: Option<&str>,
    game_short_name: &str,
) -> String {
    let declared = format_compat_versions_summary(compatible_versions);
    match evaluate_mod_compatibility(compatible_versions, game_version) {
        ModCompatStatus::Compatible => {
            let gv = game_version.unwrap_or("unknown");
            format!("Compatible with {game_short_name} {gv} (declared: {declared}).")
        }
        ModCompatStatus::Outdated => {
            let gv = game_version.unwrap_or("unknown");
            format!(
                "May be incompatible: mod targets {declared}, but your {game_short_name} is {gv}."
            )
        }
        ModCompatStatus::Universal => {
            "No compatible_versions restriction declared (universal / any game version).".into()
        }
        ModCompatStatus::GameVersionUnknown => format!(
            "Mod declares {declared}. Launch {game_short_name} once so game.log.txt reports your version."
        ),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProfileLabelChange {
    pub package_id: String,
    pub from_display_name: String,
    pub to_display_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OutdatedApplyMod {
    pub package_id: String,
    pub display_name: String,
    pub compatible_versions: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct DeleteModResult {
    pub package_id: String,
    pub display_name: String,
    pub removed_from_packs: usize,
    pub affected_pack_ids: Vec<String>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub quarantine_dir: String,
}

#[cfg(test)]
#[derive(Debug, Clone, Default)]
pub struct DroppedInstallReport {
    pub installed: Vec<ModInfo>,
    pub already_in_mod_dir: Vec<ModInfo>,
    pub folder_collisions: Vec<(std::path::PathBuf, String)>,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyDiffResult {
    pub profile_id: String,
    pub profile_name: String,
    pub storage_type: String,
    pub ets2_running: bool,
    pub added: Vec<ProfileActiveMod>,
    pub removed: Vec<ProfileActiveMod>,
    pub reordered_count: usize,
    pub unchanged_count: usize,
    pub total_before: usize,
    pub total_after: usize,
    #[serde(default)]
    pub missing_enabled: Vec<ProfileActiveMod>,
    #[serde(default)]
    pub duplicate_enabled: Vec<DuplicateRowConflict>,
    #[serde(default)]
    pub identity_conflicts: Vec<IdentityConflict>,
    #[serde(default)]
    pub outdated_enabled: Vec<OutdatedApplyMod>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected_game_version: Option<String>,
    #[serde(default)]
    pub label_changes: Vec<ProfileLabelChange>,
    #[serde(default)]
    pub has_changes: bool,
    #[serde(default)]
    pub recovery_warnings: Vec<String>,
    #[serde(default)]
    pub profile_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareExportResult {
    pub share_code: String,
    pub text_list: String,
    pub text_list_with_links: String,
    pub json: String,
    #[serde(default)]
    pub server_packages_sii: String,
    #[serde(default)]
    pub server_packages_summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyProfileResult {
    pub applied: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup: Option<BackupEntry>,
    pub active_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrashLogEntry {
    pub line_number: usize,
    pub level: String,
    pub text: String,
    pub matched_package_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuspectMod {
    pub package_id: String,
    pub display_name: String,
    pub error_count: usize,
    pub warning_count: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrashFileSummary {
    pub timestamp: Option<String>,
    pub exception_code: Option<String>,
    pub exception_address: Option<String>,
    pub fault_module: Option<String>,
    pub mod_references: Vec<String>,
    pub excerpt: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClearCrashLogMode {
    CrashFileOnly,
    AllLogs,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClearCrashLogResult {
    pub removed_log: bool,
    pub removed_crash: bool,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrashLogReport {
    pub log_exists: bool,
    pub crash_file_exists: bool,
    pub error_count: usize,
    pub warning_count: usize,
    pub suspects: Vec<SuspectMod>,
    pub entries: Vec<CrashLogEntry>,
    #[serde(default)]
    pub crash_summary: Option<CrashFileSummary>,
}
