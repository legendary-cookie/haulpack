use eframe::egui::{self, CornerRadius, Margin, RichText, Stroke};

use crate::ets2::downloads::{DownloadCandidate, DownloadKind};
use crate::ets2::mod_sources::{
    build_scs_forum_search_url, build_workshop_search_url, curated_mod_sources,
};
use crate::types::GameId;
use crate::ui::icons::Icon;
use crate::ui::theme::{
    card_frame, danger_button, icon_action_button, palette, pill_badge, primary_button,
    quiet_badge, secondary_button, ActionVariant,
};

#[derive(Default)]
pub struct GetModsState {
    pub search_query: String,
    pub direct_url: String,
    pub direct_error: Option<String>,
    pub downloading_url: bool,
    pub cancelling: bool,
    pub committing: bool,
    pub download_bytes: u64,
    pub download_total: u64,
    pub collision_url: Option<String>,
    pub collision_files: Vec<String>,
}

pub enum GetModsAction {
    OpenExternalUrl(String),
    DownloadDirectUrl { url: String, allow_overwrite: bool },
    CancelDirectDownload,
    InstallDownload(usize),
    InstallAllDownloads,
    RescanDownloads,
    InstallLocalFiles,
    InstallModFolder,
    OpenModsFolder,
    OpenTrashFolder,
}

