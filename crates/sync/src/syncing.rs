//! The sync side of an Account's loop: `folders`, then `sync` page by page into the store.

use std::collections::{HashMap, HashSet};

use hyperbox_core::contract::model::{
    AccountId, Flags, FolderId, FolderRole, MailBackend, MessageBody, MessageId, MessageMeta,
    Timestamp,
};
use hyperbox_core::contract::source::{Action, Change, SyncCursor};
use hyperbox_core::contract::store::Store;
use hyperbox_core::contract::{Error, Result};

use crate::account::Worker;
use crate::{Event, OutboxId, SyncedCopy};

use crate::db::State;
use crate::delta;
use crate::jobs::Marker;
use crate::outcomes::Landed;
use crate::queue::Older;

/// Changes asked for per `MailSource::sync` call.
const PAGE: usize = 50;
/// Messages asked for per `MailSource::older` call: 50 more for a list at its end (as Geary).
const OLDER_PAGE: usize = 50;
const DAY: i64 = 24 * 60 * 60;
/// Messages deleted per store call at the end of a full sync.
const SWEEP_CHUNK: usize = 500;

impl hyperbox_core::contract::source::StoredMessages for Worker {
    fn existing<'a>(
        &'a self,
        ids: &'a [String],
    ) -> hyperbox_core::contract::BoxFuture<'a, Result<HashSet<String>>> {
        Box::pin(async move {
            if ids.is_empty() {
                return Ok(HashSet::new());
            }
            let ids = ids.to_vec();
            let account = self.account;
            self.db
                .call(move |s| {
                    Ok(s.store
                        .existing_remote_ids(account, &ids)?
                        .into_iter()
                        .collect())
                })
                .await
        })
    }
}

impl Worker {
    /// Syncs until the server has no more changes.
    ///
    /// A full sync starts from `None` (a first sync, or after `CursorExpired`) and goes on only
    /// from its own cursor in the queue file, also after a restart, never from the Account's
    /// older cursor. It counts its progress and, when it reaches its end, removes the stored
    /// Messages it did not see.
    ///
    /// Between pages, due Outbox Messages and new jobs go first. Their errors do not stop the
    /// sync: the first one is returned after it.
    ///
    /// At the end of the run, first the holds made before the run are decided (`decide`), then
    /// a full sync sweeps: the sweep never runs between a hold and its decision.
    pub(crate) async fn sync(&self) -> Result<()> {
        let account = self.account;
        let setup = self.signals.page_gate.lock().await;
        let rechecks = self.db.call(move |s| s.queue.rechecks(account)).await?;
        if !rechecks.is_empty() {
            for ids in rechecks.chunks(PAGE) {
                let changes = self.source.recheck_actions(ids).await?;
                if changes.is_empty() {
                    continue;
                }
                let map = self.folders_for(&changes).await?;
                let steps = self.read_page(changes, map, Read::History).await?;
                let saved = self
                    .db
                    .call(move |s| save(s, account, steps, None, false, false))
                    .await?;
                if saved.changed {
                    self.emit(Event::ThreadsChanged { account });
                }
                self.report_copies(saved.copies);
            }
        }
        let (stored, resumed, markers, known) = self
            .db
            .call(move |s| {
                s.queue.start_reconciliation(account)?;
                // The holds made before this run: it saw the server after their moves.
                let markers = s.queue.markers(account)?;
                // Only to tell new Messages from known ones, and only when a hold waits.
                let known: HashSet<String> = if markers.is_empty() {
                    HashSet::new()
                } else {
                    s.store.remote_ids(account)?.into_iter().collect()
                };
                Ok((
                    s.store.cursor(account)?,
                    s.queue.full_sync(account)?,
                    markers,
                    known,
                ))
            })
            .await?;
        let collect = !markers.is_empty();
        let mut found: Vec<Found> = Vec::new();
        let mut full = match (resumed, stored) {
            (Some(_), _) => true,
            (None, Some(_)) => false,
            (None, None) => {
                self.db
                    .call(move |s| s.queue.begin_full_sync(account))
                    .await?;
                true
            }
        };
        self.set_phase(Some(crate::SyncPhase::Folders));
        let mut folders = self.refresh_folders().await?;
        drop(setup);
        self.set_phase(Some(if full {
            crate::SyncPhase::Headers
        } else {
            crate::SyncPhase::Changes
        }));
        // For the progress only: a failure leaves it out.
        let total = if full {
            self.source.sync_total().await.unwrap_or_else(|e| {
                log::info!("account {}: no sync total: {e}", account.0);
                None
            })
        } else {
            None
        };
        let mut restarted = false;
        let mut deferred = None;
        loop {
            let guard = self.signals.page_gate.lock().await;
            // A foreground IMAP page may have learned new UID aliases between background pages.
            let cursor = self.db.call(move |s| current_cursor(s, account)).await?;
            // An explicit open can interrupt a slow read. The checkpoint has not advanced.
            let page = tokio::select! {
                biased;
                () = self.signals.foreground_waiting.notified() => continue,
                page = self.source.sync(cursor.as_ref(), PAGE) => page,
            };
            let page = match page {
                // At most once per call, so a server that keeps refusing cannot loop.
                Err(Error::CursorExpired(reason)) if cursor.is_some() && !restarted => {
                    log::info!("account {}: full sync: {reason}", account.0);
                    self.db
                        .call(move |s| s.queue.begin_full_sync(account))
                        .await?;
                    (full, restarted) = (true, true);
                    self.set_phase(Some(crate::SyncPhase::Headers));
                    continue;
                }
                page => {
                    (self.sync_works).store(page.is_ok(), std::sync::atomic::Ordering::SeqCst);
                    page?
                }
            };
            // A partial page must advance its checkpoint. Retain the last durable page
            // and retry with backoff instead of spinning or sweeping an incomplete scan.
            if page.more && cursor.as_ref() == Some(&page.cursor) {
                return Err(Error::Server {
                    message: "The server repeated a sync page. Retrying shortly.".into(),
                    retry_after: None,
                });
            }
            if names_unknown_folders(&page.changes, &folders) {
                folders = self.refresh_folders().await?;
            }
            let map = folders.clone();
            let read = if full { Read::History } else { Read::Changes };
            let steps = self.read_page(page.changes, map, read).await?;
            let next = page.cursor.clone();
            let mut saved = self
                .db
                .call(move |s| save(s, account, steps, Some(&next), full, collect))
                .await?;
            found.extend(
                std::mem::take(&mut saved.found)
                    .into_iter()
                    .filter(|f| !known.contains(&f.remote_id)),
            );
            if saved.changed {
                self.emit(Event::ThreadsChanged { account });
            }
            if saved.calendar {
                self.signals.calendar_kick.notify_one();
            }
            report_arrivals(&self.events, account, saved.arrivals);
            self.report_copies(saved.copies);
            if let Some(messages) = saved.progress {
                self.emit(Event::SyncProgress {
                    account,
                    messages,
                    total,
                });
            }
            if !page.more {
                self.decide(markers, found).await?;
                if full {
                    self.sweep().await?;
                }
                return deferred.map_or(Ok(()), Err);
            }
            drop(guard);
            let due = self
                .next_local_work()
                .await?
                .is_some_and(|ms| ms <= self.clock.now_ms());
            if (self.signals.take_kick() || due)
                && let Err(e) = self.local_work().await
            {
                log::warn!("account {}: outbox or actions: {e}", account.0);
                deferred.get_or_insert(e);
            }
        }
    }

