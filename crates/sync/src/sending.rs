//! The Outbox side of an Account's loop: sends the Messages that are due.

use std::sync::Arc;

use hyperbox_core::contract::model::{AccountId, FlagChanges, Flags, FolderRole, Timestamp};
use hyperbox_core::contract::source::{Action, SentCopy};
use hyperbox_core::contract::{Error, Result};

use crate::account::Worker;
use crate::db::{Db, State};
use crate::delta;
use crate::jobs::Job;
use crate::outcomes::Ending;
use crate::queue::Claimed;
use crate::sent_bodies::Parts;
use crate::{Event, OutboxId, OutboxState, Service};

/// A claimed (`sending`) Outbox Message. Unless it is settled (sent, or failed for good), the
/// drop recovers it. Preparation can retry. An interrupted provider request needs review.
pub(crate) struct Claim {
    db: Db,
    id: OutboxId,
    settled: bool,
    submitting: bool,
}

impl Claim {
    pub(crate) fn new(db: Db, id: OutboxId) -> Self {
        Self {
            db,
            id,
            settled: false,
            submitting: false,
        }
    }

    fn settle(&mut self) {
        self.settled = true;
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        if self.settled {
            return;
        }
        let (db, id) = (self.db.clone(), self.id);
        let error = self.submitting.then(|| Error::SendUnconfirmed.to_string());
        // When the runtime is gone, `Queue::open` does the same at the next start.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let reason = error.clone();
                let changed = db
                    .call(move |s| s.queue.set_outbox_state(id, reason.as_deref()))
                    .await;
                // The app reads the Outbox again on an event only: without one, a view of
                // this send would stay on Sending.
                if let Ok(Some(account)) = changed {
                    let state = error.map_or(OutboxState::Queued, OutboxState::Failed);
                    let _ = db.events.send(Event::Outbox { id, account, state });
                }
            });
        }
    }
}

impl Worker {
    fn outbox_event(&self, id: OutboxId, state: OutboxState) {
        self.emit(Event::Outbox {
            id,
            account: self.account,
            state,
        });
    }

    fn send_failed(&self, outbox: OutboxId, error: &Error, retrying: bool) {
        self.emit(Event::SendFailed {
            account: self.account,
            outbox,
            error: error.clone(),
            retrying,
        });
    }

