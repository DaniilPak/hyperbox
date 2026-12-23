//! Reads the list of every message an account has on its server, for an export (what to
//! download) and an import (what is already there). It only reads.

use std::time::Duration;

use hyperbox_core::contract::model::{Account, Flags, FolderRole, MailBackend, Timestamp};
use hyperbox_core::contract::source::{Change, GMAIL_ARCHIVE_VIEW, MailSource, RemoteFolder};
use hyperbox_core::contract::{Error, Result};
use hyperbox_migrate::file::message_key;

/// A message on the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub remote: String,
    /// `file::message_key` of its headers.
    pub key: String,
    /// The remote ids of its folders, as far as this page tells.
    pub folders: Vec<String>,
    pub flags: Flags,
    pub date: Timestamp,
    pub size: u64,
}

/// Messages for each page.
const PAGE: usize = 200;
/// A server that does not answer gets this many tries for one request.
const TRIES: u32 = 4;
/// The first wait before one more try; each next one is twice as long.
const WAIT: Duration = Duration::from_millis(if cfg!(test) { 1 } else { 2000 });
/// The longest wait before one more try.
const LONGEST_WAIT: Duration = Duration::from_secs(120);

/// The folders whose pages hold every message once, or as often as the server keeps a copy.
/// `labels`: the account is on the Gmail API, whose folders are labels.
pub fn folders_to_read(folders: &[RemoteFolder], labels: bool) -> Vec<String> {
    use FolderRole::*;
    let with = |roles: &[FolderRole]| -> Vec<String> {
        (folders.iter())
            .filter(|f| f.role.is_some_and(|r| roles.contains(&r)))
            .map(|f| f.remote_id.clone())
            .collect()
    };
    if labels {
        // Mail with the person's labels only is in the archive view too.
        let mut list = with(&[Inbox, Sent, Drafts, Trash, Spam]);
        list.push(GMAIL_ARCHIVE_VIEW.into());
        return list;
    }
    if folders.iter().any(|f| f.role == Some(All)) {
        return with(&[All, Trash, Spam]);
    }
    (folders.iter())
        .filter(|f| !matches!(f.role, Some(Starred | Important)))
        .map(|f| f.remote_id.clone())
        .collect()
}

/// Does `ask` again while the server is busy or does not answer, each time after a longer wait.
pub async fn patient<T, F: Future<Output = Result<T>>>(mut ask: impl FnMut() -> F) -> Result<T> {
    let mut tried = 0;
    loop {
        let error = match ask().await {
            Ok(done) => return Ok(done),
            Err(e) => e,
        };
        tried += 1;
        let Some(wait) = wait_after(&error, tried).filter(|_| tried < TRIES) else {
            return Err(error);
        };
        tokio::time::sleep(wait).await;
    }
}

/// How long to wait before the try after `tried` ones; `None` for an error that stays.
pub fn wait_after(error: &Error, tried: u32) -> Option<Duration> {
    let longer = WAIT * (1 << (tried.max(1) - 1).min(6));
    match error {
        Error::Offline(_) => Some(longer),
        Error::Server { retry_after, .. } => Some(
            retry_after
                .map_or(longer, Duration::from_secs)
                .min(LONGEST_WAIT),
        ),
        _ => None,
    }
}

/// Gives every message of `folder` to `page`, a page at a time, until `page` returns `false`. A
/// folder that is gone has none. An error means that the list is not complete.
pub async fn read_folder(
    source: &dyn MailSource,
    folder: &str,
    page: &mut (dyn FnMut(Vec<Listed>) -> bool + Send),
) -> Result<bool> {
    let mut from = None;
    let mut restarts = 0;
    loop {
        let started = tokio::time::Instant::now();
        let changes = match patient(|| source.folder_page(folder, from.as_ref(), PAGE)).await {
            Ok(changes) => changes,
            Err(Error::NotFound(_)) => return Ok(true),
            // The pages start again; the messages that were read come twice.
            Err(Error::CursorExpired(_)) if from.is_some() && restarts < 3 => {
                restarts += 1;
                from = None;
                continue;
            }
            Err(e) => return Err(e),
        };
        let listed = changes.changes.into_iter().filter_map(listed).collect();
        if !page(listed) {
            return Ok(false);
        }
        if !changes.more {
            return Ok(true);
        }
        if from.as_ref() == Some(&changes.cursor) {
            return Err(Error::Server {
                message: "The server repeated a page of the mail list.".into(),
                retry_after: None,
            });
        }
        from = Some(changes.cursor);
        // The person's own reads share this limit: they get part of it.
        tokio::time::sleep((started.elapsed() / 3).min(Duration::from_secs(5))).await;
    }
}

fn listed(change: Change) -> Option<Listed> {
    let (remote, folders, flags, received, raw, size) = match change {
        Change::Summary(m) => (
            m.remote_id,
            m.folders,
            m.flags,
            m.received,
            m.headers,
            m.size,
        ),
        Change::New(m) => {
            let size = m.raw.len() as u64;
            (m.remote_id, m.folders, m.flags, m.received, m.raw, size)
        }
        _ => return None,
    };
    let date = hyperbox_mime::headers::date(&raw).or(received).unwrap_or(0);
    Some(Listed {
        remote,
        key: message_key(&raw),
        folders,
        flags,
        date,
        size,
    })
}

/// Whether the account's folders are Gmail labels, on the Gmail API.
pub fn has_labels(account: &Account) -> bool {
    account.mail.backend == MailBackend::GmailRest
}