    /// The end of a full sync: removes the stored Messages it did not see (a changed IMAP
    /// UIDVALIDITY renames every Message), except Messages with jobs not done yet. In chunks,
    /// so app reads do not wait for one long store call.
    ///
    /// A full sync of a window of days (contract v8) did not list older mail, so only Messages
    /// dated a day inside the window can go: a Date header can be up to a day after the
    /// server's time (`hyperbox-mime`), and older mail from `older` pages stays.
    async fn sweep(&self) -> Result<()> {
        let account = self.account;
        let since = self
            .source
            .sync_window()
            .map(|days| self.clock.now_ms() / 1000 - i64::from(days) * DAY + DAY);
        let unseen = self
            .db
            .call(move |s| {
                let seen = s.queue.seen(account)?;
                let mut ids = match since {
                    Some(since) => s.store.remote_ids_since(account, since)?,
                    None => s.store.remote_ids(account)?,
                };
                ids.retain(|id| !seen.contains(id));
                Ok(ids)
            })
            .await?;
        let mut removed = false;
        for chunk in unseen.chunks(SWEEP_CHUNK) {
            let chunk = chunk.to_vec();
            removed |= self
                .db
                .call(move |s| sweep_chunk(s, account, &chunk))
                .await?;
        }
        self.db
            .call(move |s| s.queue.end_full_sync(account))
            .await?;
        if removed {
            self.emit(Event::ThreadsChanged { account });
        }
        Ok(())
    }

    /// Decides the holds made before this run. A held Message's jobs go on with the one
    /// Message that is new in this run, has its Message-ID and is in the move's destination
    /// Folder; their changes are put on that Message in the store too. With none or several,
    /// the jobs are dropped and reported.
    async fn decide(&self, markers: Vec<Marker>, found: Vec<Found>) -> Result<()> {
        if markers.is_empty() {
            return Ok(());
        }
        let account = self.account;
        let (released, dropped) = self
            .db
            .call(move |s| {
                let folders = s.store.folders(account)?;
                let trash = folders
                    .iter()
                    .find(|f| f.role == Some(FolderRole::Trash))
                    .map(|f| f.id);
                let ids: HashMap<String, FolderId> =
                    folders.into_iter().map(|f| (f.remote_id, f.id)).collect();
                let (mut released, mut dropped) = (false, 0);
                for marker in markers {
                    let destination = marker.folder.as_ref().and_then(|f| ids.get(f));
                    let matches: Vec<&Found> = found
                        .iter()
                        .filter(|f| {
                            marker.header.as_ref() == Some(&f.header)
                                && destination.is_some_and(|d| f.folders.contains(d))
                        })
                        .collect();
                    let [one] = matches[..] else {
                        dropped += s.queue.drop_held(account, &marker)?.len();
                        continue;
                    };
                    let jobs = s.queue.release(account, &marker, &one.remote_id)?;
                    released |= !jobs.is_empty();
                    s.queue.observe_flags(account, &one.remote_id, one.flags)?;
                    s.queue
                        .observe_folders(account, &one.remote_id, &one.folders)?;
                    let flags = delta::flags_after(one.flags, &jobs);
                    let on = delta::folders_after(one.folders.clone(), &jobs, &ids, trash);
                    for done in [
                        s.store.set_flags(account, &one.remote_id, flags),
                        s.store.set_message_folders(account, &one.remote_id, &on),
                    ] {
                        match done {
                            Ok(()) | Err(Error::NotFound(_)) => {}
                            Err(e) => return Err(e),
                        }
                    }
                }
                Ok((released, dropped))
            })
            .await?;
        if released {
            self.emit(Event::ThreadsChanged { account });
            self.signals.kick();
        }
        if dropped > 0 {
            log::warn!(
                "account {}: {dropped} actions for a moved message were not sent",
                account.0
            );
            self.emit(Event::ActionFailed {
                account,
                error: Error::Rejected(
                    "Hyperbox could not apply your changes to a message that the server moved. \
                     The message shows the server's state again after the next sync."
                        .into(),
                ),
            });
        }
        Ok(())
    }

