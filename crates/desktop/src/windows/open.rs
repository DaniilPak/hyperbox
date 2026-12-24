//! Hands a file to Windows: the default app for its type, the "Open with" chooser, or Explorer
//! with the file selected.

use std::path::Path;

/// Starts `program` with `args`. Explorer and rundll32 end with a nonzero code also when they
/// did what was asked, so only a start that failed is an error.
async fn start(program: &str, args: &[std::ffi::OsString]) -> Result<(), String> {
    tokio::process::Command::new(program)
        .args(args)
        .spawn()
        .map(drop)
        .map_err(|e| format!("{program} did not start: {e}"))
}

/// Opens `path` in the default app for its type; `ask` shows the "Open with" chooser.
pub async fn open_file(path: &Path, ask: bool) -> Result<(), String> {
    if ask {
        start(
            "rundll32.exe",
            &["shell32.dll,OpenAs_RunDLL".into(), path.into()],
        )
        .await
    } else {
        start("explorer.exe", &[path.into()]).await
    }
}

/// Shows the folder of `path` in Explorer, with the file selected. Explorer wants the quotes
/// around the path only: with the whole argument in quotes, as `args` writes one that has a
/// space, it opens Documents.
pub async fn show_in_folder(path: &Path) -> Result<(), String> {
    let mut select = std::ffi::OsString::from("/select,\"");
    select.push(path);
    select.push("\"");
    tokio::process::Command::new("explorer.exe")
        .raw_arg(select)
        .spawn()
        .map(drop)
        .map_err(|e| format!("explorer.exe did not start: {e}"))
}
