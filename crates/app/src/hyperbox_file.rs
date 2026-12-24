//! `HyperboxFile` (QML singleton): exports accounts, settings and sign-ins to one file, and
//! brings such a file in (docs/adr/0030; the work is `migrate::file`).
//!
//! Two states go to QML as JSON objects, each empty (`{}`) while nothing was started:
//! - `exportState`: `{state, …}`. `running`; `done`: `at` (ms), `file`, `folder`, `size`;
//!   `full`: the disk is full; `failed`: `why`; `stopped`.
//! - `importState`: `opening`; `locked` (`wrong`: the password did not open it); `newer`,
//!   `damaged`, `unreadable`, `full`; `open` with the plan of `import::Opened::plan`; `running`;
//!   `done` with `import::Done::json`; `stopped`; `failed` with `why`. `file` is the file's name.
//!
//! Settings go through QML, which has the live values: QML gives all of them, and writes the ones
//! that `done.settings` names.

#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        type QString = cxx_qt_lib::QString;
    }

    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[qml_singleton]
        #[qproperty(QString, export_state, cxx_name = "exportState", READ, NOTIFY)]
        #[qproperty(QString, import_state, cxx_name = "importState", READ, NOTIFY)]
        #[qproperty(QString, setting_keys, cxx_name = "settingKeys", READ, CONSTANT)]
        type HyperboxFile = super::HyperboxFileRust;

        /// Exports `choice` (JSON: `{accounts, settings, signIns, password, file}`) with the values of `settings` (JSON: `{"category/key": value}`).
        #[qinvokable]
        #[cxx_name = "exportFile"]
        fn export_file(self: Pin<&mut HyperboxFile>, choice: &QString, settings: &QString);

        #[qinvokable]
        #[cxx_name = "stopExport"]
        fn stop_export(self: Pin<&mut HyperboxFile>);

        /// Forgets the last export and its result.
        #[qinvokable]
        #[cxx_name = "closeExport"]
        fn close_export(self: Pin<&mut HyperboxFile>);

        /// Opens the file at `file` (a path or a dialog's URL). `password` is empty for the
        /// first try.
        #[qinvokable]
        #[cxx_name = "openFile"]
        fn open_file(self: Pin<&mut HyperboxFile>, file: &QString, password: &QString);

        /// Brings in `take` (JSON: `{accounts, signIns, settings}`) from the open
        /// file. `settings`: every setting now, as in `exportFile`.
        #[qinvokable]
        #[cxx_name = "importFile"]
        fn import_file(self: Pin<&mut HyperboxFile>, take: &QString, settings: &QString);

        #[qinvokable]
        #[cxx_name = "stopImport"]
        fn stop_import(self: Pin<&mut HyperboxFile>);

        /// Closes the open file and forgets its password.
        #[qinvokable]
        #[cxx_name = "closeFile"]
        fn close_file(self: Pin<&mut HyperboxFile>);

        #[qinvokable]
        #[cxx_name = "showInFolder"]
        fn show_in_folder(self: Pin<&mut HyperboxFile>, file: &QString);
    }

    impl cxx_qt::Threading for HyperboxFile {}
}

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use cxx_qt::{CxxQtType, Threading};
use cxx_qt_lib::QString;
use hyperbox_migrate::file::{EXTENSION, OpenError, Part};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::sync::Mutex;

use crate::file_url::local_path;
use crate::migrate::file::export::{Wanted, export};
use crate::migrate::file::import::{Opened, apply, open_error};
use crate::migrate::file::settings::KEYS;
use crate::migrate::file::{Failed, Stop, Working};
use crate::service::service;

pub struct HyperboxFileRust {
    export_state: QString,
    import_state: QString,
    /// JSON: `["category/key", …]`, the settings that a file can hold.
    setting_keys: QString,
    /// Counts the exports and the opened files: a report of an older one is dropped.
    export: u64,
    import: u64,
    stop_export: Stop,
    stop_import: Stop,
    /// One export at a time.
    busy: Arc<Mutex<()>>,
    opened: Option<Opened>,
    /// The name of the file that is open or opens.
    file: String,
}

