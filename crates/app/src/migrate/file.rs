//! The Hyperbox file in the app (docs/adr/0030): what an export puts in it, and what an import
//! takes from it. The format is `hyperbox_migrate::file`.
//!
//! ```text
//! export:  settings, accounts, sign-ins ──▶ the person's file
//! import:  the file ──▶ accounts and sign-ins that are missing here, settings
//! ```
//!
//! No server is asked for anything. An import adds what is missing: it never removes or changes
//! an account that is here.

pub mod accounts;
pub mod export;
pub mod import;
pub mod settings;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use hyperbox_core::contract::model::AccountId;
use hyperbox_migrate::file;
use tokio::sync::watch;

/// The account here for each account key of a file.
pub type Remap = HashMap<i64, AccountId>;

/// Why an export or an import ended before its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failed {
    /// The person stopped it.
    Stopped,
    /// The disk is full.
    NoRoom,
    Error(String),
}

impl From<file::Error> for Failed {
    fn from(e: file::Error) -> Self {
        match e {
            file::Error::NoRoom => Failed::NoRoom,
            e => Failed::Error(e.to_string()),
        }
    }
}

impl From<hyperbox_core::contract::Error> for Failed {
    fn from(e: hyperbox_core::contract::Error) -> Self {
        Failed::Error(e.to_string())
    }
}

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

/// The working files of the profile. They hold the accounts, so they are in the person's own
/// folder.
pub struct Working;

impl Working {
    pub fn export() -> PathBuf {
        home(EXPORT)
    }

    /// The unlocked copy of the file that the page opens with its try `run`.
    pub fn import(run: u64) -> PathBuf {
        home(&format!("{IMPORT}{run}"))
    }

    /// Removes what a run that ended early left.
    pub fn clean() {
        let old = |name: &str| name == EXPORT || name.starts_with(IMPORT);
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
