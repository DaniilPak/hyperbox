//! `HyperboxFile` (QML singleton): exports accounts, settings, events, mail and sign-ins to one
//! file, and brings such a file in (docs/adr/0030; the work is `migrate::file`).
//!
//! Three states go to QML as JSON objects, each empty (`{}`) while nothing was started:
//! - `exportState`: `{state, …}`. `running`: `phase` (`list`, `mail`, `events`, `write`),
//!   `name` (the account), `done`, `total` (0: not known), `seconds` left (0: not known).
//!   `done`: `at` (ms), `file`, `folder`, `size`, `eventsLeftOut`, `missing`:
//!   `[{name, count (null: not known), reason: offline | auth | server}]`. `full`: `needs`,
//!   `free` (bytes; 0 when a disk was full at a write). `failed`: `why`. `stopped`.
//! - `importState`: `opening`; `locked` (`wrong`: the password did not open it); `newer`,
//!   `damaged`, `unreadable`, `full`; `open` with the plan of `import::Opened::plan`; `running`
//!   (`phase`: `accounts`, `settings`, `copy`); `done` with `import::Done::json`; `stopped`;
//!   `failed` with `why`. `file` is the file's name.
//! - `restoreState`: `restore::Status::json` with `seconds`.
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
        #[qproperty(QString, restore_state, cxx_name = "restoreState", READ, NOTIFY)]
        #[qproperty(QString, setting_keys, cxx_name = "settingKeys", READ, CONSTANT)]
        type HyperboxFile = super::HyperboxFileRust;

        /// Exports `choice` (JSON: `{accounts, settings, events, signIns, mail: [account id],
        /// password, file}`) with the values of `settings` (JSON: `{"category/key": value}`).
        #[qinvokable]
        #[cxx_name = "exportFile"]
        fn export_file(self: Pin<&mut HyperboxFile>, choice: &QString, settings: &QString);

        /// Downloads what is missing in the last export, and makes the file again.
        #[qinvokable]
        #[cxx_name = "exportAgain"]
        fn export_again(self: Pin<&mut HyperboxFile>);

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

        /// Brings in `take` (JSON: `{accounts, signIns, settings, events, mail}`) from the open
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
        #[cxx_name = "pauseRestore"]
        fn pause_restore(self: Pin<&mut HyperboxFile>, paused: bool);

        #[qinvokable]
        #[cxx_name = "showInFolder"]
        fn show_in_folder(self: Pin<&mut HyperboxFile>, file: &QString);
    }

    impl cxx_qt::Threading for HyperboxFile {}
    impl cxx_qt::Initialize for HyperboxFile {}
}

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cxx_qt::{CxxQtThread, CxxQtType, Threading};
use cxx_qt_lib::QString;
use hyperbox_core::contract::model::AccountId;
use hyperbox_migrate::file::{EXTENSION, OpenError, Part};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::sync::Mutex as AsyncMutex;

use crate::file_url::local_path;
use crate::migrate::file::export::{Export, Made, Wanted};
use crate::migrate::file::import::{Opened, apply, open_error};
use crate::migrate::file::restore::restore;
use crate::migrate::file::settings::KEYS;
use crate::migrate::file::{Failed, Progress, Stop, Working};
use crate::service::service;

/// The longest time between two reports to the page.
const REPORT: Duration = Duration::from_millis(250);
/// Before so much time a guess of the time that is left is only noise.
const GUESS: Duration = Duration::from_secs(5);

pub struct HyperboxFileRust {
    export_state: QString,
    import_state: QString,
    restore_state: QString,
    /// JSON: `["category/key", …]`, the settings that a file can hold.
    setting_keys: QString,
    /// Counts the exports and the opened files: a report of an older one is dropped.
    export: u64,
    import: u64,
    stop_export: Stop,
    stop_import: Stop,
    /// The last export, for "Try them again".
    made: Arc<AsyncMutex<Option<Export>>>,
    target: PathBuf,
    opened: Option<Opened>,
    /// The name of the file that is open or opens.
    file: String,
}