impl Default for HyperboxFileRust {
    fn default() -> Self {
        Self {
            export_state: "{}".into(),
            import_state: "{}".into(),
            setting_keys: json!(KEYS.iter().map(|k| k.0).collect::<Vec<_>>())
                .to_string()
                .as_str()
                .into(),
            export: 0,
            import: 0,
            stop_export: Stop::default(),
            stop_import: Stop::default(),
            busy: Arc::default(),
            opened: None,
            file: String::new(),
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Choice {
    accounts: bool,
    settings: bool,
    sign_ins: bool,
    password: String,
    file: String,
}

impl Choice {
    fn wanted(self) -> Wanted {
        let parts = [
            (Part::Accounts, self.accounts),
            (Part::Settings, self.settings),
            (Part::SignIns, self.sign_ins),
        ];
        Wanted {
            parts: parts.iter().filter(|p| p.1).map(|p| p.0).collect(),
            password: Some(self.password).filter(|p| !p.is_empty()),
            target: named(&local_path(&self.file)),
        }
    }
}

/// `file` with the extension of a Hyperbox file. A dialog asked before it replaces a file, but
/// not for the name with the extension: that one never replaces another file.
fn named(file: &Path) -> PathBuf {
    let has = |p: &Path| {
        p.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION))
    };
    if has(file) {
        return file.to_owned();
    }
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    (1..)
        .map(|n| match n {
            1 => file.with_file_name(format!("{name}.{EXTENSION}")),
            n => file.with_file_name(format!("{name} ({n}).{EXTENSION}")),
        })
        .find(|p| !p.exists())
        .expect("a free name")
}

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

fn failed(e: &Failed) -> Value {
    match e {
        Failed::Stopped => json!({ "state": "stopped" }),
        Failed::NoRoom => json!({ "state": "full" }),
        Failed::Error(why) => json!({ "state": "failed", "why": why }),
    }
}

fn made(size: u64, target: &Path) -> Value {
    let folder = target.parent().and_then(Path::file_name);
    json!({
        "state": "done",
        "at": now_ms(),
        "file": target.to_string_lossy(),
        "folder": folder.unwrap_or_default().to_string_lossy(),
        "size": size,
    })
}

impl qobject::HyperboxFile {
    fn set_export(mut self: Pin<&mut Self>, state: &Value) {
        self.as_mut().rust_mut().export_state = state.to_string().as_str().into();
        self.export_state_changed();
    }

    fn set_import(mut self: Pin<&mut Self>, mut state: Value) {
        state["file"] = self.file.clone().into();
        self.as_mut().rust_mut().import_state = state.to_string().as_str().into();
        self.import_state_changed();
    }

    fn export_file(mut self: Pin<&mut Self>, choice: &QString, settings: &QString) {
        let choice: Choice = serde_json::from_str(&choice.to_string()).unwrap_or_default();
        let wanted = choice.wanted();
        let values: Map<String, Value> =
            serde_json::from_str(&settings.to_string()).unwrap_or_default();
        self.stop_export.stop();
        let (run, stop) = (self.export + 1, Stop::default());
        self.as_mut().rust_mut().export = run;
        self.as_mut().rust_mut().stop_export = stop.clone();
        self.as_mut().set_export(&json!({ "state": "running" }));
        let (qt, busy, target) = (self.qt_thread(), self.busy.clone(), wanted.target.clone());
        std::thread::spawn(move || {
            let service = service();
            service.spawn(async move {
                // The run before this one ends first: it holds the working file.
                let _busy = busy.lock().await;
                let values = values.into_iter().collect();
                let (path, now) = (Working::export(), now_ms() / 1000);
                let state = tokio::select! {
                    answer = export(service, wanted, values, path, now, stop.clone()) => {
                        match answer {
                            Ok(size) => made(size, &target),
                            Err(e) => {
                                log::warn!("the export ended: {e:?}");
                                failed(&e)
                            }
                        }
                    }
                    () = stop.stopped() => failed(&Failed::Stopped),
                };
                let _ = qt.queue(move |q| {
                    if q.export == run {
                        q.set_export(&state);
                    }
                });
            });
        });
    }

    fn stop_export(self: Pin<&mut Self>) {
        self.stop_export.stop();
    }

