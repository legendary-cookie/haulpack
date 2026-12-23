#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ets2;
mod store;
mod types;
mod ui;

use std::path::PathBuf;

use eframe::egui;

use crate::ets2::engine::Engine;
use crate::ui::app::HaulPackApp;

#[cfg(windows)]
fn acquire_single_instance_mutex() -> bool {
    extern "system" {
        fn CreateMutexW(
            lp_mutex_attributes: *const std::ffi::c_void,
            b_initial_owner: i32,
            lp_name: *const u16,
        ) -> *mut std::ffi::c_void;
        fn GetLastError() -> u32;
    }
    const ERROR_ALREADY_EXISTS: u32 = 183;
    let name: Vec<u16> = "Global\\HaulPack_SingleInstance_Mutex\0"
        .encode_utf16()
        .collect();
    unsafe {
        let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        if handle.is_null() {
            return true;
        }
        GetLastError() != ERROR_ALREADY_EXISTS
    }
}

fn load_app_icon() -> Option<egui::IconData> {
    let img = image::load_from_memory(include_bytes!("../assets/icon.png")).ok()?;
    let rgba = img.to_rgba8();
    Some(egui::IconData {
        rgba: rgba.clone().into_raw(),
        width: rgba.width(),
        height: rgba.height(),
    })
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();

    if args.iter().any(|a| a == "--smoke-test")
        || std::env::var("HAULPACK_SMOKE_TEST").as_deref() == Ok("1")
    {
        let engine = Engine::new();
        let status = engine.status();
        let profiles = engine.profiles();
        println!(
            "NATIVE_SMOKE_OK mods={} profiles={} version={:?}",
            status.mod_count,
            profiles.len(),
            status.ets2_version
        );
        return Ok(());
    }

    let mut screenshot_out: Option<PathBuf> =
        std::env::var_os("HAULPACK_GUI_SCREENSHOT").map(PathBuf::from);
    let mut initial_tab = crate::ui::app::ActiveTab::Pack;
    let mut auto_import_first = false;
    for i in 0..args.len() {
        if args[i] == "--gui-screenshot" {
            if let Some(p) = args.get(i + 1) {
                screenshot_out = Some(PathBuf::from(p));
            }
        } else if args[i] == "--initial-tab" {
            if let Some(t) = args.get(i + 1) {
                initial_tab = match t.as_str() {
                    "library" => crate::ui::app::ActiveTab::Library,
                    "profiles" => crate::ui::app::ActiveTab::Profiles,
                    "crashlog" => crate::ui::app::ActiveTab::CrashLog,
                    "settings" => crate::ui::app::ActiveTab::Settings,
                    _ => crate::ui::app::ActiveTab::Pack,
                };
            }
        } else if args[i] == "--auto-import-first" {
            auto_import_first = true;
        }
    }

    #[cfg(windows)]
    if screenshot_out.is_none() && !acquire_single_instance_mutex() {
        return Ok(());
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1280.0, 820.0])
        .with_min_inner_size([960.0, 620.0])
        .with_title("HaulPack — ETS2 Modpack & Load Order Manager");

    if let Some(icon) = load_app_icon() {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "HaulPack",
        options,
        Box::new(move |cc| {
            Ok(Box::new(HaulPackApp::new(
                cc,
                screenshot_out,
                initial_tab,
                auto_import_first,
            )))
        }),
    )
}