    /// Sends the Outbox Messages that are due, oldest first. A blocked submission keeps them
    /// queued and pauses the Outbox alone (contract v14d): the mail still syncs.
    pub(crate) async fn send_due(&self) -> Result<()> {
        let account = self.account;
        loop {
            if self.is_blocked(Service::Submit) {
                return Ok(());
            }
            let now = self.clock.now_ms();
            // The Date header of a Message claimed now.
            let date = self.clock.mail_date(now);
            let synced = self.synced.get(account);
            let recovery = self.db.clone();
            let (claimed, held, waiting) = self
                .db
                .call(move |s| {
                    // A scheduled reply that someone answered first never leaves, and one
                    // that watches for replies leaves only after a sync since its time.
                    let held = crate::replies::hold_replied(s, account, now)?;
                    let waiting =
                        crate::replies::waits_for_sync(&s.queue.conn, account, now, synced)?;
                    // If the worker stops while SQLite is claiming the row, dropping the
                    // undelivered result must release the claim as well.
                    let record = crate::local::account(s.store.as_ref(), account)?;
                    let pending = crate::aliases::pending(&record);
                    let due = s.queue.claim_due_synced(account, now, synced, &pending)?;
                    let claimed = due.map(|mut row| {
                        // The alias can have another name since the send.
                        if let Ok(from) = crate::aliases::sender(&record, row.draft.from.clone()) {
                            row.draft.from = Some(from);
                        }
                        s.queue.outcomes.claimed(row.id, date);
                        // The check and the new time are one step, in the claim's call: else
                        // another Account's send could prune the parts between them, and the
                        // copy would get none.
                        let parts_kept = crate::sent_bodies::renew_parts(
                            &s.queue.conn,
                            account,
                            &row.message_id,
                            now,
                        )
                        .unwrap_or_else(|e| {
                            log::warn!("account {}: the sent parts: {e}", account.0);
                            false
                        });
                        let claim = Claim::new(recovery, row.id);
                        (row, claim, parts_kept)
                    });
                    Ok((claimed, held, waiting))
                })
                .await?;
            for replied in held {
                self.emit(Event::RepliedFirst(replied));
            }
            if let Some(at) = waiting
                && self.synced.ask(account, at)
            {
                self.signals.wake.notify_one();
            }
            let Some((claimed, mut claim, parts_kept)) = claimed else {
                return Ok(());
            };
            self.outbox_event(claimed.id, OutboxState::Sending);
            let (draft, message_id) = (claimed.draft.clone(), claimed.message_id.clone());
            let built = tokio::task::spawn_blocking(move || {
                hyperbox_mime::build(&draft, date, &message_id)
            })
            .await
            .map_err(|e| Error::Storage(format!("a build task stopped: {e}")))?;
            let result = match built {
                Ok(raw) => {
                    let id = claimed.id;
                    let (raw, parts) = if parts_kept {
                        (raw, None)
                    } else {
                        self.sent_parts(id, raw).await
                    };
                    // Before it leaves, so the server's copy finds them in any sync after.
                    let kept = crate::sent_bodies::worth_keeping(&claimed.draft, &raw)
                        .then(|| raw.clone());
                    let message_id = claimed.message_id.clone();
                    let now = self.clock.now_ms();
                    self.db
                        .call(move |s| {
                            if let Some(raw) = kept
                                && let Err(e) = crate::sent_bodies::keep(
                                    &s.queue.conn,
                                    account,
                                    &message_id,
                                    &raw,
                                    now,
                                )
                            {
                                log::warn!("account {}: the sent body is not kept: {e}", account.0);
                            }
                            if let Some(parts) = parts
                                && let Err(e) = crate::local::account(s.store.as_ref(), account)
                                    .and_then(|record| {
                                        crate::sent_bodies::keep_parts(
                                            &s.queue.conn,
                                            &record,
                                            &message_id,
                                            &parts,
                                            now,
                                        )
                                    })
                            {
                                log::warn!(
                                    "account {}: the sent parts are not kept: {e}",
                                    account.0
                                );
                            }
                            s.queue.mark_submitting(id)
                        })
                        .await?;
                    claim.submitting = true;
                    self.submit
                        .send(&raw, claimed.provider_thread.as_deref())
                        .await
                        .map(|sent| (raw, sent))
                }
                Err(e) => Err(e),
            };
            match result {
                Ok((raw, sent)) => {
                    // It left: whatever happens next, it is not sent again in this run.
                    claim.settle();
                    let done = self.after_send(&claimed, date, raw, sent).await;
                    self.outbox_event(claimed.id, OutboxState::Sent);
                    done?;
                }
                Err(e)
                    if e.is_transient() || matches!(e, Error::Auth(_) | Error::Blocked { .. }) =>
                {
                    let id = claimed.id;
                    self.db
                        .call(move |s| s.queue.set_outbox_state(id, None))
                        .await?;
                    claim.settle();
                    self.send_failed(id, &e, true);
                    self.outbox_event(id, OutboxState::Queued);
                    if self.block(Service::Submit, &e) {
                        return Ok(());
                    }
                    return Err(e);
                }
                Err(e) => {
                    log::warn!("account {}: not sent: {e}", account.0);
                    let (id, reason) = (claimed.id, e.to_string());
                    let text = reason.clone();
                    self.db
                        .call(move |s| s.queue.set_outbox_state(id, Some(&text)))
                        .await?;
                    claim.settle();
                    self.send_failed(id, &e, false);
                    self.outbox_event(id, OutboxState::Failed(reason));
                }
            }
        }
    }

    /// The preview and the attachment list of `raw`, the bytes of the Outbox Message `id` that
    /// leave now, for its server copy (`sent_bodies.rs`), when no earlier try kept them. The
    /// engine parsed the same Message at its send
    /// ([`Engine::outbox_preview`](crate::Engine::outbox_preview)): only its Date header and MIME
    /// boundaries differ, which change neither. Without that parse (a send of an earlier run, an
    /// answer to an invitation), `raw` is parsed. `None` when it does not parse: the copy keeps
    /// what the server gives.
    async fn sent_parts(&self, id: OutboxId, raw: Vec<u8>) -> (Vec<u8>, Option<Parts>) {
        if let Some(preview) = self.previews.get(id, self.clock.now_ms()).await {
            return (raw, Some(Parts::of(&preview.meta)));
        }
        let account = self.account;
        let raw = Arc::new(raw);
        let bytes = Arc::clone(&raw);
        // On a thread of its own: a parse that panics (a forward brings HTML and file names
        // from other mail) costs the parts, never the send.
        let parsed =
            tokio::task::spawn_blocking(move || hyperbox_mime::parse(&bytes, account, "", None))
                .await
                .unwrap_or_else(|e| Err(Error::Parse(format!("the parse stopped: {e}"))));
        let parts = match parsed {
            Ok((meta, _)) => Some(Parts::of(&meta)),
            Err(e) => {
                log::warn!("account {}: the sent bytes did not parse: {e}", account.0);
                None
            }
        };
        (Arc::unwrap_or_clone(raw), parts)
    }

