use eframe::egui::{self, CornerRadius, Margin, RichText, Stroke};

use crate::ui::modals::{ModalAction, ShareModalState, ShareTab};
use crate::ui::theme::{
    emerald_button, modal_backdrop, palette, pill_badge, primary_button, quiet_badge,
    secondary_button, segmented_control,
};

pub fn render_share_modal(ctx: &egui::Context, state: &mut ShareModalState) -> Option<ModalAction> {
    if !state.open {
        return None;
    }
    let p = palette(ctx);
    modal_backdrop(ctx);
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.open = false;
        return None;
    }
    let mut action: Option<ModalAction> = None;
    let mut keep_open = state.open;

    egui::Window::new(format!("Share Load Order · {}", state.pack_name))
        .order(egui::Order::Foreground)
        .open(&mut keep_open)
        .collapsible(false)
        .resizable(true)
        .default_width(740.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                segmented_control(
                    ui,
                    &mut state.tab,
                    &[
                        (ShareTab::Code, "Share Code"),
                        (ShareTab::Text, "Discord / Reddit"),
                        (ShareTab::Json, ".haulpack.json"),
                        (ShareTab::ConvoyServer, "Server Mod List Preview"),
                    ],
                    false,
                );

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if state.hashing_progress.is_none()
                        && ui
                            .add(secondary_button(ctx, "Force Full Verification"))
                            .on_hover_text(
                                "Ignore SHA-256 disk cache and re-hash every enabled mod directly from disk",
                            )
                            .clicked()
                    {
                        action = Some(ModalAction::ForceFullVerifyShare);
                    }
                    if state.tab == ShareTab::Text {
                        ui.checkbox(&mut state.include_links, "Include Workshop URLs");
                    }
                });
            });

            if let Some((done, total)) = state.hashing_progress {
                egui::Frame::NONE
                    .fill(p.accent_dim)
                    .stroke(Stroke::new(1.0_f32, p.accent_border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(p.semibold(
                                format!(
                                    "Computing full SHA-256 Convoy fingerprints ({done}/{total})..."
                                ),
                                12.0,
                                p.accent,
                            ));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.add(secondary_button(ctx, "Cancel")).clicked() {
                                        action = Some(ModalAction::CancelShareHashing);
                                    }
                                },
                            );
                        });
                    });
            }

            let mut display_text = match &state.export_data {
                None => "Generating...".to_string(),
                Some(d) => match state.tab {
                    ShareTab::Code => d.share_code.clone(),
                    ShareTab::Text => {
                        if state.include_links {
                            d.text_list_with_links.clone()
                        } else {
                            d.text_list.clone()
                        }
                    }
                    ShareTab::Json => d.json.clone(),
                    ShareTab::ConvoyServer => d.server_packages_sii.clone(),
                },
            };

            let server_preview_blocked = state.tab == ShareTab::ConvoyServer
                && state
                    .export_data
                    .as_ref()
                    .map(|d| d.server_packages_sii.is_empty())
                    .unwrap_or(false);

            if state.tab == ShareTab::ConvoyServer {
                if let Some(ref d) = state.export_data {
                    if !d.server_packages_summary.is_empty() {
                        let is_warn = d.server_packages_summary.contains("WARNING");
                        pill_badge(
                            ui,
                            &d.server_packages_summary,
                            if is_warn { p.crimson } else { p.emerald },
                            if is_warn {
                                p.crimson_dim
                            } else {
                                p.emerald_dim
                            },
                            if is_warn {
                                p.crimson_border
                            } else {
                                p.emerald_border
                            },
                        );
                    }
                }

                // Official SCS Dedicated Server guidance + validator/packager
                egui::Frame::NONE
                    .fill(p.surface_alt)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.label(p.semibold(
                            "SCS Dedicated Server Workflow (export_server_packages)",
                            12.5,
                            p.text_primary,
                        ));
                        ui.label(
                            RichText::new(
                                "SCS Dedicated Server requires BOTH game-generated files: server_packages.sii (map, DLCs, mods) and server_packages.dat (compiled map data). The mod list below is a planning preview only.",
                            )
                            .size(11.5)
                            .color(p.text_secondary),
                        );
                        ui.label(
                            RichText::new(
                                "1. Enable console (g_developer \"1\" & g_console \"1\" in Settings -> config.cfg Guard).  2. Apply this pack, launch game, and load into the driving world.  3. Press ~ and run: export_server_packages.  4. Validate & package both files below.",
                            )
                            .size(11.0)
                            .color(p.text_muted),
                        );

                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            let dir_lbl = state
                                .server_export_dir
                                .as_ref()
                                .map(|d| d.to_string_lossy().into_owned())
                                .unwrap_or_else(|| "No game documents folder detected".into());
                            ui.label(
                                RichText::new(format!("Export Folder: {dir_lbl}"))
                                    .monospace()
                                    .size(10.5)
                                    .color(p.text_muted),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let can_pkg = state
                                        .server_validation
                                        .as_ref()
                                        .map(|v| v.can_package())
                                        .unwrap_or(false);
                                    let pkg_btn_label = if state.packaging_server_bundle {
                                        "Packaging..."
                                    } else {
                                        "Package Server Bundle (.zip)"
                                    };
                                    if ui
                                        .add_enabled(
                                            can_pkg && !state.packaging_server_bundle,
                                            emerald_button(ctx, pkg_btn_label),
                                        )
                                        .clicked()
                                    {
                                        action = Some(ModalAction::PackageServerBundle);
                                    }
                                    if ui.add(secondary_button(ctx, "Browse Folder")).clicked() {
                                        if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                                            action =
                                                Some(ModalAction::RecheckServerExport(Some(dir)));
                                        }
                                    }
                                    if ui.add(secondary_button(ctx, "Re-check Export")).clicked() {
                                        action = Some(ModalAction::RecheckServerExport(
                                            state.server_export_dir.clone(),
                                        ));
                                    }
                                },
                            );
                        });

                        if let Some(ref val) = state.server_validation {
                            ui.add_space(3.0);
                            ui.horizontal_wrapped(|ui| {
                                if val.sii_exists {
                                    pill_badge(
                                        ui,
                                        &format!("server_packages.sii ({} B)", val.sii_size_bytes),
                                        p.emerald,
                                        p.emerald_dim,
                                        p.emerald_border,
                                    );
                                } else {
                                    pill_badge(
                                        ui,
                                        "server_packages.sii MISSING",
                                        p.crimson,
                                        p.crimson_dim,
                                        p.crimson_border,
                                    );
                                }
                                if val.dat_exists && val.dat_size_bytes > 0 {
                                    pill_badge(
                                        ui,
                                        &format!("server_packages.dat ({} B)", val.dat_size_bytes),
                                        p.emerald,
                                        p.emerald_dim,
                                        p.emerald_border,
                                    );
                                } else {
                                    pill_badge(
                                        ui,
                                        if val.dat_exists {
                                            "server_packages.dat EMPTY"
                                        } else {
                                            "server_packages.dat MISSING"
                                        },
                                        p.crimson,
                                        p.crimson_dim,
                                        p.crimson_border,
                                    );
                                }
                                if let Some(ref map) = val.map_name {
                                    quiet_badge(ui, &format!("Map: {map}"));
                                }
                                if !val.essential_dlcs.is_empty()
                                    || !val.non_essential_dlcs.is_empty()
                                {
                                    quiet_badge(
                                        ui,
                                        &format!(
                                            "DLCs: {} essential / {} optional",
                                            val.essential_dlcs.len(),
                                            val.non_essential_dlcs.len()
                                        ),
                                    );
                                } else if !val.dlc_packages.is_empty() {
                                    quiet_badge(ui, &format!("{} DLCs", val.dlc_packages.len()));
                                }
                                if val.can_package() {
                                    pill_badge(
                                        ui,
                                        "SII Verified · DAT Paired",
                                        p.emerald,
                                        p.emerald_dim,
                                        p.emerald_border,
                                    );
                                }
                            });
                            if val.can_package() && !val.dat_verification_note.is_empty() {
                                ui.label(
                                    RichText::new(&val.dat_verification_note)
                                        .size(10.5)
                                        .color(p.text_muted),
                                );
                            }
                            for err in &val.errors {
                                ui.label(
                                    RichText::new(format!("• {err}")).size(11.0).color(p.crimson),
                                );
                            }
                            if !val.missing_from_export.is_empty() {
                                let sample: Vec<&str> = val
                                    .missing_from_export
                                    .iter()
                                    .take(5)
                                    .map(String::as_str)
                                    .collect();
                                ui.label(
                                    RichText::new(format!(
                                        "  Missing from export: {}",
                                        sample.join(", ")
                                    ))
                                    .monospace()
                                    .size(10.5)
                                    .color(p.text_muted),
                                );
                            }
                            if !val.extra_in_export.is_empty() {
                                let sample: Vec<&str> = val
                                    .extra_in_export
                                    .iter()
                                    .take(5)
                                    .map(String::as_str)
                                    .collect();
                                ui.label(
                                    RichText::new(format!(
                                        "  Extra in export: {}",
                                        sample.join(", ")
                                    ))
                                    .monospace()
                                    .size(10.5)
                                    .color(p.text_muted),
                                );
                            }
                            if val.order_mismatch {
                                ui.label(
                                    RichText::new(
                                        "  Mod set matches, but load order differs from active pack.",
                                    )
                                    .size(10.5)
                                    .color(p.text_muted),
                                );
                            }
                            for warn in &val.warnings {
                                ui.label(RichText::new(format!("• {warn}")).size(11.0).color(p.accent));
                            }
                        }
                    });

                if server_preview_blocked {
                    egui::Frame::NONE
                        .fill(p.crimson_dim)
                        .stroke(Stroke::new(1.0_f32, p.crimson_border))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(9))
                        .show(ui, |ui| {
                            ui.label(p.semibold(
                                "Blocked: Convoy dedicated servers support at most 100 active mods. Reduce active mods to 100 or fewer before previewing or exporting.",
                                12.0,
                                p.crimson,
                            ));
                        });
                }
            }

            if !server_preview_blocked {
                egui::ScrollArea::vertical()
                    .max_height(if state.tab == ShareTab::ConvoyServer {
                        150.0
                    } else {
                        240.0
                    })
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut display_text)
                                .font(egui::TextStyle::Monospace)
                                .desired_width(f32::INFINITY)
                                .desired_rows(if state.tab == ShareTab::ConvoyServer { 6 } else { 10 }),
                        );
                    });
            }

            ui.horizontal(|ui| {
                let footer_note = if state.tab == ShareTab::ConvoyServer {
                    "Planning preview only — use Package Server Bundle (.zip) for real game-exported server files."
                } else {
                    "Top (#01) = highest priority. Friends can paste this into ALL TS Mod Manager."
                };
                ui.label(RichText::new(footer_note).size(11.5).color(p.text_muted));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let has_export = state.export_data.is_some() && !display_text.is_empty();
                    if ui
                        .add_enabled(has_export, primary_button(ctx, "Copy to Clipboard"))
                        .clicked()
                    {
                        match arboard::Clipboard::new() {
                            Ok(mut cb) => match cb.set_text(display_text.clone()) {
                                Ok(()) => {
                                    action = Some(ModalAction::Notify(
                                        "Copied load order to clipboard".into(),
                                        false,
                                    ));
                                }
                                Err(e) => {
                                    action = Some(ModalAction::Notify(
                                        format!("Clipboard copy failed: {e}"),
                                        true,
                                    ));
                                }
                            },
                            Err(e) => {
                                action = Some(ModalAction::Notify(
                                    format!("Clipboard unavailable: {e}"),
                                    true,
                                ));
                            }
                        }
                    }
                    if state.tab == ShareTab::ConvoyServer
                        && ui
                            .add_enabled(has_export, secondary_button(ctx, "Save Preview (.txt)"))
                            .clicked()
                    {
                        let slug: String = state
                            .pack_name
                            .to_lowercase()
                            .chars()
                            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                            .collect();
                        if let Some(path) = rfd::FileDialog::new()
                            .set_file_name(format!("{slug}-server-mod-list-preview.txt"))
                            .add_filter("Text Preview", &["txt"])
                            .save_file()
                        {
                            if let Err(e) =
                                crate::ets2::server_packages::write_safe_preview_file(
                                    &path,
                                    &display_text,
                                )
                            {
                                action = Some(ModalAction::Notify(e, true));
                            } else {
                                action = Some(ModalAction::Notify(
                                    "Saved server mod list preview (.txt)".into(),
                                    false,
                                ));
                            }
                        }
                    }
                    if state.tab == ShareTab::Json
                        && ui
                            .add_enabled(has_export, secondary_button(ctx, "Save .json"))
                            .clicked()
                    {
                        let slug: String = state
                            .pack_name
                            .to_lowercase()
                            .chars()
                            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                            .collect();
                        if let Some(path) = rfd::FileDialog::new()
                            .set_file_name(format!("{slug}.haulpack.json"))
                            .add_filter("ALL TS Mod Manager JSON", &["json"])
                            .save_file()
                        {
                            if let Err(e) = std::fs::write(&path, &display_text) {
                                action = Some(ModalAction::Notify(e.to_string(), true));
                            } else {
                                action =
                                    Some(ModalAction::Notify("Saved .haulpack.json".into(), false));
                            }
                        }
                    }
                });
            });
        });

    state.open = keep_open;
    action
}
