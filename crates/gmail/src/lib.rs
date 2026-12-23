//! Hyperbox mail backend for Gmail: [`MailSource`] and [`MailSubmission`] over the Gmail REST API
//! v1 (docs/adr/0006, 0016).
//!
//! - `folders`: `labels.list`. The seven mailbox roles, four sidebar categories and user labels are Folders.
//! - `sync(None)`: anchor history with `users.getProfile` and queue the discovered labels.
//!   Alternate newest-first label pages with a complete mailbox scan including unlabelled,
//!   spam and trash messages. Both queries respect the configured window
//!   (`after:<window edge>`), and `messages.get format=metadata` for each Message, 8 at a time: a
//!   `Change::Summary` without the body (20 quota units, not 60). `sync(Some)`: `history.list`
//!   pages return new headers and labels. The cursor format is in module `cursor`.
//! - `body`: `messages.get format=raw` for a Summary, before the sync's requests in the quota.
//! - `folder_page`: an independent, foreground page of the selected mailbox, at any age.
//! - `older`: `messages.list` with `before:<window edge>` and metadata gets, page by page.
//! - `sync_total`: Google's estimate for the window's query, or the profile's total.
//! - `apply`: `messages.modify` for flag changes and moves, `messages.trash` for the trash.
//! - `send` ([`MailSubmission`]): `messages.send` with the raw message in base64url and the
//!   thread id of a reply. Gmail keeps the Sent copy: [`SentCopy::ServerKept`] with its id.
//! - `append`: `messages.insert` with the Folder label and the flag labels, dated by the Date
//!   header.
//! - `attachment`: `messages.get format=full` to find the part by its IMAP part path (module
//!   `parts`), then `messages.attachments.get`, or the inline data of a small part.
//!
//! Errors map to [`Error`] as module `error` says: 401 is `Auth`, 429 and 5xx are `Server` with
//! `retry_after`, other 4xx are `Rejected`, no answer is `Offline`. `sync` gives
//! [`Error::CursorExpired`] when Gmail has no history from the cursor any more (it keeps about a
//! week), when a page token is too old, or when the text is not a Gmail cursor.
//! Delivery reports [`Error::SendUnconfirmed`] when a POST may have been accepted, including
//! a lost reply, a 5xx response, or an unreadable success response.
//!
//! Every request asks the [`TokenSource`] for a token. No Qt, no store, no MIME parsing.

pub mod calendar;
mod cursor;
mod drafts;
mod error;
mod http;
mod labels;
mod parts;
mod quota;
#[cfg(test)]
mod quota_fake;
mod summary;
mod sync;
mod wire;

use std::sync::Arc;

use base64::Engine;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig, URL_SAFE};
use hyperbox_core::contract::model::{FlagChanges, Flags};
use hyperbox_core::contract::query::Query;
use hyperbox_core::contract::source::{
    Action, Applied, Change, Changes, DeltaKind, MailCapabilities, MailSource, MailSubmission,
    Priority, Progress, PushKind, RemoteFolder, SearchPage, SentCopy, SyncCursor, TokenSource,
};
use hyperbox_core::contract::{BoxFuture, Error, Result};
use hyperbox_net::Lane;

use crate::cursor::Cursor;
use crate::http::Api;
use crate::wire::{
    Attachment, InsertBody, LabelList, Message, Modify, Profile, SendAsList, SendBody,
};

/// The Gmail API root in production.
pub const DEFAULT_BASE_URL: &str = "https://gmail.googleapis.com";

/// Read-only folder-page target for Gmail's computed Archive mailbox.
pub use hyperbox_core::contract::source::GMAIL_ARCHIVE_VIEW as ARCHIVE_VIEW;

/// An address Gmail sends from, as [`GmailSource::send_as`] gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendAs {
    pub address: String,
    /// Empty when Gmail has none.
    pub name: String,
    /// The account's own address.
    pub primary: bool,
    /// Gmail's HTML; empty for none.
    pub signature: String,
    /// Gmail relays this address's mail through the alias's own SMTP server, which only
    /// Gmail's own sending does: mail for it goes through [`MailSubmission`], never
    /// smtp.gmail.com.
    pub own_server: bool,
}