    /// In one queue transaction: the Message leaves the Outbox, its Sent copy is queued when the
    /// submission says no server keeps one ([`SentCopy::AppendNeeded`]; contract v5: a failed
    /// append is retried alone and never sends again), and so is the answered flag of the
    /// Message it replies to. Then the store marks that Message answered. A store failure here
    /// does not stop the completion. `date` is the Date header it left with.
    async fn after_send(
        &self,
        claimed: &Claimed,
        date: Timestamp,
        raw: Vec<u8>,
        sent: SentCopy,
    ) -> Result<()> {
        let (account, id, reply) = (self.account, claimed.id, claimed.reply);
        let now = self.clock.now_ms();
        let ending = Ending {
            id,
            account,
            message_id: claimed.message_id.clone(),
            replied_message_id: claimed.draft.in_reply_to.clone(),
        };
        let answered = self
            .db
            .call(move |s| {
                // First: a store failure below leaves the row, and the Message left all the
                // same.
                s.queue.outcomes.sent(ending, date);
                let append = match sent {
                    SentCopy::ServerKept(_) => None,
                    SentCopy::AppendNeeded => sent_folder(s, account).map(|folder| Job::Append {
                        folder,
                        flags: Flags {
                            seen: true,
                            ..Flags::default()
                        },
                    }),
                };
                let changes = FlagChanges {
                    answered: Some(true),
                    ..FlagChanges::default()
                };
                let replied = reply.and_then(|r| match s.store.message(r) {
                    Ok((_, meta, _)) => Some(meta),
                    Err(e) => {
                        log::warn!("account {}: the replied message: {e}", account.0);
                        None
                    }
                });
                let job = replied.as_ref().map(|meta| {
                    let action = Action::SetFlags {
                        remote_id: meta.remote_id.clone(),
                        changes,
                    };
                    let flags = delta::with_changes(meta.flags, changes);
                    (
                        meta.remote_id.clone(),
                        crate::edits::Edit::new(
                            meta,
                            action,
                            crate::edits::Projection::Flags(flags),
                        )
                        .after_send(),
                    )
                });
                // A reminder of this send starts with the Thread as it is now; a reminder
                // that fired on the Thread ends, as the person answered.
                let (known, dismissed) = match reply {
                    Some(r) => (
                        crate::replies::thread_ids(s.store.as_ref(), r).unwrap_or_else(|e| {
                            log::warn!("account {}: the replied thread: {e}", account.0);
                            Vec::new()
                        }),
                        s.store.message(r).ok().map(|(thread, _, _)| thread),
                    ),
                    None => (Vec::new(), None),
                };
                s.queue
                    .complete_send(id, account, append, raw, job, now, &known)?;
                let reminded = match dismissed.map(|thread| crate::replies::dismiss(s, thread)) {
                    Some(Ok(changed)) => !changed.is_empty(),
                    Some(Err(e)) => {
                        log::warn!("account {}: a reminder of the thread: {e}", account.0);
                        false
                    }
                    None => false,
                };
                // Sending is already complete. Recovery retries the answered flag alone.
                let answered = s.queue.recover_edit(s.store.as_mut())?.is_some() || reminded;
                let trashed = crate::drafts::trash_retired(s).unwrap_or_else(|e| {
                    log::warn!("account {}: the sent draft's server copy: {e}", account.0);
                    Vec::new()
                });
                Ok((answered, trashed))
            })
            .await?;
        let (answered, trashed) = answered;
        if answered && !trashed.contains(&account) {
            self.emit(Event::ThreadsChanged { account });
        }
        for changed in trashed {
            self.emit(Event::ThreadsChanged { account: changed });
        }
        Ok(())
    }
}