    fn close_export(mut self: Pin<&mut Self>) {
        self.stop_export.stop();
        self.as_mut().rust_mut().export += 1;
        self.set_export(&json!({}));
    }

    fn open_file(mut self: Pin<&mut Self>, file: &QString, password: &QString) {
        let path = local_path(&file.to_string());
        let password = password.to_string();
        let run = self.import + 1;
        {
            let mut rust = self.as_mut().rust_mut();
            rust.import = run;
            rust.opened = None;
            rust.file = (path.file_name().unwrap_or_default().to_string_lossy()).into_owned();
        }
        self.as_mut().set_import(json!({ "state": "opening" }));
        let qt = self.qt_thread();
        std::thread::spawn(move || {
            let accounts = service().accounts();
            // Each try has its own copy: an earlier one may still be there.
            let working = Working::import(run);
            let answer = Opened::open(&path, Some(&password), &working)
                .and_then(|opened| Ok((opened.plan(&accounts)?, opened)));
            let _ = qt.queue(move |mut q| {
                if q.import != run {
                    return;
                }
                let state = match answer {
                    Ok((mut plan, opened)) => {
                        q.as_mut().rust_mut().opened = Some(opened);
                        plan["state"] = "open".into();
                        plan
                    }
                    Err(e) => {
                        if !matches!(e, OpenError::Locked | OpenError::WrongPassword) {
                            log::warn!("a Hyperbox file did not open: {e:?}");
                        }
                        let wrong = e == OpenError::WrongPassword;
                        let state = if wrong { "locked" } else { open_error(&e) };
                        json!({ "state": state, "wrong": wrong })
                    }
                };
                q.set_import(state);
            });
        });
    }

    fn import_file(mut self: Pin<&mut Self>, take: &QString, settings: &QString) {
        let Some(opened) = self.opened.clone() else {
            return;
        };
        let take = serde_json::from_str(&take.to_string()).unwrap_or_default();
        let here: Map<String, Value> =
            serde_json::from_str(&settings.to_string()).unwrap_or_default();
        let (run, stop) = (self.import, Stop::default());
        self.as_mut().rust_mut().stop_import = stop.clone();
        self.as_mut().set_import(json!({ "state": "running" }));
        let qt = self.qt_thread();
        std::thread::spawn(move || {
            let service = service();
            service.spawn(async move {
                let state = match apply(service, &opened, take, here, &stop).await {
                    Ok(done) => {
                        if let Some(key) = &done.booking {
                            crate::service::booking::bookings().take_key(key).await;
                        }
                        let mut state = done.json();
                        state["state"] = "done".into();
                        state
                    }
                    Err(e) => {
                        log::warn!("the import ended: {e:?}");
                        failed(&e)
                    }
                };
                let _ = qt.queue(move |q| {
                    if q.import == run {
                        q.set_import(state);
                    }
                });
            });
        });
    }

    fn stop_import(self: Pin<&mut Self>) {
        self.stop_import.stop();
    }

    fn close_file(mut self: Pin<&mut Self>) {
        self.as_mut().rust_mut().import += 1;
        let opened = self.as_mut().rust_mut().opened.take();
        // Its last holder removes the unlocked copy: never on the GUI thread.
        std::thread::spawn(move || drop(opened));
        self.as_mut().rust_mut().file.clear();
        self.set_import(json!({}));
    }

    fn show_in_folder(self: Pin<&mut Self>, file: &QString) {
        let path = PathBuf::from(file.to_string());
        std::thread::spawn(move || {
            service().spawn(async move {
                if let Err(e) = hyperbox_desktop::open::show_in_folder(&path).await {
                    log::warn!("the folder of the export did not open: {e}");
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_without_the_extension_never_replaces_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = |n: &str| dir.path().join(n);
        assert_eq!(named(&path("a.hyperbox")), path("a.hyperbox"));
        assert_eq!(named(&path("a")), path("a.hyperbox"));
        std::fs::write(path("a.hyperbox"), "").unwrap();
        assert_eq!(named(&path("a")), path("a (2).hyperbox"));
        assert_eq!(named(&path("b 1.0")), path("b 1.0.hyperbox"));
    }
}
