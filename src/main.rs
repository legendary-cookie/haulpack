#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod diagnostics;
mod ets2;
mod store;
mod types;
mod ui;

use std::path::PathBuf;

use eframe::egui;

use crate::ets2::engine::Engine;
use crate::ui::app::HaulPackApp;

#[cfg(any(windows, test))]
pub(crate) fn is_app_executable_name(file_name: &str) -> bool {
    let lower = file_name.trim().to_ascii_lowercase();
    let Some(stem) = lower.strip_suffix(".exe") else {
        return false;
    };
    let normalized = if let Some((prefix, suffix)) = stem.rsplit_once(" (") {
        if let Some(digits) = suffix.strip_suffix(')') {
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                prefix
            } else {
                stem
            }
        } else {
            stem
        }
    } else {
        stem
    };
    matches!(
        normalized,
        "all-ts-mod-manager" | "all ts mod manager" | "all.ts.mod.manager" | "haulpack"
    )
}

#[cfg(windows)]
fn focus_existing_instance() {
    extern "system" {
        fn EnumWindows(
            cb: Option<unsafe extern "system" fn(*mut std::ffi::c_void, isize) -> i32>,
            lparam: isize,
        ) -> i32;
        fn GetWindowTextW(hwnd: *mut std::ffi::c_void, lp_string: *mut u16, max_count: i32) -> i32;
        fn IsWindowVisible(hwnd: *mut std::ffi::c_void) -> i32;
        fn ShowWindow(hwnd: *mut std::ffi::c_void, cmd_show: i32) -> i32;
        fn SetForegroundWindow(hwnd: *mut std::ffi::c_void) -> i32;
        fn GetCurrentProcessId() -> u32;
        fn AllowSetForegroundWindow(dw_process_id: u32) -> i32;
        fn GetWindowThreadProcessId(hwnd: *mut std::ffi::c_void, lpdw_process_id: *mut u32) -> u32;
        fn OpenProcess(
            desired_access: u32,
            inherit_handle: i32,
            process_id: u32,
        ) -> *mut std::ffi::c_void;
        fn QueryFullProcessImageNameW(
            h_process: *mut std::ffi::c_void,
            flags: u32,
            lp_exe_name: *mut u16,
            lpdw_size: *mut u32,
        ) -> i32;
        fn CloseHandle(h_object: *mut std::ffi::c_void) -> i32;
    }

    const SW_RESTORE: i32 = 9;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

    unsafe fn is_app_process(hwnd: *mut std::ffi::c_void) -> Option<u32> {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 || pid == GetCurrentProcessId() {
            return None;
        }
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut path_buf = [0u16; 1024];
        let mut size = path_buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, 0, path_buf.as_mut_ptr(), &mut size);
        CloseHandle(handle);
        if ok == 0 || size == 0 {
            return None;
        }
        let full_path = String::from_utf16_lossy(&path_buf[..size as usize]);
        let file_name = full_path.rsplit(['\\', '/']).next().unwrap_or(&full_path);
        if is_app_executable_name(file_name) {
            Some(pid)
        } else {
            None
        }
    }

    unsafe extern "system" fn enum_proc(hwnd: *mut std::ffi::c_void, _lparam: isize) -> i32 {
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let mut buf = [0u16; 128];
        let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if len > 0 {
            let title = String::from_utf16_lossy(&buf[..len as usize]);
            if title.starts_with("ALL TS Mod Manager") || title.starts_with("HaulPack") {
                if let Some(pid) = is_app_process(hwnd) {
                    AllowSetForegroundWindow(pid);
                    ShowWindow(hwnd, SW_RESTORE);
                    SetForegroundWindow(hwnd);
                    return 0;
                }
            }
        }
        1
    }

    unsafe {
        EnumWindows(Some(enum_proc), 0);
    }
}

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
    let name: Vec<u16> = "Local\\HaulPack_SingleInstance_Mutex\0"
        .encode_utf16()
        .collect();
    unsafe {
        let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        if handle.is_null() {
            return true;
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            focus_existing_instance();
            return false;
        }
        true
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

#[cfg(windows)]
fn attach_parent_console_if_available() {
    #[link(name = "kernel32")]
    extern "system" {
        fn AttachConsole(dw_process_id: u32) -> i32;
    }
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();

    if args.iter().any(|a| a == "--version" || a == "-V") {
        #[cfg(windows)]
        attach_parent_console_if_available();
        println!("{}", diagnostics::build_cli_version_line());
        return Ok(());
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        #[cfg(windows)]
        attach_parent_console_if_available();
        println!("{}", diagnostics::build_cli_help_text());
        return Ok(());
    }

    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from));
    let portable_flag = args.iter().any(|a| a == "--portable");
    let resolved_data_dir = store::resolve_data_dir(
        None,
        std::env::var_os("HAULPACK_DATA_DIR").map(PathBuf::from),
        exe_dir.as_deref(),
        portable_flag,
    );
    diagnostics::install_panic_hook(resolved_data_dir.clone());

    if args.iter().any(|a| a == "--smoke-test")
        || std::env::var("HAULPACK_SMOKE_TEST").as_deref() == Ok("1")
    {
        #[cfg(windows)]
        attach_parent_console_if_available();
        let engine = Engine::new_for_smoke_test();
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
                    "getmods" => crate::ui::app::ActiveTab::GetMods,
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
        .with_title("ALL TS Mod Manager | ETS2 & ATS Modpack Manager");

    if let Some(icon) = load_app_icon() {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let screenshot_mode = screenshot_out.is_some();
    if !screenshot_mode {
        diagnostics::append_app_log(
            &resolved_data_dir,
            "INFO",
            &format!(
                "Starting ALL TS Mod Manager v{} ({}/{})",
                env!("CARGO_PKG_VERSION"),
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
        );
    }

    let result = eframe::run_native(
        "ALL TS Mod Manager",
        options,
        Box::new(move |cc| {
            Ok(Box::new(HaulPackApp::new(
                cc,
                screenshot_out,
                initial_tab,
                auto_import_first,
            )))
        }),
    );

    if let Err(ref err) = result {
        if !screenshot_mode {
            diagnostics::show_fatal_startup_error(&resolved_data_dir, &err.to_string());
        }
    }
    result
}

#[cfg(test)]
mod main_tests {
    use super::is_app_executable_name;

    #[test]
    fn recognizes_canonical_legacy_and_browser_renamed_executables() {
        for ok in [
            "ALL-TS-Mod-Manager.exe",
            "ALL TS Mod Manager.exe",
            "ALL.TS.Mod.Manager.exe",
            "HaulPack.exe",
            "ALL-TS-Mod-Manager (1).exe",
            "ALL TS Mod Manager (2).exe",
            "ALL.TS.Mod.Manager (12).exe",
            "HaulPack (1).exe",
        ] {
            assert!(is_app_executable_name(ok), "Should recognize {ok}");
        }
        for bad in [
            "notepad.exe",
            "haulpack_other.exe",
            "ALL-TS-Mod-Manager-Setup.exe",
            "ALL TS Mod Manager (abc).exe",
            "ALL-TS-Mod-Manager.txt",
        ] {
            assert!(!is_app_executable_name(bad), "Must reject {bad}");
        }
    }
}