/// A Gmail Account as a [`MailSource`].
pub struct GmailSource {
    api: Api,
    /// Days a full sync goes back; `None`: all mail.
    window: Option<u32>,
}

impl GmailSource {
    /// `base_url` is the API root: [`DEFAULT_BASE_URL`], or a fake server in tests. Fails with
    /// [`Error::Invalid`] when it is not a URL. A full sync brings all mail until
    /// [`GmailSource::with_window`].
    pub fn new(token: Arc<dyn TokenSource>, base_url: &str) -> Result<Self> {
        Ok(Self {
            api: Api::new(token, base_url)?,
            window: None,
        })
    }

    /// A full sync brings only the last `days` days (at least 1); older mail comes page by page
    /// from [`MailSource::older`].
    pub fn with_window(self, days: u32) -> Self {
        Self {
            window: Some(days.max(1)),
            ..self
        }
    }

    /// The address of the Google Account that the token belongs to (`users.getProfile`), so
    /// the app can check a new sign-in. A profile without an address is [`Error::Server`].
    pub async fn address(&self) -> Result<String> {
        let profile: Profile = self.api.get(&["profile"], &[]).await?;
        let address = profile.email_address.trim();
        if address.is_empty() {
            return Err(Error::Server {
                message: "Gmail sent a profile without an address".into(),
                retry_after: None,
            });
        }
        Ok(address.to_owned())
    }

    /// The addresses Gmail sends this account's mail from (`users.settings.sendAs.list`):
    /// the primary one first, then the verified aliases. Allowed by the full mail scope.
    pub async fn send_as(&self) -> Result<Vec<SendAs>> {
        let list: SendAsList = self.api.get(&["settings", "sendAs"], &[]).await?;
        let mut out: Vec<SendAs> = list
            .send_as
            .into_iter()
            .filter(|e| e.is_primary || e.verification_status.as_deref() != Some("pending"))
            .filter(|e| !e.send_as_email.trim().is_empty())
            .map(|e| SendAs {
                address: e.send_as_email.trim().to_owned(),
                name: e.display_name.trim().to_owned(),
                primary: e.is_primary,
                signature: e.signature,
                own_server: e.smtp_msa.is_some_and(|m| !m.host.trim().is_empty()),
            })
            .collect();
        out.sort_by_key(|s| !s.primary);
        Ok(out)
    }

    // The async bodies of the `MailSource` methods; the trait impl boxes them.

    async fn list_folders(&self) -> Result<Vec<RemoteFolder>> {
        let list: LabelList = self.api.get(&["labels"], &[]).await?;
        Ok(list.labels.iter().filter_map(labels::folder).collect())
    }

    async fn sync_changes(&self, since: Option<&SyncCursor>, limit: usize) -> Result<Changes> {
        // A first sync goes on only in the form it started with: a `full` cursor after a window
        // was set (or the other way round) starts again.
        match (since.map(Cursor::parse).transpose()?, self.window) {
            (None, days) => sync::start(&self.api, days, None, limit).await,
            (Some(Cursor::Folders(queue)), days) if queue.days == days => {
                sync::next(&self.api, queue, limit).await
            }
            (Some(Cursor::Full { history_id, page }), None) => {
                // Preserve a checkpoint made by an earlier unbounded listing.
                sync::resume_full(&self.api, history_id, page, limit).await
            }
            (
                Some(Cursor::Window {
                    days: Some(saved),
                    history_id,
                    after,
                    page,
                }),
                Some(days),
            ) if saved == days => {
                // The previous all-label query was identical; its opaque token is still usable.
                let edge = after.parse().map_err(|_| not_a_cursor("sync", since))?;
                sync::discover(
                    &self.api,
                    Some(days),
                    Some(edge),
                    history_id,
                    page,
                    false,
                    limit,
                )
                .await
            }
            (
                Some(Cursor::History {
                    days: saved,
                    history_id,
                    page,
                }),
                window,
            ) if saved == window => sync::history(&self.api, window, history_id, page, limit).await,
            // Older windowed versions used a plain history cursor and excluded spam and trash.
            // Backfill in place, retaining the start of history so changes during the migration replay.
            (
                Some(
                    Cursor::History { history_id, .. }
                    | Cursor::Window {
                        days: None,
                        history_id,
                        ..
                    },
                ),
                Some(days),
            ) => sync::start(&self.api, Some(days), Some(history_id), limit).await,
            _ => Err(not_a_cursor("sync", since)),
        }
    }