/// The Account's Sent Folder, for the Sent copy.
fn sent_folder(s: &State, account: AccountId) -> Option<String> {
    match s.store.folders(account) {
        Ok(folders) => {
            let sent = folders
                .into_iter()
                .find(|f| f.role == Some(FolderRole::Sent));
            if sent.is_none() {
                log::warn!(
                    "account {}: no Sent folder, the sent copy is not kept",
                    account.0
                );
            }
            sent.map(|f| f.remote_id)
        }
        Err(e) => {
            log::warn!("account {}: folders: {e}", account.0);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use hyperbox_core::contract::model::{AccountId, Draft};
    use hyperbox_store::SqliteStore;

    use super::*;
    use crate::queue::{NewOutbox, Queue};

    #[tokio::test(start_paused = true)]
    async fn a_dropped_claim_goes_back_to_the_queue() {
        let dir = tempfile::tempdir().unwrap();
        let queue = Queue::open(&dir.path().join("q.sqlite3")).unwrap();
        let db = Db::new(Box::new(SqliteStore::in_memory().unwrap()), queue);
        let account = AccountId(1);
        let id = db
            .call(move |s| {
                s.queue.add_outbox(NewOutbox {
                    account,
                    draft: Draft::default(),
                    message_id: "x@example.com".into(),
                    provider_thread: None,
                    reply: None,
                    send_at: 0,
                    undo_window: false,
                })
            })
            .await
            .unwrap();
        let claimed = db
            .call(move |s| s.queue.claim_due(account, 1))
            .await
            .unwrap()
            .unwrap();
        let claim = Claim::new(db.clone(), claimed.id);
        drop(claim);
        tokio::time::sleep(Duration::from_millis(1)).await;
        let items = db.call(|s| s.queue.outbox(0)).await.unwrap();
        assert_eq!((items[0].id, &items[0].state), (id, &OutboxState::Queued));

        // A settled claim stays as it is.
        db.call(move |s| s.queue.claim_due(account, 1))
            .await
            .unwrap()
            .unwrap();
        let mut claim = Claim::new(db.clone(), id);
        claim.settle();
        drop(claim);
        tokio::time::sleep(Duration::from_millis(1)).await;
        let items = db.call(|s| s.queue.outbox(0)).await.unwrap();
        assert_eq!(items[0].state, OutboxState::Sending);
    }

    /// A stop of the loop between a claim and its end puts the Message back and tells the app:
    /// a view of the send that heard Sending must not wait on it for another event. Only the
    /// loop's own drop can cut a claim there, so this test drops the claim itself.
    #[tokio::test(start_paused = true)]
    async fn a_dropped_claim_reports_its_state() {
        let dir = tempfile::tempdir().unwrap();
        let queue = Queue::open(&dir.path().join("q.sqlite3")).unwrap();
        let db = Db::new(Box::new(SqliteStore::in_memory().unwrap()), queue);
        let mut events = db.events.subscribe();
        let account = AccountId(1);
        let id = db
            .call(move |s| {
                s.queue.add_outbox(NewOutbox {
                    account,
                    draft: Draft::default(),
                    message_id: "x@example.com".into(),
                    provider_thread: None,
                    reply: None,
                    send_at: 0,
                    undo_window: false,
                })
            })
            .await
            .unwrap();
        let claim = || async {
            db.call(move |s| s.queue.claim_due(account, 1))
                .await
                .unwrap()
                .unwrap();
            Claim::new(db.clone(), id)
        };
        let event = |state| Event::Outbox { id, account, state };

        // Stopped before the provider had the bytes: it is queued again.
        drop(claim().await);
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert_eq!(events.try_recv(), Ok(event(OutboxState::Queued)));
        assert!(events.try_recv().is_err(), "one event");
        let items = db.call(|s| s.queue.outbox(0)).await.unwrap();
        assert_eq!(items[0].state, OutboxState::Queued);

        // Stopped while the provider may have taken it: it waits for review.
        let mut sending = claim().await;
        sending.submitting = true;
        drop(sending);
        tokio::time::sleep(Duration::from_millis(1)).await;
        let unconfirmed = OutboxState::Failed(Error::SendUnconfirmed.to_string());
        assert_eq!(events.try_recv(), Ok(event(unconfirmed.clone())));
        let items = db.call(|s| s.queue.outbox(0)).await.unwrap();
        assert_eq!(items[0].state, unconfirmed);

        // A claim whose Message is no longer sending changes nothing, and says nothing.
        drop(Claim::new(db.clone(), id));
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert!(events.try_recv().is_err());
    }
}
