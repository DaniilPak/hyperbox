//! The Hyperbox file in the app (docs/adr/0030): what an export puts in it, and what an import
//! takes from it. The format is `hyperbox_migrate::file`.
//!
//! ```text
//! export:  settings, accounts, sign-ins ─┐
//!          servers ──listing──▶ mail ────┼──▶ the person's file
//!          store ─────────────▶ events ──┘
//! import:  the file ──▶ accounts, settings (now)
//!                  └──▶ restore store ──▶ events, mail that the servers do not have (later)
//! ```
//!
//! An import adds what is missing. It never removes or changes an account, a message or an event
//! that is here.

pub mod accounts;
pub mod events;
pub mod export;
pub mod import;
pub mod listing;
pub mod restore;
pub mod settings;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use hyperbox_core::contract::model::AccountId;
use hyperbox_migrate::file;
use serde_json::{Value, json};
use tokio::sync::watch;

/// The account here for each account key of a file.
pub type Remap = HashMap<i64, AccountId>;

/// Why an export or an import ended before its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failed {
    /// The person stopped it.
    Stopped,
    /// The disk has `free` bytes, and the work needs `needs`.
    NoRoom {
        needs: u64,
        free: u64,
    },
    Error(String),
}

impl From<file::Error> for Failed {
    fn from(e: file::Error) -> Self {
        match e {
            file::Error::NoRoom => Failed::NoRoom { needs: 0, free: 0 },
            e => Failed::Error(e.to_string()),
        }
    }
}

impl From<hyperbox_core::contract::Error> for Failed {
    fn from(e: hyperbox_core::contract::Error) -> Self {
        Failed::Error(e.to_string())
    }
}

impl From<rusqlite::Error> for Failed {
    fn from(e: rusqlite::Error) -> Self {
        file::Error::from(e).into()
    }
}

/// How far the work is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    /// Export: `list`, `mail`, `events`, `write`. Import: `accounts`, `settings`, `copy`.
    pub phase: &'static str,
    /// The account it works on, or empty.
    pub name: String,
    pub done: u64,
    /// 0: not known.
    pub total: u64,
    /// Message bytes: done and total.
    pub bytes: (u64, u64),
}

impl Progress {
    pub fn new(phase: &'static str, name: &str, done: u64, total: u64) -> Self {
        Self {
            phase,
            name: name.to_owned(),
            done,
            total,
            bytes: (0, 0),
        }
    }

    pub fn json(&self) -> Value {
        json!({ "phase": self.phase, "name": self.name, "done": self.done, "total": self.total })
    }
}

pub type Tell = dyn Fn(Progress) + Send + Sync;

/// The person's "Cancel", for every part of one job.
#[derive(Clone)]
pub struct Stop(Arc<watch::Sender<bool>>);

impl Default for Stop {
    fn default() -> Self {
        Self(Arc::new(watch::Sender::new(false)))
    }
}

impl Stop {
    pub fn stop(&self) {
        self.0.send_replace(true);
    }

    pub fn is_stopped(&self) -> bool {
        *self.0.borrow()
    }

    pub async fn stopped(&self) {
        // The sender lives as long as this.
        let _ = self.0.subscribe().wait_for(|stopped| *stopped).await;
    }
}

/// Runs `f` (files, SQLite) on a thread that may block.
pub async fn blocking<R: Send + 'static, E: Into<Failed> + Send + 'static>(
    f: impl FnOnce() -> Result<R, E> + Send + 'static,
) -> Result<R, Failed> {
    match tokio::task::spawn_blocking(f).await {
        Ok(done) => done.map_err(Into::into),
        Err(_) => Err(Failed::Error("The work on the file stopped.".into())),
    }
}

const EXPORT: &str = "export.working";
const IMPORT: &str = "import.working";

/// The working files of the profile. They hold mail, so they are in the person's own folder.
pub struct Working;

impl Working {
    pub fn export() -> PathBuf {
        home(EXPORT)
    }

    /// The unlocked copy of the file that the page opens with its try `run`.
    pub fn import(run: u64) -> PathBuf {
        home(&format!("{IMPORT}{run}"))
    }

    /// The mail and events that wait to go back into the accounts.
    pub fn restore() -> PathBuf {
        home("restore.sqlite")
    }

    /// Removes what a run that ended early left. The restore store stays: it goes on.
    pub fn clean() {
        let old = |name: &str| {
            name == EXPORT || name.starts_with(IMPORT)
        };
        for file in std::fs::read_dir(home("")).into_iter().flatten().flatten() {
            if file.file_name().to_str().is_some_and(old) {
                let _ = std::fs::remove_file(file.path());
            }
        }
    }
}

fn home(name: &str) -> PathBuf {
    hyperbox_core::profile::home().join(name)
}