    async fn older_page(&self, from: Option<&SyncCursor>, limit: usize) -> Result<Changes> {
        let Some(window) = self.window else {
            return Ok(Changes {
                changes: Vec::new(),
                cursor: SyncCursor(String::new()),
                more: false,
            });
        };
        let from = match from.map(Cursor::parse).transpose()? {
            None => None,
            Some(Cursor::Older { before, page }) => Some((before, page)),
            Some(_) => return Err(not_a_cursor("older", from)),
        };
        sync::older(&self.api, window, from, limit).await
    }

    /// The bytes of one attachment. A person's request uses [`Lane::Now`]; a download
    /// ahead of need uses [`Lane::Background`], below the sync and every request a
    /// person waits for. `progress` follows the attachment's own request.
    async fn fetch_attachment_in(
        &self,
        lane: Lane,
        remote_id: &str,
        part: &str,
        progress: &Progress,
    ) -> Result<Vec<u8>> {
        let message: Message = self
            .api
            .get_in(lane, &["messages", remote_id], &[("format", "full")])
            .await?;
        let not_found = || Error::NotFound(format!("message {remote_id} has no part {part}"));
        let payload = message.payload.ok_or_else(not_found)?;
        let found = parts::find(&payload, part).ok_or_else(not_found)?;
        // A multipart container has no bytes of its own. An attached message/rfc822 has
        // children too, but Gmail gives it an attachmentId.
        if found
            .mime_type
            .to_ascii_lowercase()
            .starts_with("multipart/")
        {
            return Err(not_found());
        }
        let body = found.body.as_ref();
        let size = body.map_or(0, |b| b.size);
        let data = match (
            body.and_then(|b| b.attachment_id.as_deref()),
            body.and_then(|b| b.data.clone()),
        ) {
            (Some(id), _) => {
                progress(0, size);
                // The answer is JSON with the bytes in base64url: 4 characters for 3 bytes.
                let received = move |n: u64| progress((n.saturating_mul(3) / 4).min(size), size);
                let path = ["messages", remote_id, "attachments", id];
                self.api
                    .get_watched::<Attachment>(lane, &path, &received)
                    .await?
                    .data
            }
            (None, Some(data)) => data,
            (None, None) if !found.parts.is_empty() => return Err(not_found()),
            (None, None) => String::new(),
        };
        let bytes =
            decode(&data).map_err(|e| Error::Parse(format!("part {part} of {remote_id}: {e}")))?;
        let n = bytes.len() as u64;
        progress(n, n);
        Ok(bytes)
    }

    async fn apply_action(&self, action: &Action) -> Result<()> {
        let (remote_id, modify) = match action {
            Action::Trash { remote_id } => {
                return self.api.post_empty(&["messages", remote_id, "trash"]).await;
            }
            Action::SetFlags { remote_id, changes } => (remote_id, flags_modify(changes)),
            Action::Move {
                remote_id,
                add,
                remove,
            } => (
                remote_id,
                Modify {
                    add_label_ids: add.clone(),
                    remove_label_ids: remove.clone(),
                },
            ),
        };
        if modify.is_empty() {
            return Ok(());
        }
        let _: Message = self
            .api
            .post(&["messages", remote_id, "modify"], &[], &modify)
            .await?;
        Ok(())
    }

    async fn insert(&self, folder: &str, raw: &[u8], flags: Flags) -> Result<()> {
        let body = InsertBody {
            raw: URL_SAFE.encode(raw),
            label_ids: insert_labels(folder, flags),
        };
        // The Date header, not the time of the insert, orders the copy among the others.
        let query = [("internalDateSource", "dateHeader")];
        let _: Message = self.api.post(&["messages"], &query, &body).await?;
        Ok(())
    }