    /// Loads one page of older mail when the app asked for it (contract v8). It waits while a
    /// full sync runs (the list is not complete yet). A failure that a retry can fix asks again
    /// at the next round; the app hears of every page and every other failure.
    pub(crate) async fn older_work(&self) {
        if !self.signals.take_older() {
            return;
        }
        let account = self.account;
        let outcome = match self.older_page().await {
            Ok(None) => {
                self.signals
                    .older
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                return;
            }
            Ok(Some(more)) => Ok(more),
            Err(e) if e.is_transient() || matches!(e, Error::Auth(_)) => {
                log::info!("account {}: older mail waits: {e}", account.0);
                self.signals
                    .older
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                Err(e)
            }
            Err(e) => {
                log::warn!("account {}: older mail: {e}", account.0);
                Err(e)
            }
        };
        self.emit(Event::Older { account, outcome });
    }

    /// One foreground window. Save headers before publishing the new IMAP identity map.
    pub(crate) async fn foreground_page(
        &self,
        folder: &str,
        from: Option<&SyncCursor>,
    ) -> Result<Option<SyncCursor>> {
        let mut selection = self.signals.folder_changes();
        let opening = selection.borrow_and_update().clone();
        if opening.as_ref().is_none_or(|(name, _)| name != folder) {
            return Ok(None);
        }
        let acquire = self.signals.page_gate.clone().lock_owned();
        tokio::pin!(acquire);
        // Join the fair lock queue before asking the background read to yield.
        let guard = tokio::select! {
            biased;
            guard = &mut acquire => guard,
            () = std::future::ready(()) => {
                self.signals.foreground_waiting.notify_one();
                tokio::select! {
                    _ = selection.changed() => return Ok(None),
                    guard = acquire => guard,
                }
            }
        };
        let account = self.account;
        match self.state() {
            Some(crate::AccountState::Offline(e) | crate::AccountState::Failed(e)) => {
                return Err(e);
            }
            Some(crate::AccountState::SignInNeeded) => {
                return Err(Error::Auth("Sign in to refresh this folder.".into()));
            }
            Some(crate::AccountState::Blocked { reason, help }) => {
                return Err(Error::Blocked { reason, help });
            }
            _ => {}
        }
        let current = self.db.call(move |s| current_cursor(s, account)).await?;
        let request = |from| {
            self.source
                .folder_page_cached(folder, from, OLDER_PAGE, current.as_ref(), self)
        };
        let read = async {
            match request(from).await {
                Err(Error::CursorExpired(_)) if from.is_some() => request(None).await,
                result => result,
            }
        };
        let (mut page, replacement) = tokio::select! {
            biased;
            _ = selection.changed() => return Ok(None),
            result = read => result?,
        };
        if replacement.is_none()
            && !page
                .changes
                .iter()
                .all(|c| matches!(c, Change::Summary(_) | Change::New(_)))
        {
            return Err(Error::Invalid(
                "A folder page contained a change outside its window.".into(),
            ));
        }
        if from.is_none() && replacement.is_none() {
            let id = folder.to_owned();
            let limit = if page.more {
                page.changes.len().clamp(1, OLDER_PAGE)
            } else {
                OLDER_PAGE
            };
            let cached = self
                .db
                .call(move |s| s.store.folder_head(account, &id, limit as u32))
                .await?;
            let present: HashSet<_> = page
                .changes
                .iter()
                .filter_map(|change| match change {
                    Change::New(m) => Some(m.remote_id.as_str()),
                    Change::Summary(m) => Some(m.remote_id.as_str()),
                    _ => None,
                })
                .collect();
            let absent: Vec<_> = cached
                .into_iter()
                .filter(|id| !present.contains(id.as_str()))
                .collect();
            if !absent.is_empty() {
                let confirmed = tokio::select! {
                    biased;
                    _ = selection.changed() => return Ok(None),
                    result = self.source.recheck_members(&absent) => result?,
                };
                page.changes.extend(confirmed);
            }
        }
        let folders = self.folders_for(&page.changes).await?;
        let read = if from.is_none() {
            Read::Head
        } else {
            Read::History
        };
        let steps = self.read_page(page.changes, folders, read).await?;
        let check_history = from.is_none() && replacement.is_none() && current.is_some();
        let events = self.events.clone();
        let (changed, copies) = self
            .db
            .call(move |s| {
                // A folder switch may cancel the IDLE observer while this blocking write runs.
                // Keep the gate until both the messages and their identity map are durable.
                let _guard = guard;
                let saved = save_folder(s, account, steps, current.is_none(), replacement)?;
                report_arrivals(&events, account, saved.arrivals);
                Ok((saved.changed, saved.copies))
            })
            .await?;
        if changed {
            self.emit(Event::ThreadsChanged { account });
        }
        self.report_copies(copies);
        // Gmail membership removals arrive through history. Catch them on warm opens as well.
        if check_history && self.state() == Some(crate::AccountState::Idle) {
            self.signals.wake.notify_one();
        }
        let active = selection.borrow();
        if from.is_none() && *active == opening {
            let opened = opening;
            self.signals.ready_folder.send_if_modified(|ready| {
                if *ready == opened {
                    return false;
                }
                *ready = opened;
                true
            });
        }
        Ok(page.more.then_some(page.cursor))
    }