pub fn render_get_mods_view(
    ui: &mut egui::Ui,
    state: &mut GetModsState,
    game: GameId,
    downloads: &[DownloadCandidate],
    scanning_downloads: bool,
    local_installing: bool,
) -> Option<GetModsAction> {
    let p = palette(ui.ctx());
    let game_short = game.short_name();
    let mut action: Option<GetModsAction> = None;

    ui.horizontal(|ui| {
        ui.label(p.display("Get Mods", 24.0, p.text_primary));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if icon_action_button(ui, Icon::Trash, "Mod Trash", ActionVariant::Secondary, true)
                .on_hover_text("Open recoverable Mod Trash folder (.haulpack_trash)")
                .clicked()
            {
                action = Some(GetModsAction::OpenTrashFolder);
            }
            if icon_action_button(
                ui,
                Icon::Folder,
                "Mod Folder",
                ActionVariant::Secondary,
                true,
            )
            .clicked()
            {
                action = Some(GetModsAction::OpenModsFolder);
            }
            if icon_action_button(
                ui,
                Icon::Folder,
                "Install Folder...",
                ActionVariant::Secondary,
                !local_installing,
            )
            .on_hover_text("Pick an unpacked SCS mod folder to install")
            .clicked()
            {
                action = Some(GetModsAction::InstallModFolder);
            }
            if icon_action_button(
                ui,
                Icon::Plus,
                "Install Files...",
                ActionVariant::Primary,
                !local_installing,
            )
            .clicked()
            {
                action = Some(GetModsAction::InstallLocalFiles);
            }
        });
    });
    ui.label(
        RichText::new(format!(
            "Browse trusted {game_short} mod hubs, install from direct HTTPS archive links, or drop files anywhere onto this window."
        ))
        .size(12.0)
        .color(p.text_muted),
    );

    ui.add_space(6.0);

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // 1. Quick Search across Official Hubs
            card_frame(ui.ctx()).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(p.semibold(
                    format!("Quick Search {game_short} Mods"),
                    14.0,
                    p.text_primary,
                ));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut state.search_query)
                            .hint_text("Search e.g. ProMods, Scania, realistic traffic, sound...")
                            .desired_width((ui.available_width() - 320.0).max(200.0)),
                    );
                    let enter_pressed =
                        resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui
                        .add(primary_button(ui.ctx(), "Search Steam Workshop"))
                        .clicked()
                        || enter_pressed
                    {
                        let url = build_workshop_search_url(game, &state.search_query);
                        action = Some(GetModsAction::OpenExternalUrl(url));
                    }
                    if ui
                        .add(secondary_button(ui.ctx(), "Search SCS Forums"))
                        .clicked()
                    {
                        let url = build_scs_forum_search_url(game, &state.search_query);
                        action = Some(GetModsAction::OpenExternalUrl(url));
                    }
                });
            });

            ui.add_space(8.0);

            // 2. Curated Trusted Mod Sources
            ui.label(p.semibold(
                format!("Trusted {game_short} Mod Websites"),
                14.5,
                p.text_primary,
            ));
            ui.label(
                RichText::new(
                    "Download in your browser from any trusted hub below — ALL TS Mod Manager automatically watches your Downloads folder and offers 1-click installation.",
                )
                .size(11.5)
                .color(p.text_muted),
            );
            ui.add_space(4.0);

            let sources = curated_mod_sources(game);
            let col_count = if ui.available_width() >= 960.0 { 3 } else { 2 };
            for chunk in sources.chunks(col_count) {
                ui.columns(col_count, |cols| {
                    for (col_idx, site) in chunk.iter().enumerate() {
                        card_frame(cols[col_idx].ctx()).show(&mut cols[col_idx], |ui| {
                            ui.set_min_height(132.0);
                            ui.vertical(|ui| {
                                ui.set_min_height(92.0);
                                ui.horizontal(|ui| {
                                    ui.label(p.semibold(site.name, 13.5, p.text_primary));
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            pill_badge(
                                                ui,
                                                site.badge,
                                                p.accent,
                                                p.accent_dim,
                                                p.accent_border,
                                            );
                                        },
                                    );
                                });
                                ui.add_space(4.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(site.description)
                                            .size(11.5)
                                            .color(p.text_secondary),
                                    )
                                    .wrap(),
                                );
                            });
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                quiet_badge(ui, site.note);
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if icon_action_button(
                                            ui,
                                            Icon::ExternalLink,
                                            "Open Site",
                                            ActionVariant::Secondary,
                                            true,
                                        )
                                        .clicked()
                                        {
                                            action = Some(GetModsAction::OpenExternalUrl(
                                                site.url.to_string(),
                                            ));
                                        }
                                    },
                                );
                            });
                        });
                    }
                });
                ui.add_space(4.0);
            }

            ui.add_space(8.0);

            // 3. Direct HTTPS Mod Archive Download
            card_frame(ui.ctx()).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(p.semibold(
                        "Direct Download from HTTPS Archive URL",
                        14.0,
                        p.text_primary,
                    ));
                    quiet_badge(ui, ".scs · .zip · .7z · .rar");
                });
                ui.label(
                    RichText::new(
                        "Paste a direct file URL (such as a GitHub Release asset). Sites with logins, timers, or CAPTCHAs should be opened in your browser instead.",
                    )
                    .size(11.5)
                    .color(p.text_muted),
                );
                ui.add_space(5.0);

                ui.horizontal(|ui| {
                    let enabled = !state.downloading_url && !local_installing;
                    let url_resp = ui.add_enabled(
                        enabled,
                        egui::TextEdit::singleline(&mut state.direct_url)
                            .hint_text("https://github.com/author/mod/releases/download/v1.0/my_mod.scs")
                            .desired_width((ui.available_width() - 175.0).max(200.0)),
                    );
                    if url_resp.changed() {
                        state.collision_url = None;
                        state.collision_files.clear();
                    }
                    if state.downloading_url {
                        let (btn_lbl, can_cancel) = if state.committing {
                            ("Finishing...", false)
                        } else if state.cancelling {
                            ("Cancelling...", false)
                        } else {
                            ("Cancel", true)
                        };
                        if ui
                            .add_enabled(can_cancel, danger_button(ui.ctx(), btn_lbl))
                            .clicked()
                        {
                            action = Some(GetModsAction::CancelDirectDownload);
                        }
                    } else {
                        let can_submit = !state.direct_url.trim().is_empty() && !local_installing;
                        if ui
                            .add_enabled(
                                can_submit,
                                primary_button(ui.ctx(), "Download & Install"),
                            )
                            .clicked()
                        {
                            state.direct_error = None;
                            state.collision_url = None;
                            state.collision_files.clear();
                            action = Some(GetModsAction::DownloadDirectUrl {
                                url: state.direct_url.trim().to_string(),
                                allow_overwrite: false,
                            });
                        }
                    }
                });

                if state.downloading_url {
                    ui.add_space(4.0);
                    let dl_mb = state.download_bytes as f64 / (1024.0 * 1024.0);
                    let progress_txt = if state.committing {
                        "Finalizing verified mod files into your mod folder...".to_string()
                    } else if state.cancelling {
                        "Cancelling download and cleaning up temporary files...".to_string()
                    } else if state.download_total > 0 {
                        let tot_mb = state.download_total as f64 / (1024.0 * 1024.0);
                        let pct = ((state.download_bytes as f64 / state.download_total as f64)
                            * 100.0)
                            .min(100.0);
                        format!("Downloading mod archive... {dl_mb:.1} MB / {tot_mb:.1} MB ({pct:.0}%)")
                    } else {
                        format!("Downloading mod archive... {dl_mb:.1} MB")
                    };
                    ui.label(p.semibold(progress_txt, 12.0, p.accent));
                }

                if !state.downloading_url && !state.collision_files.is_empty() {
                    if let Some(col_url) = state.collision_url.clone() {
                        ui.add_space(5.0);
                        egui::Frame::NONE
                            .fill(p.accent_dim)
                            .stroke(Stroke::new(1.0_f32, p.accent_border))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::same(8))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.add(
                                    egui::Label::new(p.semibold(
                                        format!(
                                            "Overwrite confirmation required: remote archive targets existing mod(s): {}.",
                                            state.collision_files.join(", ")
                                        ),
                                        12.0,
                                        p.accent,
                                    ))
                                    .wrap(),
                                );
                                ui.add_space(5.0);
                                ui.horizontal(|ui| {
                                    if ui
                                        .add_enabled(
                                            !local_installing,
                                            danger_button(ui.ctx(), "Overwrite & Install Anyway"),
                                        )
                                        .clicked()
                                    {
                                        state.direct_error = None;
                                        state.collision_url = None;
                                        state.collision_files.clear();
                                        action = Some(GetModsAction::DownloadDirectUrl {
                                            url: col_url,
                                            allow_overwrite: true,
                                        });
                                    }
                                    if ui.add(secondary_button(ui.ctx(), "Dismiss")).clicked() {
                                        state.collision_url = None;
                                        state.collision_files.clear();
                                        state.direct_error = None;
                                    }
                                });
                            });
                    }
                }

                if let Some(ref err) = state.direct_error {
                    ui.add_space(4.0);
                    egui::Frame::NONE
                        .fill(p.crimson_dim)
                        .stroke(Stroke::new(1.0_f32, p.crimson_border))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.add(
                                egui::Label::new(
                                    RichText::new(err).size(11.5).color(p.crimson),
                                )
                                .wrap(),
                            );
                        });
                }
            });

            ui.add_space(8.0);

            // 4. Auto-Watched Downloads Folder Panel
            card_frame(ui.ctx()).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(p.semibold(
                        format!("Ready in Downloads Folder ({})", downloads.len()),
                        14.0,
                        p.text_primary,
                    ));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if !scanning_downloads
                            && !downloads.is_empty()
                            && ui
                                .add_enabled(
                                    !local_installing && !state.downloading_url,
                                    primary_button(ui.ctx(), "Install All"),
                                )
                                .clicked()
                        {
                            action = Some(GetModsAction::InstallAllDownloads);
                        }
                        if icon_action_button(
                            ui,
                            Icon::Refresh,
                            "Rescan Downloads",
                            ActionVariant::Secondary,
                            !scanning_downloads,
                        )
                        .clicked()
                        {
                            action = Some(GetModsAction::RescanDownloads);
                        }
                    });
                });
                ui.add_space(4.0);

                if scanning_downloads {
                    ui.label(p.semibold("Scanning Downloads folder...", 12.0, p.accent));
                } else if downloads.is_empty() {
                    ui.label(
                        RichText::new(
                            "No .scs, .zip, .7z, or .rar mod archives detected in your Downloads folder right now. Download a mod in your browser or drag files directly onto this window.",
                        )
                        .size(12.0)
                        .color(p.text_muted),
                    );
                } else {
                    ui.spacing_mut().item_spacing.y = 5.0;
                    for (idx, d) in downloads.iter().enumerate() {
                        egui::Frame::NONE
                            .fill(p.inset)
                            .stroke(Stroke::new(1.0_f32, p.border_subtle))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::symmetric(10, 7))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.label(p.semibold(&d.file_name, 13.0, p.text_primary));
                                        ui.horizontal(|ui| {
                                            quiet_badge(
                                                ui,
                                                &format!(
                                                    "{:.1} MB",
                                                    d.size_bytes as f64 / (1024.0 * 1024.0)
                                                ),
                                            );
                                            match &d.kind {
                                                DownloadKind::ZipWithScs(inner) => {
                                                    quiet_badge(
                                                        ui,
                                                        &format!("Unpacks {} .scs", inner.len()),
                                                    );
                                                }
                                                DownloadKind::ArchiveWithScs(inner) => {
                                                    quiet_badge(
                                                        ui,
                                                        &format!(
                                                            "Unpacks {} .scs (.7z/.rar)",
                                                            inner.len()
                                                        ),
                                                    );
                                                }
                                                DownloadKind::ModFolder => {
                                                    quiet_badge(ui, "Unpacked Folder");
                                                }
                                                _ => {}
                                            }
                                            if !d.existing_package_ids.is_empty() {
                                                pill_badge(
                                                    ui,
                                                    "Update in-place",
                                                    p.emerald,
                                                    p.emerald_dim,
                                                    p.emerald_border,
                                                );
                                            } else {
                                                pill_badge(
                                                    ui,
                                                    "New",
                                                    p.accent,
                                                    p.accent_dim,
                                                    p.accent_border,
                                                );
                                            }
                                        });
                                    });
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            let lbl = if !d.existing_package_ids.is_empty() {
                                                "Update"
                                            } else {
                                                "Install"
                                            };
                                            if ui
                                                .add_enabled(
                                                    !local_installing && !state.downloading_url,
                                                    primary_button(ui.ctx(), lbl),
                                                )
                                                .clicked()
                                            {
                                                action = Some(GetModsAction::InstallDownload(idx));
                                            }
                                        },
                                    );
                                });
                            });
                    }
                }
            });
        });

    action
}
