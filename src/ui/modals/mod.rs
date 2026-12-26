mod apply_modal;
mod conflict_modal;
mod library_modals;
mod paste_modal;
mod share_modal;

pub use apply_modal::render_apply_modal;
#[allow(unused_imports)]
pub use conflict_modal::compute_line_diff_detailed;
pub use conflict_modal::render_conflict_modal;
pub use library_modals::{
    render_add_mods_modal, render_compare_merge_modal, render_delete_mod_modal,
    render_downloads_modal, render_folder_overwrite_modal, render_mod_details_modal,
};
pub use paste_modal::render_paste_modal;
pub use share_modal::render_share_modal;

use std::path::PathBuf;

use crate::ets2::server_packages::ServerExportValidation;
use crate::types::{
    ApplyDiffResult, GameId, ModInfo, Modpack, ModpackItem, ShareExportResult, ShareImportPreview,
};
use crate::ui::views::SourceFilterTab;

pub(crate) const MAX_INLINE_DIFF_LINES_PER_SIDE: usize = 4_000;
pub(crate) const MAX_EXACT_LCS_CELLS: usize = 250_000;
pub(crate) const DIFF_PAGE_SIZE: usize = 200;

#[derive(Default)]
pub struct ShareModalState {
    pub open: bool,
    pub tab: ShareTab,
    pub include_links: bool,
    pub export_data: Option<ShareExportResult>,
    pub pack: Option<Modpack>,
    pub pack_name: String,
    pub hashing_progress: Option<(usize, usize)>,
    pub server_export_dir: Option<PathBuf>,
    pub server_validation: Option<ServerExportValidation>,
    pub packaging_server_bundle: bool,
}

#[derive(Default, PartialEq, Eq, Clone, Copy)]
pub enum ShareTab {
    #[default]
    Code,
    Text,
    Json,
    ConvoyServer,
}

#[derive(Default)]
pub struct ArchiveBrowserState {
    pub open: bool,
    pub loaded_for: Option<String>,
    pub filter: String,
    pub selected_path: Option<String>,
    pub preview_text: Option<String>,
    pub preview_error: Option<String>,
    pub preview_truncated: bool,
    pub preview_bytes_read: usize,
    pub preview_total_bytes: Option<u64>,
    pub preview_byte_limit: usize,
}

#[derive(Debug, Clone, Default)]
pub struct LineDiffResult {
    pub rows: Vec<(char, String)>,
    pub changed_rows: usize,
    pub compared_overridden_lines: usize,
    pub total_overridden_lines: usize,
    pub omitted_overridden_lines: usize,
    pub compared_winner_lines: usize,
    pub total_winner_lines: usize,
    pub omitted_winner_lines: usize,
    pub truncated: bool,
    pub omitted_tail_differs: bool,
    pub line_ending_only_diff: bool,
}

#[derive(Default, Clone)]
pub struct ConflictDiffState {
    pub file_path: String,
    pub winner_package_id: String,
    pub overridden_package_id: String,
    pub winner_name: String,
    pub overridden_name: String,
    pub diff: LineDiffResult,
    pub winner_read_truncated: bool,
    pub winner_bytes_read: usize,
    pub winner_total_bytes: Option<u64>,
    pub overridden_read_truncated: bool,
    pub overridden_bytes_read: usize,
    pub overridden_total_bytes: Option<u64>,
    pub byte_limit: usize,
    pub binary_encoding_diff: bool,
    pub page: usize,
    pub changes_only: bool,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct CompareMergeModalState {
    pub open: bool,
    pub other_pack_id: Option<String>,
}

#[derive(Default, PartialEq, Eq, Clone, Copy)]
pub enum PasteMode {
    #[default]
    New,
    Replace,
    Reorder,
}

#[derive(Default)]
pub struct PasteModalState {
    pub open: bool,
    pub input: String,
    pub last_parsed_input: String,
    pub preview: Option<ShareImportPreview>,
    pub parse_error: Option<String>,
    pub mode: PasteMode,
    pub new_name: String,
    pub fetching_collection: bool,
    pub verifying_progress: Option<(usize, usize)>,
}

#[derive(Default)]
pub struct ApplyModalState {
    pub open: bool,
    pub profile_id: String,
    pub pack_id: String,
    pub game: GameId,
    pub pack_snapshot: Option<Modpack>,
    pub diff: Option<ApplyDiffResult>,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct AddModsModalState {
    pub open: bool,
    pub query: String,
    pub source_filter: SourceFilterTab,
}

#[derive(Default)]
pub struct DeleteModModalState {
    pub open: bool,
    pub package_id: String,
    pub display_name: String,
    pub file_path: String,
    pub size_bytes: u64,
    pub is_dir: bool,
    pub referenced_packs: Vec<(String, String)>,
    pub remove_from_packs: bool,
    pub game_running: bool,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct FolderOverwriteModalState {
    pub open: bool,
    pub collisions: Vec<(PathBuf, String)>,
    pub add_to_active_pack: bool,
}

pub enum ModalAction {
    Notify(String, bool),
    ImportNewPack {
        name: String,
        items: Vec<ModpackItem>,
        game_version: Option<String>,
    },
    ReplaceActivePack(Vec<ModpackItem>),
    ReorderActivePack(Vec<String>),
    ApplyConfirmed {
        profile_id: String,
        pack_id: String,
    },
    AddModToPack(Box<ModInfo>),
    RemoveModFromPack(String),
    InstallLocalMods,
    FixSuggestedOrder,
    SaveModNote {
        package_id: String,
        note: String,
    },
    InstallDownload(usize),
    InstallAllDownloads,
    FetchWorkshopCollection(String),
    SwitchGame(GameId),
    CancelShareHashing,
    ForceFullVerifyShare,
    CancelPasteVerify,
    ForceFullVerifyPaste,
    RecheckServerExport(Option<PathBuf>),
    PackageServerBundle,
    OpenExternalConflictDiff {
        file_path: String,
        winner_package_id: String,
        overridden_package_id: String,
    },
    RecheckApplyStatus,
    RequestDeleteMod(String),
    ConfirmDeleteMod {
        package_id: String,
        remove_from_packs: bool,
    },
    RecheckDeleteModStatus,
    OpenTrashFolder,
    ConfirmFolderOverwrite {
        paths: Vec<PathBuf>,
        add_to_active_pack: bool,
    },
    MergeMissingBottom(Vec<ModpackItem>),
    PrependAsTopLayer(Vec<ModpackItem>),
}