    /// One page of older mail into the store. `None` while a full sync runs; else whether more
    /// older mail is on the server.
    async fn older_page(&self) -> Result<Option<bool>> {
        let _guard = self.signals.page_gate.lock().await;
        let account = self.account;
        let (syncing, from) = self
            .db
            .call(move |s| {
                let syncing =
                    s.queue.full_sync(account)?.is_some() || s.store.cursor(account)?.is_none();
                Ok((syncing, s.queue.older(account)?))
            })
            .await?;
        let from = match from {
            _ if syncing => return Ok(None),
            Older::Done => return Ok(Some(false)),
            Older::From(from) => from,
        };
        let page = match self.source.older(from.as_ref(), OLDER_PAGE).await {
            Err(Error::CursorExpired(reason)) if from.is_some() => {
                log::info!("account {}: older mail from the start: {reason}", account.0);
                self.source.older(None, OLDER_PAGE).await?
            }
            page => page?,
        };
        let folders = self.folders_for(&page.changes).await?;
        let steps = self.read_page(page.changes, folders, Read::History).await?;
        let (cursor, more) = (page.cursor, page.more);
        let saved = self
            .db
            .call(move |s| {
                let saved = save(s, account, steps, None, false, false)?;
                s.queue.set_older(account, &cursor, !more)?;
                Ok(saved)
            })
            .await?;
        if saved.changed {
            self.emit(Event::ThreadsChanged { account });
        }
        self.report_copies(saved.copies);
        Ok(Some(more))
    }

    /// The Folders from the store, or from the server when `changes` name one the store does
    /// not have; remote id → local id.
    async fn folders_for(&self, changes: &[Change]) -> Result<HashMap<String, FolderId>> {
        let account = self.account;
        let stored: HashMap<String, FolderId> = self
            .db
            .call(move |s| s.store.folders(account))
            .await?
            .into_iter()
            .map(|f| (f.remote_id, f.id))
            .collect();
        if names_unknown_folders(changes, &stored) {
            return self.refresh_folders().await;
        }
        Ok(stored)
    }

