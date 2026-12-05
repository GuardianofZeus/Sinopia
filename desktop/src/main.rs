// Sinopia desktop: a native window around the same index.html that GitHub Pages serves.
//
// The drawing engine, renderer and UI all stay in index.html, so strokes feel exactly the
// same as in the browser. Rust adds what a browser tab can't do well:
//   - real Save / Open dialogs, and Ctrl+S rewriting the same .sinopia file on disk
//   - saving the exported PNG to a file
//   - opening a .sinopia file that was double-clicked (file association)
//
// index.html finds these through `window.__TAURI__` (see `nativeFS` there).

// No console window behind the app on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use percent_encoding::percent_decode_str;
use tauri::ipc::{InvokeBody, Request, Response};
#[cfg(target_os = "macos")]
use tauri::Manager;
use tauri::State;
use tauri_plugin_dialog::DialogExt;

/// A .sinopia file the app was started with, waiting for the page to ask for it.
#[derive(Default)]
struct LaunchFile(Mutex<Option<String>>);

/// Only these file types are ever read or written, whatever the page asks for.
fn allowed(path: &Path, exts: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| exts.iter().any(|x| e.eq_ignore_ascii_case(x)))
        .unwrap_or(false)
}

fn filter_for(kind: &str) -> (&'static str, &'static [&'static str]) {
    match kind {
        "png" => ("PNG image", &["png"]),
        _ => ("Sinopia project", &["sinopia"]),
    }
}

/// Shows the system Save dialog. Returns the chosen path, or None if cancelled.
#[tauri::command]
async fn save_dialog(app: tauri::AppHandle, name: String, kind: String) -> Option<String> {
    let (label, exts) = filter_for(&kind);
    tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .set_title("Save")
            .add_filter(label, exts)
            .set_file_name(&name)
            .blocking_save_file()
            .and_then(|p| p.into_path().ok())
            .map(|mut p| {
                // Some Linux dialogs return the name without the extension the filter implies.
                if !allowed(&p, exts) {
                    let mut s = p.into_os_string();
                    s.push(".");
                    s.push(exts[0]);
                    p = PathBuf::from(s);
                }
                p.to_string_lossy().into_owned()
            })
    })
    .await
    .ok()
    .flatten()
}

/// Shows the system Open dialog for .sinopia files.
#[tauri::command]
async fn open_dialog(app: tauri::AppHandle) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .set_title("Open project")
            .add_filter("Sinopia project", &["sinopia"])
            .blocking_pick_file()
            .and_then(|p| p.into_path().ok())
            .map(|p| p.to_string_lossy().into_owned())
    })
    .await
    .ok()
    .flatten()
}

/// Writes the request body to the file named in the `path` header (URI-encoded).
/// The bytes go to a temporary file first and are then renamed over the target, so a crash
/// mid-save never leaves a half-written project behind.
#[tauri::command]
async fn write_file(request: Request<'_>) -> Result<(), String> {
    let path = request
        .headers()
        .get("path")
        .and_then(|v| v.to_str().ok())
        .map(|v| percent_decode_str(v).decode_utf8_lossy().into_owned())
        .ok_or("no path")?;
    let path = PathBuf::from(path);
    if !allowed(&path, &["sinopia", "png"]) {
        return Err("only .sinopia and .png files can be written".into());
    }
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err("expected raw bytes".into());
    };
    let mut tmp = path.clone().into_os_string();
    tmp.push(".saving");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

/// Reads a .sinopia file and hands its bytes to the page.
#[tauri::command]
async fn read_file(path: String) -> Result<Response, String> {
    let path = PathBuf::from(path);
    if !allowed(&path, &["sinopia"]) {
        return Err("only .sinopia files can be opened".into());
    }
    std::fs::read(&path)
        .map(Response::new)
        .map_err(|e| e.to_string())
}

/// The .sinopia file the app was launched with (double-click in the file manager), once.
#[tauri::command]
fn launch_file(state: State<'_, LaunchFile>) -> Option<String> {
    state.0.lock().ok()?.take()
}

fn main() {
    let first_arg = std::env::args()
        .skip(1)
        .map(PathBuf::from)
        .find(|p| allowed(p, &["sinopia"]))
        .map(|p| {
            std::fs::canonicalize(&p)
                .unwrap_or(p)
                .to_string_lossy()
                .into_owned()
        });

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(LaunchFile(Mutex::new(first_arg)))
        .invoke_handler(tauri::generate_handler![
            save_dialog,
            open_dialog,
            write_file,
            read_file,
            launch_file
        ])
        .build(tauri::generate_context!())
        .expect("Sinopia couldn't start")
        .run(|_app, _event| {
            // macOS delivers double-clicked files as an event rather than an argument.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Opened { urls } = &_event {
                if let Some(p) = urls
                    .iter()
                    .filter_map(|u| u.to_file_path().ok())
                    .find(|p| allowed(p, &["sinopia"]))
                {
                    if let Some(s) = _app.try_state::<LaunchFile>() {
                        if let Ok(mut g) = s.0.lock() {
                            *g = Some(p.to_string_lossy().into_owned());
                        }
                    }
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_project_and_png_files_pass() {
        assert!(allowed(Path::new("/home/ben/Wave.sinopia"), &["sinopia"]));
        assert!(allowed(
            Path::new("C:\\Users\\Ben\\Wave.SINOPIA"),
            &["sinopia"]
        ));
        assert!(allowed(Path::new("art.png"), &["sinopia", "png"]));
        assert!(!allowed(
            Path::new("/home/ben/.bashrc"),
            &["sinopia", "png"]
        ));
        assert!(!allowed(Path::new("/etc/passwd"), &["sinopia"]));
        assert!(!allowed(Path::new("notes.sinopia.txt"), &["sinopia"]));
        assert!(!allowed(Path::new("art.png"), &["sinopia"]));
    }
}