    async fn send_raw(&self, raw: &[u8], thread: Option<&str>) -> Result<SentCopy> {
        let body = SendBody {
            raw: URL_SAFE.encode(raw),
            thread_id: thread.map(str::to_owned),
        };
        let sent: Message = self.api.post(&["messages", "send"], &[], &body).await?;
        if sent.id.is_empty() {
            return Err(Error::SendUnconfirmed);
        }
        Ok(SentCopy::ServerKept(Some(sent.id)))
    }
}

/// A cursor of the other kind: from an older Hyperbox, or a mix-up. The engine starts again.
fn not_a_cursor(method: &str, cursor: Option<&SyncCursor>) -> Error {
    let text = cursor.map_or("", |c| c.0.as_str());
    Error::CursorExpired(format!("{text:?} is not a Gmail {method} cursor"))
}

/// The labels of an inserted copy: its Folder (none for the archive view: archived mail has no
/// label), and the labels that carry its flags. Gmail has no answered state; DRAFT comes only
/// from the drafts API.
fn insert_labels(folder: &str, flags: Flags) -> Vec<String> {
    let mut ids = Vec::new();
    if folder != ARCHIVE_VIEW {
        ids.push(folder.to_owned());
    }
    for (label, on) in [
        (labels::UNREAD, !flags.seen),
        (labels::STARRED, flags.starred),
    ] {
        if on && folder != label {
            ids.push(label.to_owned());
        }
    }
    ids
}

/// Only the flags that changed, as label changes. Gmail has no answered state, so `answered` is
/// not sent (the store keeps it locally).
fn flags_modify(changes: &FlagChanges) -> Modify {
    let mut m = Modify::default();
    let mut set = |label: &str, on: Option<bool>| {
        let list = match on {
            Some(true) => &mut m.add_label_ids,
            Some(false) => &mut m.remove_label_ids,
            None => return,
        };
        list.push(label.to_owned());
    };
    set(labels::UNREAD, changes.seen.map(|seen| !seen));
    set(labels::STARRED, changes.starred);
    m
}

/// base64url, with or without `=` padding (Gmail sends both).
fn decode(data: &str) -> std::result::Result<Vec<u8>, base64::DecodeError> {
    const LENIENT: GeneralPurpose = GeneralPurpose::new(
        &base64::alphabet::URL_SAFE,
        GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
    );
    LENIENT.decode(data)
}