    pub(crate) async fn search_page(
        &self,
        query: &hyperbox_core::contract::query::Query,
        limit: usize,
    ) -> Result<(Vec<hyperbox_core::contract::model::ThreadId>, bool)> {
        let account = self.account;
        // Join the foreground queue before asking a background network read to yield.
        let acquire = self.signals.page_gate.clone().lock_owned();
        tokio::pin!(acquire);
        let guard = tokio::select! {
            biased;
            guard = &mut acquire => guard,
            () = std::future::ready(()) => {
                self.signals.foreground_waiting.notify_one();
                acquire.await
            }
        };
        // Check after acquiring the gate. Two readers opening the same search share
        // the first successful download, even when both saw a miss before queuing.
        let key = query.clone();
        let cached = self
            .db
            .call(move |s| s.store.cached_search(account, &key))
            .await?;
        if let Some(page) = &cached
            && crate::search::fresh(page, &self.clock)
            && (page.limit >= limit || !page.more)
        {
            let more = page.more || page.remote_ids.len() > limit;
            let ids = page
                .remote_ids
                .iter()
                .take(limit)
                .cloned()
                .collect::<Vec<_>>();
            let hits = self
                .db
                .call(move |s| s.store.threads_for_remote(account, &ids))
                .await?;
            return Ok((hits, more));
        }
        match self.state() {
            Some(crate::AccountState::Offline(e) | crate::AccountState::Failed(e)) => {
                return Err(e);
            }
            Some(crate::AccountState::SignInNeeded) => {
                return Err(Error::Auth("Sign in to search this account.".into()));
            }
            Some(crate::AccountState::Blocked { reason, help }) => {
                return Err(Error::Blocked { reason, help });
            }
            _ => {}
        }
        let current = self.db.call(move |s| current_cursor(s, account)).await?;
        let page = self
            .source
            .search(query, limit, current.as_ref(), self)
            .await?;
        let parsed = if page.messages.is_empty() {
            ParsedPage::default()
        } else {
            let changes = page
                .messages
                .into_iter()
                .map(Change::Summary)
                .collect::<Vec<_>>();
            let folders = self.folders_for(&changes).await?;
            self.read_page(changes, folders, Read::History).await?
        };
        let key = query.clone();
        let more = page.more;
        let result = hyperbox_core::contract::store::CachedSearch {
            remote_ids: page.remote_ids,
            fetched_at: self.clock.now_ms() / 1000,
            limit,
            more,
        };
        let (changed, copies, hits) = self
            .db
            .call(move |s| {
                let _guard = guard;
                let (changed, copies) = if !parsed.steps.is_empty() || page.identity_state.is_some()
                {
                    let saved =
                        save_folder(s, account, parsed, current.is_none(), page.identity_state)?;
                    (saved.changed, saved.copies)
                } else {
                    (false, Vec::new())
                };
                // A foreground search can see mail outside an active backfill's window.
                // Reused hits carry no summary step but still belong to the account.
                if !result.remote_ids.is_empty() && s.queue.full_sync(account)?.is_some() {
                    s.queue
                        .protect_seen(account, result.remote_ids.iter().map(String::as_str))?;
                }
                let hits = s.store.threads_for_remote(account, &result.remote_ids)?;
                s.store.save_search(account, &key, &result)?;
                Ok((changed, copies, hits))
            })
            .await?;
        if changed {
            self.emit(Event::ThreadsChanged { account });
        }
        self.report_copies(copies);
        Ok((hits, more))
    }

    /// Parses a page, with the real people of the mail that came through an alias.
    async fn read_page(
        &self,
        changes: Vec<Change>,
        folders: HashMap<String, FolderId>,
        read: Read,
    ) -> Result<ParsedPage> {
        let account = self.account;
        let mut page =
            tokio::task::spawn_blocking(move || parse_page(account, changes, &folders, read))
                .await
                .map_err(|e| Error::Storage(format!("a parse task stopped: {e}")))?;
        if let Some(names) = &self.names {
            let mails = page.steps.iter_mut().filter_map(|step| match step {
                Step::Save(m) => Some(&mut m.0),
                _ => None,
            });
            names.translate(account, mails.collect()).await;
        }
        Ok(page)
    }

    /// The server's Folders into the store; returns remote id → local id.
    async fn refresh_folders(&self) -> Result<HashMap<String, FolderId>> {
        let account = self.account;
        let remote = self.source.folders().await?;
        let (saved, changed) = self
            .db
            .call(move |s| {
                let before = s.store.folders(account)?;
                let saved = s.store.set_folders(account, &remote)?;
                let mut by_id = saved.clone();
                by_id.sort_by_key(|f| f.id.0);
                let changed = before != by_id;
                Ok((saved, changed))
            })
            .await?;
        if changed {
            self.emit(Event::ThreadsChanged { account });
        }
        Ok(saved.into_iter().map(|f| (f.remote_id, f.id)).collect())
    }
}

fn report_arrivals(
    events: &tokio::sync::broadcast::Sender<Event>,
    account: AccountId,
    messages: Vec<(MessageId, Option<Timestamp>)>,
) {
    if !messages.is_empty() {
        let _ = events.send(Event::NewMail { account, messages });
    }
}

impl Worker {
    /// After the store call of a page: the server's copies of sent Messages that it saved.
    fn report_copies(&self, copies: Vec<(OutboxId, SyncedCopy)>) {
        for (outbox, copy) in copies {
            self.emit(Event::SentCopy {
                account: self.account,
                outbox,
                message: copy.message,
                thread: copy.thread,
            });
        }
    }
}

fn save_folder(
    s: &mut State,
    account: AccountId,
    mut page: ParsedPage,
    first: bool,
    replacement: Option<SyncCursor>,
) -> Result<Saved> {
    // A foreground open can win the race with the first background sync.
    let mut full = s.queue.full_sync(account)?.is_some();
    if first && !full {
        s.queue.begin_full_sync(account)?;
        full = true;
    }
    if full {
        page.arrivals.clear();
        s.queue.protect_seen(
            account,
            page.steps.iter().filter_map(|step| match step {
                Step::Save(m) => Some(m.0.remote_id.as_str()),
                Step::Skipped(id) | Step::Folders(id, _) | Step::Flags(id, _) => Some(id.as_str()),
                Step::Delete(_) => None,
            }),
        )?;
    }
    let saved = save(s, account, page, None, false, false)?;
    if let Some(cursor) = replacement {
        if full {
            s.queue.add_seen(account, [], &cursor)?;
        }
        s.store.set_cursor(account, &cursor)?;
    }
    Ok(saved)
}

fn current_cursor(s: &State, account: AccountId) -> Result<Option<SyncCursor>> {
    match s.queue.full_sync(account)? {
        Some(cursor) => Ok(cursor),
        None => s.store.cursor(account),
    }
}