impl Default for HyperboxFileRust {
    fn default() -> Self {
        Self {
            export_state: "{}".into(),
            import_state: "{}".into(),
            restore_state: "{}".into(),
            setting_keys: json!(KEYS.iter().map(|k| k.0).collect::<Vec<_>>())
                .to_string()
                .as_str()
                .into(),
            export: 0,
            import: 0,
            stop_export: Stop::default(),
            stop_import: Stop::default(),
            made: Arc::default(),
            target: PathBuf::new(),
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
    events: bool,
    sign_ins: bool,
    mail: Vec<i64>,
    password: String,
    file: String,
}

impl Choice {
    fn wanted(self) -> Wanted {
        let parts = [
            (Part::Accounts, self.accounts),
            (Part::Settings, self.settings),
            (Part::Events, self.events),
            (Part::Mail, !self.mail.is_empty()),
            (Part::SignIns, self.sign_ins),
        ];
        Wanted {
            parts: parts.iter().filter(|p| p.1).map(|p| p.0).collect(),
            mail: self.mail.into_iter().map(AccountId).collect(),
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

/// The time that is left, in seconds: 0 when it is not known yet.
fn seconds_left(since: Instant, done: u64, total: u64) -> u64 {
    let took = since.elapsed();
    if took < GUESS || done == 0 || total <= done {
        return 0;
    }
    let left = took.as_secs_f64() * (total - done) as f64 / done as f64;
    left.ceil() as u64
}

fn failed(e: &Failed) -> Value {
    match e {
        Failed::Stopped => json!({ "state": "stopped" }),
        Failed::NoRoom { needs, free } => {
            json!({ "state": "full", "needs": needs, "free": free })
        }
        Failed::Error(why) => json!({ "state": "failed", "why": why }),
    }
}

fn made(m: &Made, target: &Path) -> Value {
    let folder = target.parent().and_then(Path::file_name);
    let missing: Vec<Value> = (m.missing.iter())
        .map(|m| json!({ "name": m.name, "count": m.count, "reason": m.reason }))
        .collect();
    json!({
        "state": "done",
        "at": now_ms(),
        "file": target.to_string_lossy(),
        "folder": folder.unwrap_or_default().to_string_lossy(),
        "size": m.size,
        "eventsLeftOut": m.events_left_out,
        "missing": missing,
    })
}

/// Gives progress reports to `send`, a few each second.
fn reporter(send: impl Fn(Value) + Send + Sync + 'static) -> impl Fn(Progress) + Send + Sync {
    let last: Mutex<Option<(Instant, Instant, &'static str, String)>> = Mutex::new(None);
    move |p| {
        let now = Instant::now();
        let mut last = last.lock().unwrap();
        let same = (last.as_ref()).is_some_and(|(_, _, phase, name)| {
            (*phase, name.as_str()) == (p.phase, p.name.as_str())
        });
        let begun = match &*last {
            Some((begun, sent, ..)) if same => {
                if now - *sent < REPORT && p.done < p.total {
                    return;
                }
                *begun
            }
            _ => now,
        };
        *last = Some((begun, now, p.phase, p.name.clone()));
        let mut json = p.json();
        json["state"] = "running".into();
        json["seconds"] = seconds_left(begun, p.bytes.0, p.bytes.1).into();
        send(json);
    }
}

type Qt = CxxQtThread<qobject::HyperboxFile>;

impl cxx_qt::Initialize for qobject::HyperboxFile {
    fn initialize(self: Pin<&mut Self>) {
        let qt = self.qt_thread();
        // The restore can have started before this page was made.
        std::thread::spawn(move || {
            let service = service();
            service.spawn(async move {
                let mut status = restore().status();
                let mut part = (Instant::now(), String::new());
                loop {
                    let now = status.borrow_and_update().clone();
                    if now != Default::default() {
                        let name = format!("{}/{}", now.phase, now.name);
                        if part.1 != name {
                            part = (Instant::now(), name);
                        }
                        let mut json = now.json();
                        json["seconds"] = seconds_left(part.0, now.done, now.total).into();
                        let set = move |q: Pin<&mut qobject::HyperboxFile>| q.set_restore(json);
                        if qt.queue(set).is_err() {
                            return;
                        }
                    }
                    tokio::time::sleep(REPORT).await;
                    if status.changed().await.is_err() {
                        return;
                    }
                }
            });
        });
    }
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

    fn set_restore(mut self: Pin<&mut Self>, state: Value) {
        self.as_mut().rust_mut().restore_state = state.to_string().as_str().into();
        self.restore_state_changed();
    }

    /// Starts one export: `first` makes a new one, `None` goes on with the last.
    fn run_export(mut self: Pin<&mut Self>, first: Option<(Wanted, Vec<(String, Value)>)>) {
        self.stop_export.stop();
        let stop = Stop::default();
        let run = self.export + 1;
        if let Some((wanted, _)) = &first {
            self.as_mut().rust_mut().target = wanted.target.clone();
        }
        self.as_mut().rust_mut().export = run;
        self.as_mut().rust_mut().stop_export = stop.clone();
        let begins = json!({ "state": "running", "phase": "list", "name": "", "done": 0,
            "total": 0, "seconds": 0 });
        self.as_mut().set_export(&begins);
        let (qt, last, target) = (self.qt_thread(), self.made.clone(), self.target.clone());
        let send = move |qt: &Qt, state: Value| {
            let _ = qt.queue(move |q| {
                if q.export == run {
                    q.set_export(&state);
                }
            });
        };
        std::thread::spawn(move || {
            let service = service();
            service.spawn(async move {
                let tell_qt = qt.clone();
                let tell = reporter(move |state| send(&tell_qt, state));
                // The run before this one ends first: it holds the working file.
                let mut last = last.lock().await;
                let work = async {
                    if let Some((wanted, values)) = first {
                        *last = None;
                        let now = now_ms() / 1000;
                        let path = Working::export();
                        *last = Some(Export::start(service, wanted, values, path, now).await?);
                    }
                    let export = (last.as_mut())
                        .ok_or_else(|| Failed::Error("There is no export to go on with.".into()))?;
                    let source = |id| service.engine.mail_source(id);
                    export.run(service, &source, &tell, &stop).await
                };
                let state = tokio::select! {
                    answer = work => match answer {
                        Ok(m) => {
                            let state = made(&m, &target);
                            if m.missing.is_empty() {
                                *last = None;
                            }
                            state
                        }
                        Err(e) => {
                            log::warn!("the export ended: {e:?}");
                            *last = None;
                            failed(&e)
                        }
                    },
                    () = stop.stopped() => {
                        *last = None;
                        failed(&Failed::Stopped)
                    }
                };
                send(&qt, state);
            });
        });
    }

    fn export_file(self: Pin<&mut Self>, choice: &QString, settings: &QString) {
        let choice: Choice = serde_json::from_str(&choice.to_string()).unwrap_or_default();
        let settings: Map<String, Value> =
            serde_json::from_str(&settings.to_string()).unwrap_or_default();
        self.run_export(Some((choice.wanted(), settings.into_iter().collect())));
    }

    fn export_again(self: Pin<&mut Self>) {
        self.run_export(None);
    }

    fn stop_export(self: Pin<&mut Self>) {
        self.stop_export.stop();
    }

    fn close_export(mut self: Pin<&mut Self>) {
        self.stop_export.stop();
        self.as_mut().rust_mut().export += 1;
        let last = self.made.clone();
        std::thread::spawn(move || {
            service().spawn(async move { *last.lock().await = None });
        });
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
        let begins = Progress::new("accounts", "", 0, 0).json();
        let send = move |qt: &Qt, mut state: Value| {
            let _ = qt.queue(move |q| {
                if q.import == run {
                    if state["state"].is_null() {
                        state["state"] = "running".into();
                    }
                    q.set_import(state);
                }
            });
        };
        let qt = self.qt_thread();
        send(&qt, begins);
        std::thread::spawn(move || {
            let service = service();
            service.spawn(async move {
                let tell_qt = qt.clone();
                let tell = reporter(move |state| send(&tell_qt, state));
                let path = Working::restore();
                let answer = apply(service, &opened, take, here, path, &tell, &stop).await;
                // Also after a stop: what an import before this one left goes on.
                restore().start(service);
                let state = match answer {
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
                send(&qt, state);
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

    fn pause_restore(self: Pin<&mut Self>, paused: bool) {
        restore().pause(paused);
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

    #[test]
    fn progress_comes_a_few_times_a_second_and_at_each_change() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let to = seen.clone();
        let tell = reporter(move |v| {
            to.lock()
                .unwrap()
                .push((v["phase"].clone(), v["done"].clone()))
        });
        for done in 0..=100 {
            tell(Progress::new("mail", "Work", done, 100));
        }
        tell(Progress::new("write", "", 0, 0));
        let seen = seen.lock().unwrap();
        assert_eq!(seen.first().unwrap().1, 0);
        assert!(seen.contains(&(json!("mail"), json!(100))));
        assert_eq!(seen.last().unwrap().0, "write");
        assert!(seen.len() < 10, "{seen:?}");
    }
}