impl MailSource for GmailSource {
    /// The Gmail API is the same for every account: nothing to ask the server.
    fn connect(&self) -> BoxFuture<'_, Result<MailCapabilities>> {
        Box::pin(std::future::ready(Ok(MailCapabilities {
            moves: true,
            object_ids: true,
            delta: DeltaKind::History,
            push: PushKind::None,
            server_search: true,
            draft_mirror: true,
            body_on_demand: true,
        })))
    }

    fn search<'a>(
        &'a self,
        query: &'a Query,
        limit: usize,
        _account_cursor: Option<&'a SyncCursor>,
        stored: &'a dyn hyperbox_core::contract::source::StoredMessages,
    ) -> BoxFuture<'a, Result<SearchPage>> {
        Box::pin(sync::search(&self.api, query, limit, stored))
    }

    fn folders(&self) -> BoxFuture<'_, Result<Vec<RemoteFolder>>> {
        Box::pin(self.list_folders())
    }

    fn sync<'a>(
        &'a self,
        since: Option<&'a SyncCursor>,
        limit: usize,
    ) -> BoxFuture<'a, Result<Changes>> {
        Box::pin(self.sync_changes(since, limit))
    }

    fn body<'a>(&'a self, remote_id: &'a str) -> BoxFuture<'a, Result<Vec<u8>>> {
        Box::pin(sync::body(&self.api, remote_id, Lane::Now))
    }

    fn prefetch_body<'a>(&'a self, remote_id: &'a str) -> BoxFuture<'a, Result<Vec<u8>>> {
        Box::pin(sync::body(&self.api, remote_id, Lane::Sync))
    }

    fn try_prefetch_body<'a>(
        &'a self,
        remote_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>>> {
        Box::pin(sync::try_body(&self.api, remote_id))
    }

    fn sync_total(&self) -> BoxFuture<'_, Result<Option<u64>>> {
        Box::pin(sync::total(&self.api, self.window))
    }

    fn sync_window(&self) -> Option<u32> {
        self.window
    }

    fn recheck_members<'a>(&'a self, ids: &'a [String]) -> BoxFuture<'a, Result<Vec<Change>>> {
        Box::pin(sync::recheck_members(&self.api, ids))
    }

    fn folder_page<'a>(
        &'a self,
        folder: &'a str,
        from: Option<&'a SyncCursor>,
        limit: usize,
    ) -> BoxFuture<'a, Result<Changes>> {
        Box::pin(sync::folder_page(&self.api, folder, from, limit))
    }

    fn older<'a>(
        &'a self,
        from: Option<&'a SyncCursor>,
        limit: usize,
    ) -> BoxFuture<'a, Result<Changes>> {
        Box::pin(self.older_page(from, limit))
    }

    fn attachment<'a>(
        &'a self,
        remote_id: &'a str,
        part: &'a str,
    ) -> BoxFuture<'a, Result<Vec<u8>>> {
        Box::pin(self.fetch_attachment_in(Lane::Now, remote_id, part, &|_, _| {}))
    }

    fn fetch_attachment<'a>(
        &'a self,
        remote_id: &'a str,
        part: &'a str,
        priority: Priority,
        progress: &'a Progress,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>>> {
        let lane = match priority {
            Priority::Now => Lane::Now,
            Priority::Background => Lane::Background,
        };
        Box::pin(async move {
            self.fetch_attachment_in(lane, remote_id, part, progress)
                .await
                .map(Some)
        })
    }

    /// Gmail ids never change.
    fn apply<'a>(&'a self, action: &'a Action) -> BoxFuture<'a, Result<Applied>> {
        Box::pin(async move { self.apply_action(action).await.map(|()| Applied::Unchanged) })
    }

    fn mirror_draft<'a>(
        &'a self,
        draft: &'a hyperbox_core::contract::source::DraftMirror,
        raw: Option<&'a [u8]>,
    ) -> BoxFuture<'a, Result<Option<String>>> {
        Box::pin(drafts::mirror(&self.api, draft, raw))
    }

    fn append<'a>(
        &'a self,
        folder: &'a str,
        raw: &'a [u8],
        flags: Flags,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.insert(folder, raw, flags))
    }
}

impl MailSubmission for GmailSource {
    fn send<'a>(
        &'a self,
        raw: &'a [u8],
        thread: Option<&'a str>,
    ) -> BoxFuture<'a, Result<SentCopy>> {
        Box::pin(self.send_raw(raw, thread))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_takes_padded_and_unpadded_base64url() {
        assert_eq!(decode("Pz8_").unwrap(), b"???");
        assert_eq!(decode("SGk=").unwrap(), b"Hi");
        assert_eq!(decode("SGk").unwrap(), b"Hi");
        assert!(decode("SGk+").is_err());
    }

    #[test]
    fn only_changed_flags_become_label_changes() {
        let read_starred = FlagChanges {
            seen: Some(true),
            starred: Some(true),
            answered: Some(true),
        };
        assert_eq!(
            flags_modify(&read_starred),
            Modify {
                add_label_ids: vec!["STARRED".into()],
                remove_label_ids: vec!["UNREAD".into()],
            }
        );
        let unread = FlagChanges {
            seen: Some(false),
            ..FlagChanges::default()
        };
        assert_eq!(
            flags_modify(&unread),
            Modify {
                add_label_ids: vec!["UNREAD".into()],
                remove_label_ids: vec![],
            }
        );
        let answered_only = FlagChanges {
            answered: Some(true),
            ..FlagChanges::default()
        };
        assert!(flags_modify(&answered_only).is_empty());
    }
}