/// A server change, parsed and mapped to local Folder ids.
enum Step {
    Save(Box<(MessageMeta, MessageBody)>),
    /// A new Message that cannot be parsed: logged, not saved, but seen by a full sync.
    Skipped(String),
    Flags(String, Flags),
    Folders(String, Vec<FolderId>),
    Delete(String),
}

fn names_unknown_folders(changes: &[Change], known: &HashMap<String, FolderId>) -> bool {
    changes.iter().any(|c| match c {
        Change::New(m) => m.folders.iter().any(|f| !known.contains_key(f)),
        Change::Summary(m) => m.folders.iter().any(|f| !known.contains_key(f)),
        Change::Folders { folders, .. } => folders.iter().any(|f| !known.contains_key(f)),
        _ => false,
    })
}

#[derive(Clone, Copy)]
enum Read {
    /// Account deltas can contain raw deliveries as well as provider-marked summaries.
    Changes,
    /// Only the provider knows whether an item in the current folder head actually arrived.
    Head,
    History,
}

#[derive(Default)]
struct ParsedPage {
    steps: Vec<Step>,
    arrivals: HashMap<String, Option<Timestamp>>,
    /// The iMIP parts of the new Messages.
    invitations: Vec<crate::invitations::Mail>,
}

/// Parses new Messages. One that cannot be parsed is skipped and logged; the batch goes on.
fn parse_page(
    account: AccountId,
    changes: Vec<Change>,
    folders: &HashMap<String, FolderId>,
    read: Read,
) -> ParsedPage {
    let ids = |names: &[String]| -> Vec<FolderId> {
        names
            .iter()
            .filter_map(|n| folders.get(n).copied())
            .collect()
    };
    let mut arrivals = HashMap::new();
    let mut invitations = Vec::new();
    let steps = changes
        .into_iter()
        .map(|change| match change {
            Change::New(m) => {
                if matches!(read, Read::Changes) {
                    arrivals.insert(m.remote_id.clone(), m.received);
                }
                match hyperbox_mime::parse(&m.raw, account, &m.remote_id, m.received) {
                    Ok((mut meta, body)) => {
                        let id = meta.message_id.as_deref();
                        invitations.extend(crate::invitations::Mail::of(
                            &m.raw,
                            id,
                            &meta.from.email,
                            &m.remote_id,
                        ));
                        meta.flags = m.flags;
                        meta.provider_thread = m.provider_thread;
                        meta.folders = ids(&m.folders);
                        Step::Save(Box::new((meta, body)))
                    }
                    Err(e) => {
                        log::warn!("account {}: skipped a message: {e}", account.0);
                        Step::Skipped(m.remote_id)
                    }
                }
            }
            // The headers parse like a whole message; the server gives the snippet and size.
            Change::Summary(m) => {
                if m.arrived && !matches!(read, Read::History) {
                    arrivals.insert(m.remote_id.clone(), m.received);
                }
                match hyperbox_mime::parse(&m.headers, account, &m.remote_id, m.received) {
                    Ok((mut meta, _)) => {
                        meta.flags = m.flags;
                        meta.provider_thread = m.provider_thread;
                        meta.folders = ids(&m.folders);
                        meta.snippet = m.snippet;
                        meta.size = m.size;
                        meta.attachments = Vec::new();
                        let body = MessageBody {
                            missing: true,
                            ..MessageBody::default()
                        };
                        Step::Save(Box::new((meta, body)))
                    }
                    Err(e) => {
                        log::warn!("account {}: skipped a message: {e}", account.0);
                        Step::Skipped(m.remote_id)
                    }
                }
            }
            Change::Flags { remote_id, flags } => Step::Flags(remote_id, flags),
            Change::Folders { remote_id, folders } => Step::Folders(remote_id, ids(&folders)),
            Change::Deleted { remote_id } => Step::Delete(remote_id),
        })
        .collect();
    ParsedPage {
        steps,
        arrivals,
        invitations,
    }
}

/// A Message with a Message-ID saved by this run: a candidate for a held Message.
struct Found {
    header: String,
    remote_id: String,
    folders: Vec<FolderId>,
    flags: Flags,
}

#[derive(Default)]
struct Saved {
    changed: bool,
    arrivals: Vec<(MessageId, Option<Timestamp>)>,
    /// The Messages saved, when the run looks for held Messages.
    found: Vec<Found>,
    /// Messages saved so far by a full sync.
    progress: Option<u64>,
    /// An invitation queued a change of the account's calendar.
    calendar: bool,
    /// The server's copies of Messages this run sent, by Outbox row (`copies`).
    copies: Vec<(OutboxId, SyncedCopy)>,
}

/// Saves one page in order, new Messages in batches, then the cursor (after its batch:
/// at-least-once, and upserts repeat safely). A page of older mail has no sync cursor.
///
/// A Message with jobs the server has not done yet gets the server's state with those jobs
/// put on top (`delta`), so the sync neither undoes a local change nor loses a server change
/// to something else. With `collect`, it returns the saved Messages for the hold decision.
fn save(
    s: &mut State,
    account: AccountId,
    page: ParsedPage,
    cursor: Option<&SyncCursor>,
    full: bool,
    collect: bool,
) -> Result<Saved> {
    // After a move to Graph, before the jobs and the batch read the ids (`moving.rs`).
    let rekeyed = {
        let messages: Vec<(&str, &str, &[FolderId])> = page
            .steps
            .iter()
            .filter_map(|step| match step {
                Step::Save(m) => {
                    m.0.message_id
                        .as_deref()
                        .map(|header| (m.0.remote_id.as_str(), header, m.0.folders.as_slice()))
                }
                _ => None,
            })
            .collect();
        crate::moving::rekey_left(s, account, &messages)?
    };
    let pending = s.queue.pending_actions(account)?;
    let rechecks: HashSet<String> = s.queue.rechecks(account)?.into_iter().collect();
    let mut observed = Vec::new();
    let folder_list = s.store.folders(account)?;
    let inbox = folder_list
        .iter()
        .find(|f| f.role == Some(FolderRole::Inbox))
        .map(|f| f.id);
    let trash = folder_list
        .iter()
        .find(|f| f.role == Some(FolderRole::Trash))
        .map(|f| f.id);
    let sent = folder_list
        .iter()
        .find(|f| f.role == Some(FolderRole::Sent))
        .map(|f| f.id);
    let drafts = folder_list
        .iter()
        .find(|f| f.role == Some(FolderRole::Drafts))
        .map(|f| f.id);
    // Only an Account that sent Messages in the last day looks for their copies.
    let sought = s.queue.outcomes.looks_for(account);
    let mut landed: Vec<MessageId> = Vec::new();
    let ids: HashMap<String, FolderId> = folder_list
        .into_iter()
        .map(|f| (f.remote_id, f.id))
        .collect();
    let on_top =
        |remote_id: &str| -> &[Action] { pending.get(remote_id).map_or(&[], Vec::as_slice) };

    let store = s.store.as_mut();
    let mut saved = Saved {
        changed: rekeyed,
        ..Saved::default()
    };
    let mut seen = Vec::new();
    let mut count = 0;
    let mut batch = Vec::new();
    let mut candidates = page.arrivals;
    if !candidates.is_empty() {
        let ids = candidates.keys().cloned().collect::<Vec<_>>();
        for known in store.existing_remote_ids(account, &ids)? {
            candidates.remove(&known);
        }
    }
    let mut upsert =
        |store: &mut dyn Store, batch: &mut Vec<(MessageMeta, MessageBody)>| -> Result<u64> {
            if batch.is_empty() {
                return Ok(0);
            }
            let ids = store.upsert_messages(batch)?;
            let count = batch.len() as u64;
            for ((meta, _), id) in batch.drain(..).zip(ids) {
                if sought.as_ref().is_some_and(|sought| {
                    sought.wants(meta.message_id.as_deref(), meta.in_reply_to.as_deref())
                }) {
                    landed.push(id);
                }
                if let Some(received) = candidates.remove(&meta.remote_id)
                    && inbox.is_some_and(|folder| meta.folders.contains(&folder))
                    && !meta.flags.seen
                {
                    saved.arrivals.push((id, received));
                }
            }
            Ok(count)
        };
    for step in page.steps {
        let done = match step {
            Step::Save(m) => {
                let (mut meta, body) = *m;
                if rechecks.contains(&meta.remote_id) {
                    observed.push((meta.remote_id.clone(), None));
                }
                let jobs = on_top(&meta.remote_id);
                if !jobs.is_empty() {
                    s.queue
                        .observe_flags(account, &meta.remote_id, meta.flags)?;
                    s.queue
                        .observe_folders(account, &meta.remote_id, &meta.folders)?;
                }
                meta.flags = delta::flags_after(meta.flags, jobs);
                meta.folders = delta::folders_after(meta.folders, jobs, &ids, trash);
                if full {
                    seen.push((meta.remote_id.clone(), true));
                }
                if collect && let Some(header) = &meta.message_id {
                    saved.found.push(Found {
                        header: header.clone(),
                        remote_id: meta.remote_id.clone(),
                        folders: meta.folders.clone(),
                        flags: meta.flags,
                    });
                }
                let body = crate::sent_bodies::fill(&s.queue.conn, account, sent, &mut meta, body)?;
                crate::sent_bodies::apply_parts(&s.queue.conn, account, sent, &mut meta, &body)?;
                batch.push((meta, body));
                continue;
            }
            Step::Skipped(remote_id) => {
                if full {
                    seen.push((remote_id, false));
                }
                continue;
            }
            Step::Flags(remote_id, flags) => {
                count += upsert(store, &mut batch)?;
                if !on_top(&remote_id).is_empty() || rechecks.contains(&remote_id) {
                    s.queue.observe_flags(account, &remote_id, flags)?;
                }
                if rechecks.contains(&remote_id) {
                    observed.push((remote_id.clone(), Some("flags")));
                }
                let flags = delta::flags_after(flags, on_top(&remote_id));
                store.set_flags(account, &remote_id, flags)
            }
            Step::Folders(remote_id, folders) => {
                count += upsert(store, &mut batch)?;
                if !on_top(&remote_id).is_empty() || rechecks.contains(&remote_id) {
                    s.queue.observe_folders(account, &remote_id, &folders)?;
                }
                if rechecks.contains(&remote_id) {
                    observed.push((remote_id.clone(), Some("folders")));
                }
                let folders = delta::folders_after(folders, on_top(&remote_id), &ids, trash);
                store.set_message_folders(account, &remote_id, &folders)
            }
            Step::Delete(remote_id) => {
                count += upsert(store, &mut batch)?;
                if rechecks.contains(&remote_id) {
                    observed.push((remote_id.clone(), None));
                }
                store.delete_message(account, &remote_id)
            }
        };
        match done {
            Ok(()) => saved.changed = true,
            // A change for a Message the store does not have.
            Err(Error::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
    }
    count += upsert(store, &mut batch)?;
    saved.changed |= count > 0;
    saved.copies = copies(s, account, landed, sent, drafts);
    for (remote, kind) in observed {
        s.queue.observed(account, &remote, kind)?;
    }
    // Before the cursor: a failure here reads the page again.
    if !page.invitations.is_empty() {
        let record = crate::local::account(s.store.as_ref(), account)?;
        let trusted = crate::invitations::trusted_server(&record);
        let now = crate::invitations::wall_ms();
        for mail in &page.invitations {
            saved.calendar |=
                crate::invitations::receive(s, account, &record.address, trusted, mail, now)?;
        }
    }
    let Some(cursor) = cursor else {
        return Ok(saved);
    };
    if full {
        saved.progress = Some(s.queue.add_seen(
            account,
            seen.iter().map(|(id, parsed)| (id.as_str(), *parsed)),
            cursor,
        )?);
    }
    s.store.set_cursor(account, cursor)?;
    Ok(saved)
}

/// Names the server's copy of each Message the Account sent among `landed`, the Messages a page
/// saved, as the store has them once the whole page is in. Only reads the store: a read that
/// fails is logged and costs only that name.
fn copies(
    s: &mut State,
    account: AccountId,
    mut landed: Vec<MessageId>,
    sent: Option<FolderId>,
    drafts: Option<FolderId>,
) -> Vec<(OutboxId, SyncedCopy)> {
    if landed.is_empty() {
        return Vec::new();
    }
    landed.sort();
    landed.dedup();
    let State { store, queue } = s;
    let found: Vec<Landed> = landed
        .into_iter()
        .filter_map(|id| match store.message(id) {
            Ok((thread, meta, body)) => Some(Landed {
                id,
                thread,
                draft: meta.flags.draft || drafts.is_some_and(|f| meta.folders.contains(&f)),
                in_sent: sent.is_some_and(|f| meta.folders.contains(&f)),
                message_id: meta.message_id,
                in_reply_to: meta.in_reply_to,
                from: meta.from.email,
                subject: meta.subject,
                date: meta.date,
                body_missing: body.missing,
            }),
            // A later change of the page deleted it.
            Err(Error::NotFound(_)) => None,
            Err(e) => {
                log::warn!("account {}: a saved message did not read: {e}", account.0);
                None
            }
        })
        .collect();
    let mut own: Option<HashSet<String>> = None;
    queue.outcomes.note_copies(account, &found, |address| {
        own.get_or_insert_with(|| own_addresses(store.as_ref(), account))
            .contains(&address.to_lowercase())
    })
}

/// The Account's address and identities, in lower case.
fn own_addresses(store: &dyn Store, account: AccountId) -> HashSet<String> {
    match crate::local::account(store, account) {
        Ok(record) => std::iter::once(record.address)
            .chain(record.identities.into_iter().map(|i| i.address.email))
            .map(|a| a.to_lowercase())
            .collect(),
        Err(e) => {
            log::warn!("account {}: its addresses did not read: {e}", account.0);
            HashSet::new()
        }
    }
}

/// Deletes these stored Messages, except the ones that got a job since the list was made.
/// Returns whether it removed any.
fn sweep_chunk(s: &mut State, account: AccountId, remote_ids: &[String]) -> Result<bool> {
    let pending: HashSet<String> = s.queue.pending(account)?;
    let profile = crate::local::account(s.store.as_ref(), account)?;
    // Labels over IMAP: each label is a mailbox, and the server can hide some of them. The
    // Gmail API lists every Message, so its scan is complete.
    let labels_over_imap =
        profile.semantics.labels && matches!(profile.mail.backend, MailBackend::Imap(_));
    let partial_gmail = if labels_over_imap {
        let folders = s.store.folders(account)?;
        [FolderRole::All, FolderRole::Spam, FolderRole::Trash]
            .iter()
            .any(|role| !folders.iter().any(|f| f.role == Some(*role)))
    } else {
        false
    };
    let mut removed = false;
    for remote_id in remote_ids.iter().filter(|id| !pending.contains(*id)) {
        // Gmail can hide mailboxes from IMAP. A scan of the visible mailboxes can
        // clear those memberships, but cannot prove that the message was deleted.
        let result = if partial_gmail {
            s.store.set_message_folders(account, remote_id, &[])
        } else {
            s.store.delete_message(account, remote_id)
        };
        match result {
            Ok(()) => removed = true,
            Err(Error::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(removed)
}
