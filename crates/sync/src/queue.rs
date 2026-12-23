//! The engine's own SQLite file: the action queue (`jobs.rs`), the Outbox, and the state of a
//! full sync. It is separate from the `Store`, so pending work survives a restart without a
//! change to the store contract.

use std::collections::HashSet;
use std::path::Path;

use hyperbox_core::contract::model::{AccountId, Draft, DraftAttachment, MessageId};
use hyperbox_core::contract::{Error, Result};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::clock::Clock;
use crate::jobs::{self, Job};
use crate::outcomes::{Ending, Outcomes};
use crate::replies::NewWatch;
use crate::{OutboxId, OutboxItem, OutboxState};
use hyperbox_core::contract::source::SyncCursor;

/// The newest schema of the queue file that this build reads and writes.
pub const VERSION: u32 = 16;

const SCHEMA: &str = "
CREATE TABLE actions (
    -- AUTOINCREMENT: an id is never used again, so the order of ids is the order of jobs.
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account INTEGER NOT NULL,
    -- The Message the job is for (NULL for an append).
    remote_id TEXT,
    -- Its Message-ID header: finds the Message again after a move that renamed it.
    header TEXT,
    job TEXT NOT NULL,
    raw BLOB,
    -- 'held': waits until a sync finds the Message under its new remote_id.
    state TEXT NOT NULL DEFAULT 'queued' CHECK (state IN ('queued', 'sending', 'held'))
);
CREATE INDEX actions_by_account ON actions (account, state, id);
CREATE INDEX actions_by_message ON actions (account, remote_id);

CREATE TABLE outbox (
    id INTEGER PRIMARY KEY,
    account INTEGER NOT NULL,
    -- The Draft as JSON, without the attachment bytes (they are in outbox_files).
    draft TEXT NOT NULL,
    message_id TEXT NOT NULL,
    provider_thread TEXT,
    -- The local Message it answers, marked answered after the send.
    reply INTEGER,
    send_at INTEGER NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('queued', 'sending', 'failed')),
    error TEXT
);
CREATE INDEX outbox_by_account ON outbox (account, state, send_at);

CREATE TABLE outbox_files (
    outbox INTEGER NOT NULL REFERENCES outbox (id) ON DELETE CASCADE,
    pos INTEGER NOT NULL,
    name TEXT NOT NULL,
    mime_type TEXT NOT NULL,
    content_id TEXT,
    data BLOB NOT NULL,
    PRIMARY KEY (outbox, pos)
);

-- A full sync (first sync, or after an expired cursor) in progress, and the Messages it saw:
-- it goes on after a restart, and at its end the Messages it did not see are removed.
-- `cursor` is the cursor after its last saved page (NULL: start from the beginning); a full
-- sync goes on only from it, never from the Account's older cursor.
CREATE TABLE full_sync (
    account INTEGER PRIMARY KEY,
    messages INTEGER NOT NULL,
    cursor TEXT
);
CREATE TABLE seen (
    account INTEGER NOT NULL,
    remote_id TEXT NOT NULL,
    PRIMARY KEY (account, remote_id)
) WITHOUT ROWID;
";

/// Version 2 (contract v8): where the pages of mail older than the sync window stopped.
/// `cursor` is the source's cursor after the last saved page; `done` after the oldest Message.
const SCHEMA_2: &str = "
CREATE TABLE older (
    account INTEGER PRIMARY KEY,
    cursor TEXT NOT NULL,
    done INTEGER NOT NULL
);
";

// Rebuild just the parent. outbox_files can contain large attachments. Its foreign key
// continues to name outbox and every parent keeps its original ID.
const SCHEMA_5: &str = "
CREATE TABLE outbox_v5 (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account INTEGER NOT NULL,
    draft TEXT NOT NULL,
    message_id TEXT NOT NULL,
    provider_thread TEXT,
    reply INTEGER,
    send_at INTEGER NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('queued', 'sending', 'failed')),
    error TEXT,
    undo_window INTEGER NOT NULL DEFAULT 0,
    held_ms INTEGER CHECK (held_ms >= 0),
    submitting INTEGER NOT NULL DEFAULT 0
);
INSERT INTO outbox_v5 (id, account, draft, message_id, provider_thread, reply, send_at, state, error, submitting)
    SELECT id, account, draft, message_id, provider_thread, reply, send_at, state, error,
        state = 'sending' FROM outbox;
DROP TABLE outbox;
ALTER TABLE outbox_v5 RENAME TO outbox;
CREATE INDEX outbox_by_account ON outbox (account, state, send_at);
";

/// Version 7: the calendar changes whose iMIP mails entered the Outbox, by the
/// change's request. A replay of the change finds its mark and queues no mail again. Marks
/// older than [`IMIP_MARK_DAYS`] go: a calendar change is not replayed that late.
const SCHEMA_7: &str = "
CREATE TABLE imip_sent (
    account INTEGER NOT NULL,
    request TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (account, request)
) WITHOUT ROWID;
";

pub(crate) const IMIP_MARK_DAYS: i64 = 30;

/// Version 8: the items of a calendar conflict whose own answer the person gave in
/// Hyperbox (`recurrence_id` '' for the master or single event). "Keep mine" writes the own
/// answer of these items only; every other own answer is the provider's. A mark is set when a
/// change ends in a conflict, and goes when "Keep mine" ends.
const SCHEMA_8: &str = "
CREATE TABLE own_answers (
    account INTEGER NOT NULL,
    calendar INTEGER NOT NULL,
    uid TEXT NOT NULL,
    recurrence_id TEXT NOT NULL,
    PRIMARY KEY (account, calendar, uid, recurrence_id)
) WITHOUT ROWID;
";

/// Version 12: the server copies of local drafts have new names (the rename of 2026-11-28).
/// Each mirrored draft is saved once more: the save writes a copy of the new names and then
/// removes the copy of the old ones. The confirmed location is of an old copy, so it no longer
/// proves a copy: every copy is proved by its signature until the save confirms the new one.
const SCHEMA_12: &str = "
UPDATE draft_mirrors SET location_revision = NULL WHERE location IS NOT NULL;
UPDATE draft_mirrors SET pending = 1, first_pending = 0, due = 0
    WHERE location IS NOT NULL AND NOT deleted AND NOT pending;
";

/// Version 13: a job counts its server errors and waits between tries (`jobs.rs`), and after
/// [`jobs::MAX_ATTEMPTS`] it is `failed` until the person retries or discards it. The state
/// check gets `failed`, so the table is made again. It keeps every id, and its id counter: an
/// id is never used again.
/// - `attempts`: the server errors so far (an offline try does not count).
/// - `next_at`: the job waits until this wall time, in Unix milliseconds (0: now).
/// - `error_kind`, `error`: the last error that kept the job (`offline` or `server`, and its
///   text).
const SCHEMA_13: &str = "
CREATE TABLE actions_v13 (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account INTEGER NOT NULL,
    remote_id TEXT,
    header TEXT,
    job TEXT NOT NULL,
    raw BLOB,
    state TEXT NOT NULL DEFAULT 'queued'
        CHECK (state IN ('queued', 'sending', 'held', 'failed')),
    attempts INTEGER NOT NULL DEFAULT 0,
    next_at INTEGER NOT NULL DEFAULT 0,
    error_kind TEXT CHECK (error_kind IN ('offline', 'server')),
    error TEXT
);
INSERT INTO actions_v13 (id, account, remote_id, header, job, raw, state)
    SELECT id, account, remote_id, header, job, raw, state FROM actions;
DELETE FROM sqlite_sequence WHERE name = 'actions_v13';
INSERT INTO sqlite_sequence (name, seq)
    SELECT 'actions_v13', seq FROM sqlite_sequence WHERE name = 'actions';
DROP TABLE actions;
ALTER TABLE actions_v13 RENAME TO actions;
CREATE INDEX actions_by_account ON actions (account, state, id);
CREATE INDEX actions_by_message ON actions (account, remote_id);
";

/// Where the older mail of an Account stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Older {
    /// Go on from this cursor (`None`: from the window's edge).
    From(Option<SyncCursor>),
    /// The oldest Message is in the store.
    Done,
}

/// A Message for the Outbox. `send_at` is in milliseconds.
pub struct NewOutbox {
    pub account: AccountId,
    pub draft: Draft,
    pub message_id: String,
    pub provider_thread: Option<String>,
    pub reply: Option<MessageId>,
    pub send_at: i64,
    pub undo_window: bool,
}

/// An Outbox Message that is due, now in the `sending` state.
pub struct Claimed {
    pub id: OutboxId,
    pub draft: Draft,
    pub message_id: String,
    pub provider_thread: Option<String>,
    pub reply: Option<MessageId>,
}

pub struct Queue {
    pub(crate) conn: Connection,
    pub(crate) edit_pending: bool,
    /// How the Outbox Messages of this run left the Outbox, in memory beside the rows: each
    /// outcome is recorded in the store call that drops its row, under the same lock.
    pub(crate) outcomes: Outcomes,
}

impl Queue {
    /// Opens the file at `path` (made when it is not there). Work that was in progress when
    /// Hyperbox stopped is recovered. An interrupted delivery needs review before retry.
    pub fn open(path: &Path) -> Result<Self> {
        let mut conn = Connection::open(path).db()?;
        conn.busy_timeout(std::time::Duration::from_secs(5)).db()?;
        // Rebuilding the parent with cascades enabled would delete its attachment rows.
        // Take the write lock before reading the version so two openers cannot migrate twice.
        conn.pragma_update(None, "foreign_keys", false).db()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .db()?;
        let version: u32 = tx.query_row("PRAGMA user_version", [], |r| r.get(0)).db()?;
        if version > VERSION {
            return Err(Error::Storage(format!(
                "the queue file has schema {version}, newer than this Hyperbox ({VERSION})"
            )));
        }
        if version < VERSION {
            if version == 0 {
                tx.execute_batch(SCHEMA).db()?;
            }
            if version < 2 {
                tx.execute_batch(SCHEMA_2).db()?;
            }
            // Existing entries already contributed to the saved progress.
            if version < 3 {
                tx.execute_batch("ALTER TABLE seen ADD COLUMN counted INTEGER NOT NULL DEFAULT 1")
                    .db()?;
            }
            if version < 4 {
                tx.execute_batch(crate::edits::SCHEMA).db()?;
            }
            if version < 5 {
                tx.execute_batch(SCHEMA_5).db()?;
            }
            if version < 6 {
                tx.execute_batch(crate::drafts::SCHEMA).db()?;
            }
            if version < 7 {
                tx.execute_batch(SCHEMA_7).db()?;
            }
            if version < 8 {
                tx.execute_batch(SCHEMA_8).db()?;
            }
            if version < 9 {
                tx.execute_batch(crate::invitations::SCHEMA).db()?;
            }
            if version < 10 {
                tx.execute_batch(crate::moving::SCHEMA).db()?;
            }
            if version < 11 {
                tx.execute_batch(crate::invitations::SCHEMA_11).db()?;
            }
            if version < 12 {
                tx.execute_batch(SCHEMA_12).db()?;
            }
            if version < 13 {
                tx.execute_batch(SCHEMA_13).db()?;
            }
            if version < 14 {
                crate::drafts::migrate_14(&tx)?;
            }
            if version < 15 {
                tx.execute_batch(crate::drafts::SCHEMA_15).db()?;
            }
            if version < 16 {
                tx.execute_batch(crate::replies::SCHEMA).db()?;
            }
            if tx
                .prepare("PRAGMA foreign_key_check")
                .db()?
                .exists([])
                .db()?
            {
                return Err(Error::Storage(
                    "The queue has an attachment without a message.".into(),
                ));
            }
            tx.pragma_update(None, "user_version", VERSION).db()?;
        }
        // A cache that any version may lack or ignore: no version, so an older Hyperbox still
        // opens the file.
        tx.execute_batch(crate::sent_bodies::SCHEMA).db()?;
        tx.execute(
            "UPDATE outbox SET state = 'failed', error = ?, submitting = 0 WHERE state = 'sending' AND submitting",
            [Error::SendUnconfirmed.to_string()],
        )
        .db()?;
        // The old process no longer has a pointer over the toast. Resume the time left.
        tx.execute_batch(
            "UPDATE outbox SET state = 'queued' WHERE state = 'sending' AND NOT submitting;
             UPDATE outbox SET send_at = CAST(unixepoch('subsec') * 1000 AS INTEGER) + held_ms,
                 held_ms = NULL WHERE held_ms IS NOT NULL;
             UPDATE actions SET state = 'queued' WHERE state = 'sending';",
        )
        .db()?;
        tx.commit().db()?;
        conn.pragma_update(None, "foreign_keys", true).db()?;
        // Every transaction on this file writes. A deferred one that has read cannot wait for
        // another writer: SQLite fails it at once, also after the server took the change.
        conn.set_transaction_behavior(TransactionBehavior::Immediate);
        Ok(Self {
            conn,
            edit_pending: true,
            outcomes: Outcomes::new(Clock::new()),
        })
    }

    /// Times the Outbox outcomes with the engine's `clock`.
    pub(crate) fn with_clock(mut self, clock: Clock) -> Self {
        self.outcomes = Outcomes::new(clock);
        self
    }

    /// The Account's full sync in progress: the cursor to go on from (`None`: from the
    /// beginning).
    pub fn full_sync(&self, account: AccountId) -> Result<Option<Option<SyncCursor>>> {
        self.conn
            .query_row(
                "SELECT cursor FROM full_sync WHERE account = ?",
                [account.0],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()
            .db()
            .map(|c| c.map(|c| c.map(SyncCursor)))
    }

    /// Starts (or starts again) a full sync.
    pub fn begin_full_sync(&mut self, account: AccountId) -> Result<()> {
        let tx = self.conn.transaction().db()?;
        tx.execute("DELETE FROM seen WHERE account = ?", [account.0])
            .db()?;
        tx.execute(
            "INSERT OR REPLACE INTO full_sync (account, messages, cursor) VALUES (?, 0, NULL)",
            [account.0],
        )
        .db()?;
        tx.commit().db()
    }

    /// Notes a saved page of the full sync: the Messages it saw and the cursor after it.
    /// Returns the number of Messages saved so far.
    pub fn add_seen<'a>(
        &mut self,
        account: AccountId,
        remote_ids: impl IntoIterator<Item = (&'a str, bool)>,
        cursor: &SyncCursor,
    ) -> Result<u64> {
        let tx = self.conn.transaction().db()?;
        let mut saved = 0_i64;
        {
            let mut insert = tx
                .prepare_cached(
                    "INSERT INTO seen (account, remote_id, counted) VALUES (?, ?, ?)
                 ON CONFLICT(account, remote_id) DO UPDATE SET counted = 1
                 WHERE seen.counted = 0 AND excluded.counted = 1",
                )
                .db()?;
            for (id, parsed) in remote_ids {
                if insert.execute(params![account.0, id, parsed]).db()? != 0 && parsed {
                    saved += 1;
                }
            }
        }
        let total = tx
            .query_row(
                "UPDATE full_sync SET messages = messages + ?, cursor = ? WHERE account = ?
                 RETURNING messages",
                params![saved, cursor.0, account.0],
                |r| r.get::<_, i64>(0),
            )
            .db()?;
        tx.commit().db()?;
        Ok(count(total))
    }

    /// A folder read saw these IDs during the current full sync. Protect them from its sweep
    /// before saving the rows, without advancing the background cursor or its progress count.
    pub fn protect_seen<'a>(
        &mut self,
        account: AccountId,
        ids: impl Iterator<Item = &'a str>,
    ) -> Result<()> {
        let tx = self.conn.transaction().db()?;
        {
            let mut insert = tx
                .prepare_cached(
                    "INSERT OR IGNORE INTO seen (account, remote_id, counted) VALUES (?, ?, 0)",
                )
                .db()?;
            for id in ids {
                insert.execute(params![account.0, id]).db()?;
            }
        }
        tx.commit().db()
    }

    pub fn seen(&self, account: AccountId) -> Result<HashSet<String>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT remote_id FROM seen WHERE account = ?")
            .db()?;
        stmt.query_map([account.0], |r| r.get(0))
            .db()?
            .collect::<rusqlite::Result<_>>()
            .db()
    }

    pub fn older(&self, account: AccountId) -> Result<Older> {
        let row = self
            .conn
            .query_row(
                "SELECT cursor, done FROM older WHERE account = ?",
                [account.0],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)),
            )
            .optional()
            .db()?;
        Ok(match row {
            None => Older::From(None),
            Some((_, true)) => Older::Done,
            Some((cursor, false)) => Older::From(Some(SyncCursor(cursor))),
        })
    }

    pub fn set_older(&mut self, account: AccountId, cursor: &SyncCursor, done: bool) -> Result<()> {
        self.conn
            .execute(
                "INSERT OR REPLACE INTO older (account, cursor, done) VALUES (?, ?, ?)",
                params![account.0, cursor.0, done],
            )
            .db()
            .map(drop)
    }

    pub fn end_full_sync(&mut self, account: AccountId) -> Result<()> {
        let tx = self.conn.transaction().db()?;
        tx.execute("DELETE FROM seen WHERE account = ?", [account.0])
            .db()?;
        tx.execute("DELETE FROM full_sync WHERE account = ?", [account.0])
            .db()?;
        // The rows a move to Graph left: the full sync re-keyed the ones it saw.
        tx.execute("DELETE FROM move_plan WHERE account = ?", [account.0])
            .db()?;
        tx.commit().db()
    }

    #[cfg(test)]
    pub fn add_outbox(&mut self, new: NewOutbox) -> Result<OutboxId> {
        self.add_from_editor(new, None, None)
    }

    /// Adds the Message with its reply watches (`watch`), and ties the local editor `editor`
    /// (its key and revision) to it, in one transaction.
    pub(crate) fn add_from_editor(
        &mut self,
        new: NewOutbox,
        editor: Option<(&str, i64)>,
        watch: Option<&NewWatch>,
    ) -> Result<OutboxId> {
        let account = new.account;
        let tx = self.conn.transaction().db()?;
        let (message_id, subject, reply, scheduled) = (
            new.message_id.clone(),
            new.draft.subject.clone(),
            new.reply,
            !new.undo_window,
        );
        let id = insert_outbox(&tx, new)?;
        if let Some(watch) = watch {
            crate::replies::insert(
                &tx,
                id.0,
                account,
                &message_id,
                &subject,
                reply,
                scheduled,
                watch,
            )?;
        }
        if let Some((key, revision)) = editor
            && tx
                .execute(
                    "UPDATE local_drafts SET outbox=? WHERE key=? AND account=? AND revision=? AND outbox IS NULL",
                    params![id.0, key, account.0, revision],
                )
                .db()?
                != 1
        {
            return Err(Error::Invalid(
                "The draft changed before it could enter the Outbox.".into(),
            ));
        }
        tx.commit().db()?;
        Ok(id)
    }

    /// The iMIP mails of the calendar change `request`, in one transaction with its mark: the
    /// mails enter the Outbox once, also when the change is sent again after a cut. Gives the
    /// new Outbox ids (none when the change has its mark already).
    pub(crate) fn add_invitations(
        &mut self,
        account: AccountId,
        request: &str,
        now: i64,
        mails: Vec<NewOutbox>,
    ) -> Result<Vec<OutboxId>> {
        let tx = self.conn.transaction().db()?;
        tx.execute(
            "DELETE FROM imip_sent WHERE at < ?",
            [now - IMIP_MARK_DAYS * 86_400_000],
        )
        .db()?;
        let marked = tx
            .execute(
                "INSERT OR IGNORE INTO imip_sent (account, request, at) VALUES (?, ?, ?)",
                params![account.0, request, now],
            )
            .db()?;
        let mut ids = Vec::new();
        if marked == 1 {
            for new in mails {
                ids.push(insert_outbox(&tx, new)?);
            }
        }
        tx.commit().db()?;
        Ok(ids)
    }

    /// Marks the items `answered` (by RECURRENCE-ID, `None` for the master) of the object
    /// `uid` as answered in Hyperbox. `replace` first removes the object's older marks: they
    /// belong to a conflict that ended.
    pub(crate) fn mark_own_answers(
        &mut self,
        account: AccountId,
        calendar: i64,
        uid: &str,
        answered: &[Option<String>],
        replace: bool,
    ) -> Result<()> {
        let tx = self.conn.transaction().db()?;
        if replace {
            tx.execute(
                "DELETE FROM own_answers WHERE account = ? AND calendar = ? AND uid = ?",
                params![account.0, calendar, uid],
            )
            .db()?;
        }
        for rid in answered {
            tx.execute(
                "INSERT OR IGNORE INTO own_answers (account, calendar, uid, recurrence_id)
                 VALUES (?, ?, ?, ?)",
                params![account.0, calendar, uid, rid.as_deref().unwrap_or_default()],
            )
            .db()?;
        }
        tx.commit().db()
    }

    /// The items of the object `uid` whose own answer the person gave in Hyperbox.
    pub(crate) fn own_answers(
        &self,
        account: AccountId,
        calendar: i64,
        uid: &str,
    ) -> Result<HashSet<Option<String>>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT recurrence_id FROM own_answers WHERE account = ? AND calendar = ? AND uid = ?",
            )
            .db()?;
        stmt.query_map(params![account.0, calendar, uid], |r| r.get::<_, String>(0))
            .db()?
            .map(|rid| rid.map(|rid| Some(rid).filter(|r| !r.is_empty())))
            .collect::<rusqlite::Result<_>>()
            .db()
    }

    /// "Keep mine" ended: the provider has the person's answers, or the person took theirs.
    pub(crate) fn clear_own_answers(
        &mut self,
        account: AccountId,
        calendar: i64,
        uid: &str,
    ) -> Result<()> {
        self.mark_own_answers(account, calendar, uid, &[], true)
    }

    /// Expedite the original row, including a failed attempt. Never steal an active send.
    /// A reply held by its cancel watch leaves too: the person sends it anyway.
    pub fn send_now(&mut self, id: OutboxId, now: i64) -> Result<AccountId> {
        let account = self
            .conn
            .query_row(
                "UPDATE outbox SET state = 'queued', send_at = ?, undo_window = 0,
                 held_ms = NULL, error = NULL WHERE id = ? AND state IN ('queued', 'failed')
             RETURNING account",
                params![now, id.0],
                |r| r.get(0),
            )
            .optional()
            .db()?;
        if let Some(account) = account {
            crate::replies::release(&self.conn, id)?;
            return Ok(AccountId(account));
        }
        if self
            .conn
            .prepare_cached("SELECT 1 FROM outbox WHERE id = ?")
            .db()?
            .exists([id.0])
            .db()?
        {
            Err(Error::Invalid("The message is already being sent.".into()))
        } else {
            Err(Error::NotFound(format!("outbox message {}", id.0)))
        }
    }

    /// Bulk send may only expedite rows that are still queued when this statement runs. A
    /// scheduled Message keeps its time.
    pub fn send_all_queued_now(&self, now: i64) -> Result<HashSet<AccountId>> {
        self.conn
            .prepare_cached(
                "UPDATE outbox SET send_at = ?1, undo_window = 0, held_ms = NULL
             WHERE state = 'queued' AND (undo_window OR send_at <= ?1) RETURNING account",
            )
            .db()?
            .query_map([now], |r| Ok(AccountId(r.get(0)?)))
            .db()?
            .collect::<rusqlite::Result<_>>()
            .db()
    }

    /// A queued Message leaves at `at` (ms) instead: a scheduled send. `Error::Invalid` while it
    /// sends or after it failed; `Error::NotFound` after it left.
    pub fn reschedule(&mut self, id: OutboxId, at: i64) -> Result<AccountId> {
        let account = self
            .conn
            .query_row(
                "UPDATE outbox SET send_at = ?, undo_window = 0, held_ms = NULL
                 WHERE id = ? AND state = 'queued' RETURNING account",
                params![at, id.0],
                |r| r.get(0),
            )
            .optional()
            .db()?;
        if let Some(account) = account {
            return Ok(AccountId(account));
        }
        if self
            .conn
            .prepare_cached("SELECT 1 FROM outbox WHERE id = ?")
            .db()?
            .exists([id.0])
            .db()?
        {
            Err(Error::Invalid("The message is already being sent.".into()))
        } else {
            Err(Error::NotFound(format!("outbox message {}", id.0)))
        }
    }

    pub fn set_undo_held(&self, id: OutboxId, now: i64, held: bool) -> Result<Option<AccountId>> {
        let sql = if held {
            "UPDATE outbox SET held_ms = send_at - ?1
             WHERE id = ?2 AND state = 'queued' AND undo_window AND held_ms IS NULL
                 AND send_at > ?1 RETURNING account"
        } else {
            "UPDATE outbox SET send_at = ?1 + held_ms, held_ms = NULL
             WHERE id = ?2 AND state = 'queued' AND held_ms IS NOT NULL RETURNING account"
        };
        self.conn
            .query_row(sql, params![now, id.0], |r| r.get(0))
            .optional()
            .db()
            .map(|id| id.map(AccountId))
    }

    /// The send time (ms) of the Account's next queued Outbox Message.
    #[cfg(test)]
    pub fn next_due(&self, account: AccountId) -> Result<Option<i64>> {
        self.next_due_synced(account, i64::MAX, &[])
    }

    /// The next send time of the Account's Outbox, without the Messages that its reply watches
    /// hold: someone replied first, or the Account has not synced since their time (`synced`,
    /// ms; [`crate::replies`]), and without those from an alias that is not made yet (`pending`,
    /// [`crate::aliases::pending`]).
    pub fn next_due_synced(
        &self,
        account: AccountId,
        synced: i64,
        pending: &[String],
    ) -> Result<Option<i64>> {
        self.conn
            .query_row(
                &format!(
                    "SELECT min(send_at) FROM outbox WHERE account = ?1 AND state = 'queued'
                     AND held_ms IS NULL AND NOT {} AND NOT {}",
                    crate::replies::held_sql("?2"),
                    crate::aliases::from_sql("?3")
                ),
                params![account.0, synced, json(&pending)?],
                |r| r.get(0),
            )
            .db()
    }

    /// The Account's oldest Outbox Message due at `now` (ms), moved to `sending`.
    #[cfg(test)]
    pub fn claim_due(&mut self, account: AccountId, now: i64) -> Result<Option<Claimed>> {
        self.claim_due_synced(account, now, i64::MAX, &[])
    }

    /// [`Queue::claim_due`] without the Messages that must wait (see
    /// [`Queue::next_due_synced`]).
    pub fn claim_due_synced(
        &mut self,
        account: AccountId,
        now: i64,
        synced: i64,
        pending: &[String],
    ) -> Result<Option<Claimed>> {
        let tx = self.conn.transaction().db()?;
        let row = tx
            .query_row(
                &format!(
                    "UPDATE outbox SET state = 'sending', undo_window = 0 WHERE id = (
                     SELECT id FROM outbox WHERE account = ?1 AND state = 'queued' AND held_ms IS NULL
                         AND send_at <= ?2 AND NOT {} AND NOT {}
                     ORDER BY send_at, id LIMIT 1)
                 RETURNING id, message_id, provider_thread, reply",
                    crate::replies::held_sql("?3"),
                    crate::aliases::from_sql("?4")
                ),
                params![account.0, now, synced, json(&pending)?],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                    ))
                },
            )
            .optional()
            .db()?;
        let Some((id, message_id, provider_thread, reply)) = row else {
            return Ok(None);
        };
        let draft = draft(&tx, id)?;
        tx.commit().db()?;
        Ok(Some(Claimed {
            id: OutboxId(id),
            draft,
            message_id,
            provider_thread,
            reply: reply.map(MessageId),
        }))
    }

    /// Mark the wire boundary before the provider can accept the message.
    pub fn mark_submitting(&self, id: OutboxId) -> Result<()> {
        let rows = self
            .conn
            .execute(
                "UPDATE outbox SET submitting = 1 WHERE id = ? AND state = 'sending'",
                [id.0],
            )
            .db()?;
        if rows == 0 {
            return Err(Error::Invalid("The send is no longer active.".into()));
        }
        Ok(())
    }

    /// Back to `queued` (a retry), or `failed` with the reason. Gives the Message's Account when
    /// it was sending.
    pub fn set_outbox_state(
        &self,
        id: OutboxId,
        failed: Option<&str>,
    ) -> Result<Option<AccountId>> {
        let state = if failed.is_some() { "failed" } else { "queued" };
        self.conn
            .query_row(
                "UPDATE outbox SET state = ?, error = ?, submitting = 0 WHERE id = ? AND state = 'sending'
                 RETURNING account",
                params![state, failed, id.0],
                |r| r.get(0),
            )
            .optional()
            .db()
            .map(|account| account.map(AccountId))
    }

    /// After a send, in one transaction: removes the Message from the Outbox, queues its Sent
    /// copy (`append`: the Sent Folder and the bytes) and the answered flag of the Message it
    /// replies to.
    /// Its reminder starts at `now`, with the Message-IDs of the Thread then (`known`).
    #[allow(clippy::too_many_arguments)]
    pub fn complete_send(
        &mut self,
        id: OutboxId,
        account: AccountId,
        append: Option<Job>,
        raw: Vec<u8>,
        answered: Option<(String, crate::edits::Edit)>,
        now: i64,
        known: &[String],
    ) -> Result<()> {
        let tx = self.conn.transaction().db()?;
        crate::drafts::sent(&tx, id)?;
        crate::replies::sent(&tx, id, now, known)?;
        tx.execute("DELETE FROM outbox WHERE id = ?", [id.0]).db()?;
        if let Some(job) = append {
            jobs::insert(&tx, account, None, &job, &raw, "queued")?;
        }
        let prepared = answered.is_some();
        if let Some((remote, edit)) = answered {
            edit.prepare(&tx, account, &remote)?;
        }
        tx.commit().db()?;
        self.edit_pending |= prepared;
        self.outcomes.left(id);
        Ok(())
    }

    /// Takes a Message out of the Outbox before it leaves (undo): only a queued or a failed one.
    /// An Outbox Message's Draft with its files, left in the Outbox (the Outbox reader).
    pub fn outbox_draft(&self, id: OutboxId) -> Result<Draft> {
        let found = self
            .conn
            .query_row("SELECT 1 FROM outbox WHERE id = ?", [id.0], |_| Ok(()))
            .optional()
            .db()?;
        if found.is_none() {
            return Err(Error::NotFound(format!("outbox message {}", id.0)));
        }
        draft(&self.conn, id.0)
    }

    pub fn take_outbox(&mut self, id: OutboxId) -> Result<(AccountId, Draft)> {
        self.take_with(id, |_, _, draft| Ok(draft))
    }

    pub(crate) fn take_with<T>(
        &mut self,
        id: OutboxId,
        restore: impl FnOnce(&Connection, AccountId, Draft) -> Result<T>,
    ) -> Result<(AccountId, T)> {
        let tx = self.conn.transaction().db()?;
        let (account, state, message_id): (i64, String, String) = tx
            .query_row(
                "SELECT account, state, message_id FROM outbox WHERE id = ?",
                [id.0],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .db()?
            .ok_or_else(|| Error::NotFound(format!("outbox message {}", id.0)))?;
        if state == "sending" {
            return Err(Error::Invalid(
                "The message is being sent and cannot be stopped now.".into(),
            ));
        }
        let account = AccountId(account);
        let draft = draft(&tx, id.0)?;
        let ending = Ending {
            id,
            account,
            message_id,
            replied_message_id: draft.in_reply_to.clone(),
        };
        let taken = restore(&tx, account, draft)?;
        crate::replies::taken(&tx, id)?;
        tx.execute("DELETE FROM outbox WHERE id = ?", [id.0]).db()?;
        tx.commit().db()?;
        self.outcomes.undone(ending);
        Ok((account, taken))
    }

    /// Drops the Account's queued jobs and Outbox Messages and runs `then` (the store removal)
    /// in one transaction of this file. Returns the number of jobs and the Outbox Messages.
    pub fn remove_account(
        &mut self,
        account: AccountId,
        then: impl FnOnce() -> Result<()>,
    ) -> Result<(usize, Vec<(OutboxId, Draft)>)> {
        let tx = self.conn.transaction().db()?;
        let jobs = tx
            .query_row(
                "SELECT count(*) FROM actions WHERE account = ? AND job NOT LIKE '{\"Moved\":%'",
                [account.0],
                |r| r.get::<_, i64>(0),
            )
            .db()
            .map(|n| count(n) as usize)?;
        for table in [
            "actions",
            "seen",
            "full_sync",
            "older",
            "draft_imports",
            "draft_retirements",
            "draft_locations",
            "draft_mirrors",
            "local_drafts",
            "action_bases",
            "action_reconcile",
            "invitation_mails",
            "invitations",
            "moves",
            "move_keys",
            "move_plan",
            "sent_bodies",
            "sent_parts",
            "reply_watch",
        ] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE account = ?"),
                [account.0],
            )
            .db()?;
        }
        let rows: Vec<(i64, String)> = tx
            .prepare("SELECT id, message_id FROM outbox WHERE account = ? ORDER BY send_at, id")
            .db()?
            .query_map([account.0], |r| Ok((r.get(0)?, r.get(1)?)))
            .db()?
            .collect::<rusqlite::Result<_>>()
            .db()?;
        let mut endings = Vec::with_capacity(rows.len());
        let mut outbox = Vec::with_capacity(rows.len());
        for (id, message_id) in rows {
            let draft = draft(&tx, id)?;
            endings.push(Ending {
                id: OutboxId(id),
                account,
                message_id,
                replied_message_id: draft.in_reply_to.clone(),
            });
            outbox.push((OutboxId(id), draft));
        }
        tx.execute("DELETE FROM outbox WHERE account = ?", [account.0])
            .db()?;
        then()?;
        tx.commit().db()?;
        for ending in endings {
            self.outcomes.undone(ending);
        }
        Ok((jobs, outbox))
    }

    /// Every Outbox Message, by send time. `now` (ms) tells a scheduled Message that still waits
    /// for its time from one that waits for the undo window or the network.
    pub fn outbox(&self, now: i64) -> Result<Vec<OutboxItem>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT id, account, draft, send_at, state, error, undo_window,
                     EXISTS (SELECT 1 FROM reply_watch w WHERE w.outbox = outbox.id
                             AND w.kind = 'cancel'),
                     message_id, reply, held_ms
                 FROM outbox ORDER BY send_at, id",
            )
            .db()?;
        let rows = stmt
            .query_map([], |r| {
                Ok(Row {
                    id: OutboxId(r.get(0)?),
                    account: AccountId(r.get(1)?),
                    draft: r.get(2)?,
                    send_at: r.get(3)?,
                    state: r.get(4)?,
                    error: r.get(5)?,
                    undo_window: r.get(6)?,
                    cancel_on_reply: r.get(7)?,
                    message_id: r.get(8)?,
                    reply: r.get::<_, Option<i64>>(9)?.map(MessageId),
                    held_ms: r.get(10)?,
                })
            })
            .db()?
            .collect::<rusqlite::Result<Vec<_>>>()
            .db()?;
        rows.into_iter()
            .map(|row| {
                let draft: Draft = parse(&row.draft)?;
                Ok(OutboxItem {
                    scheduled: row.state == "queued" && !row.undo_window && row.send_at > now,
                    cancel_on_reply: row.cancel_on_reply,
                    id: row.id,
                    account: row.account,
                    sent_date: self.outcomes.claim_date(row.id),
                    message_id: row.message_id,
                    reply: row.reply,
                    subject: draft.subject,
                    to: draft.to,
                    send_at: row.send_at.div_euclid(1000),
                    send_at_ms: row.send_at,
                    undo_window: row.undo_window,
                    held_ms: row.held_ms,
                    state: match row.state.as_str() {
                        "queued" => OutboxState::Queued,
                        "sending" => OutboxState::Sending,
                        _ => OutboxState::Failed(row.error.unwrap_or_default()),
                    },
                })
            })
            .collect()
    }

    /// When the Message `id` leaves (ms), and the rest of its undo window while that is held;
    /// `None` when it is not in its undo window.
    pub fn deadline(&self, id: OutboxId) -> Result<Option<(i64, Option<i64>)>> {
        self.conn
            .query_row(
                "SELECT send_at, held_ms FROM outbox WHERE id = ? AND undo_window",
                [id.0],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .db()
    }
}

/// An Outbox row as [`Queue::outbox`] reads it.
struct Row {
    id: OutboxId,
    account: AccountId,
    draft: String,
    send_at: i64,
    state: String,
    error: Option<String>,
    undo_window: bool,
    cancel_on_reply: bool,
    message_id: String,
    reply: Option<MessageId>,
    held_ms: Option<i64>,
}

/// A stored Draft with its attachments.
fn draft(conn: &Connection, id: i64) -> Result<Draft> {
    let json: String = conn
        .query_row("SELECT draft FROM outbox WHERE id = ?", [id], |r| r.get(0))
        .db()?;
    let mut draft: Draft = parse(&json)?;
    let mut stmt = conn
        .prepare_cached(
            "SELECT name, mime_type, content_id, data FROM outbox_files WHERE outbox = ?
             ORDER BY pos",
        )
        .db()?;
    draft.attachments = stmt
        .query_map([id], |r| {
            Ok(DraftAttachment {
                name: r.get(0)?,
                mime_type: r.get(1)?,
                content_id: r.get(2)?,
                data: r.get(3)?,
            })
        })
        .db()?
        .collect::<rusqlite::Result<_>>()
        .db()?;
    Ok(draft)
}

/// A SQLite count as `u64`.
fn count(n: i64) -> u64 {
    u64::try_from(n).unwrap_or(0)
}

/// One Outbox Message, its attachments in `outbox_files`.
pub(crate) fn insert_outbox(
    tx: &rusqlite::Transaction<'_>,
    mut new: NewOutbox,
) -> Result<OutboxId> {
    let files = std::mem::take(&mut new.draft.attachments);
    let id: i64 = tx
        .query_row(
            "INSERT INTO outbox (account, draft, message_id, provider_thread, reply,
                 send_at, undo_window, state)
             VALUES (?, ?, ?, ?, ?, ?, ?, 'queued') RETURNING id",
            params![
                new.account.0,
                json(&new.draft)?,
                new.message_id,
                new.provider_thread,
                new.reply.map(|r| r.0),
                new.send_at,
                new.undo_window,
            ],
            |r| r.get(0),
        )
        .db()?;
    let mut insert = tx
        .prepare_cached(
            "INSERT INTO outbox_files (outbox, pos, name, mime_type, content_id, data)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .db()?;
    for (pos, f) in (0_i64..).zip(&files) {
        insert
            .execute(params![id, pos, f.name, f.mime_type, f.content_id, f.data])
            .db()?;
    }
    Ok(OutboxId(id))
}

pub(crate) fn json<T: Serialize>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|e| Error::Storage(e.to_string()))
}

pub(crate) fn parse<T: for<'de> Deserialize<'de>>(text: &str) -> Result<T> {
    serde_json::from_str(text).map_err(|e| Error::Storage(format!("queue file: {e}")))
}

/// SQLite errors as [`Error::Storage`].
pub(crate) trait Db<T> {
    fn db(self) -> Result<T>;
}

impl<T> Db<T> for rusqlite::Result<T> {
    fn db(self) -> Result<T> {
        self.map_err(|e| Error::Storage(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new(account: i64, send_at: i64) -> NewOutbox {
        NewOutbox {
            account: AccountId(account),
            draft: Draft {
                subject: "Hello".into(),
                attachments: vec![DraftAttachment {
                    name: "a.txt".into(),
                    mime_type: "text/plain".into(),
                    data: vec![0, 1, 2, 255],
                    content_id: Some("img1".into()),
                }],
                ..Draft::default()
            },
            message_id: "x@example.com".into(),
            provider_thread: Some("t-1".into()),
            reply: None,
            send_at,
            undo_window: true,
        }
    }

    #[test]
    fn an_interrupted_delivery_waits_for_explicit_retry_with_the_same_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("q.sqlite3");
        let mut q = Queue::open(&path).unwrap();
        let id = q.add_outbox(new(1, 1_000)).unwrap();
        assert!(q.claim_due(AccountId(1), 999).unwrap().is_none());
        assert!(q.claim_due(AccountId(2), 5_000).unwrap().is_none());
        let claimed = q.claim_due(AccountId(1), 1_000).unwrap().unwrap();
        assert_eq!(claimed.id, id);
        assert_eq!(claimed.draft.attachments, new(1, 0).draft.attachments);
        assert_eq!(q.outbox(0).unwrap()[0].state, OutboxState::Sending);
        assert!(q.take_outbox(id).is_err(), "no undo while sending");
        assert!(matches!(q.send_now(id, 2000), Err(Error::Invalid(_))));
        assert!(q.set_undo_held(id, 2000, true).unwrap().is_none());
        drop(q);
        let mut q = Queue::open(&path).unwrap();
        // A crash during preparation is safe to retry. After the wire boundary the
        // server may have accepted it, so a crash needs explicit review.
        assert_eq!(q.claim_due(AccountId(1), 1000).unwrap().unwrap().id, id);
        q.mark_submitting(id).unwrap();
        drop(q);

        let mut q = Queue::open(&path).unwrap();
        assert_eq!(
            q.outbox(0).unwrap()[0].state,
            OutboxState::Failed(Error::SendUnconfirmed.to_string())
        );
        assert!(q.claim_due(AccountId(1), i64::MAX).unwrap().is_none());
        q.send_now(id, 2_000).unwrap();
        assert_eq!(q.next_due(AccountId(1)).unwrap(), Some(2_000));
        let (account, draft) = q.take_outbox(id).unwrap();
        assert_eq!((account, draft.subject.as_str()), (AccountId(1), "Hello"));
        assert!(q.outbox(0).unwrap().is_empty());
    }

    #[test]
    fn the_outbox_reader_reads_a_message_and_leaves_it_queued() {
        let dir = tempfile::tempdir().unwrap();
        let mut q = Queue::open(&dir.path().join("q.sqlite3")).unwrap();
        let id = q.add_outbox(new(1, 1_000)).unwrap();
        let draft = q.outbox_draft(id).unwrap();
        assert_eq!(draft.subject, "Hello");
        assert_eq!(draft.attachments, new(1, 0).draft.attachments);
        assert_eq!(q.outbox(0).unwrap().len(), 1, "reading takes nothing out");
        q.take_outbox(id).unwrap();
        assert!(matches!(q.outbox_draft(id), Err(Error::NotFound(_))));
    }

    /// The server took the Message while another connection holds the write lock for a moment.
    /// Its removal from the Outbox reads before it writes, and it still waits for the lock.
    #[test]
    fn a_completed_send_waits_for_a_short_write_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("q.sqlite3");
        let mut q = Queue::open(&path).unwrap();
        let id = q.add_outbox(new(1, 1_000)).unwrap();
        q.claim_due(AccountId(1), 1_000).unwrap().unwrap();
        q.mark_submitting(id).unwrap();
        let lock = hold_write_lock(&path);
        q.complete_send(id, AccountId(1), None, vec![], None, 0, &[])
            .unwrap();
        lock.join().unwrap();
        assert!(q.outbox(0).unwrap().is_empty());
    }

    /// Holds the write lock of the file at `path` on its own connection for 300 ms. Returns
    /// when the lock is taken.
    fn hold_write_lock(path: &Path) -> std::thread::JoinHandle<()> {
        let path = path.to_owned();
        let (taken, wait) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let mut db = Connection::open(path).unwrap();
            let lock = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .unwrap();
            taken.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(300));
            drop(lock);
        });
        wait.recv().unwrap();
        holder
    }

    /// Version 13 makes the action table again with a count per job. Every job stays with its
    /// id and state (a job being sent goes back to the queue), and no id is used again.
    #[test]
    fn migrating_v12_keeps_every_job_and_its_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue");
        drop(Queue::open(&path).unwrap());
        let old = Connection::open(&path).unwrap();
        old.execute_batch(&format!(
            "DROP TABLE actions;
             {}
             PRAGMA user_version=12;
             INSERT INTO actions (id, account, remote_id, header, job, raw, state) VALUES
                (3, 1, 'm1', 'a@example.com', '{{\"Moved\":{{\"folder\":\"Archive\"}}}}',
                    NULL, 'held'),
                (5, 1, 'm2', NULL, 'job-5', NULL, 'sending'),
                (9, 1, NULL, NULL, 'job-9', x'0102', 'queued');
             DELETE FROM actions WHERE id = 9;",
            &SCHEMA[..SCHEMA.find("CREATE TABLE outbox").unwrap()]
        ))
        .unwrap();
        drop(old);
        let queue = Queue::open(&path).unwrap();
        let rows: Vec<(i64, Option<String>, String, String, u32, i64)> = queue
            .conn
            .prepare("SELECT id, remote_id, job, state, attempts, next_at FROM actions ORDER BY id")
            .unwrap()
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let row = |id, remote: Option<&str>, job: &str, state: &str| {
            (
                id,
                remote.map(str::to_owned),
                job.to_owned(),
                state.to_owned(),
                0,
                0,
            )
        };
        assert_eq!(
            rows,
            [
                row(3, Some("m1"), r#"{"Moved":{"folder":"Archive"}}"#, "held"),
                row(5, Some("m2"), "job-5", "queued"),
            ]
        );
        assert_eq!(queue.markers(AccountId(1)).unwrap().len(), 1);
        let id = jobs::insert(
            &queue.conn,
            AccountId(1),
            None,
            &Job::Moved { folder: None },
            &[],
            "failed",
        )
        .unwrap();
        assert_eq!(id, 10, "an id is never used again");
        let version: u32 = (queue.conn)
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, VERSION);
    }

    /// Version 12 saves each mirrored draft again, once, under the new names.
    #[test]
    fn migrating_v11_saves_each_mirrored_draft_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue");
        drop(Queue::open(&path).unwrap());
        let old = Connection::open(&path).unwrap();
        old.execute_batch(
            "PRAGMA user_version=11;
             INSERT INTO draft_mirrors(account,key,revision,deleted,pending,first_pending,due,attempted,location_revision,location) VALUES
                (1,'mirrored',3,0,0,90,93,1,3,'loc-a'),
                (1,'edited',4,0,1,500,503,1,3,'loc-b'),
                (1,'removing',2,1,1,0,0,1,2,'loc-c'),
                (1,'removed',5,1,0,0,0,1,5,NULL),
                (2,'never',1,0,0,80,83,0,NULL,NULL);",
        )
        .unwrap();
        drop(old);
        let queue = Queue::open(&path).unwrap();
        type Row = (String, bool, i64, i64, Option<i64>, Option<String>);
        let rows: Vec<Row> = queue
            .conn
            .prepare("SELECT key,pending,first_pending,due,location_revision,location FROM draft_mirrors ORDER BY rowid")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let row =
            |key: &str, pending, first, due, revision: Option<i64>, location: Option<&str>| {
                (
                    key.to_owned(),
                    pending,
                    first,
                    due,
                    revision,
                    location.map(str::to_owned),
                )
            };
        assert_eq!(
            rows,
            [
                row("mirrored", true, 0, 0, None, Some("loc-a")),
                row("edited", true, 500, 503, None, Some("loc-b")),
                row("removing", true, 0, 0, None, Some("loc-c")),
                row("removed", false, 0, 0, Some(5), None),
                row("never", false, 80, 83, None, None),
            ]
        );
        // Due now, as the first draft to mirror.
        let due = queue.next_draft_due(AccountId(1)).unwrap();
        assert_eq!(due, Some(0));
        // A second open changes nothing.
        drop(queue);
        let queue = Queue::open(&path).unwrap();
        let pending: i64 = queue
            .conn
            .query_row(
                "SELECT count(*) FROM draft_mirrors WHERE pending",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(pending, 3);
    }

    #[test]
    fn migrating_v4_preserves_files_and_never_reuses_an_issued_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue");
        let old = Connection::open(&path).unwrap();
        old.execute_batch(SCHEMA).unwrap();
        old.execute_batch(SCHEMA_2).unwrap();
        old.execute_batch("ALTER TABLE seen ADD COLUMN counted INTEGER NOT NULL DEFAULT 1;")
            .unwrap();
        old.execute_batch(crate::edits::SCHEMA).unwrap();
        old.execute_batch("PRAGMA user_version=4;").unwrap();
        let original = new(1, 5000);
        old.execute(
            "INSERT INTO outbox VALUES (71, 1, ?1, 'original@example.com', 'thread', 9, 5000, 'queued', NULL)",
            [json(&Draft {attachments: Vec::new(), ..original.draft.clone()}).unwrap()],
        ).unwrap();
        old.execute(
            "INSERT INTO outbox_files VALUES (71, 0, 'a.txt', 'text/plain', 'img1', ?)",
            [&original.draft.attachments[0].data],
        )
        .unwrap();
        drop(old);
        let mut queue = Queue::open(&path).unwrap();
        let claimed = queue.claim_due(AccountId(1), 5000).unwrap().unwrap();
        assert_eq!(claimed.id, OutboxId(71));
        assert_eq!(claimed.message_id, "original@example.com");
        assert_eq!(claimed.provider_thread.as_deref(), Some("thread"));
        assert_eq!(claimed.reply, Some(MessageId(9)));
        assert_eq!(claimed.draft.attachments, original.draft.attachments);
        queue
            .complete_send(claimed.id, AccountId(1), None, vec![], None, 0, &[])
            .unwrap();
        assert!(
            !queue
                .conn
                .prepare("SELECT 1 FROM outbox_files")
                .unwrap()
                .exists([])
                .unwrap()
        );
        let next = queue.add_outbox(new(1, 1000)).unwrap();
        assert!(next > claimed.id);
        queue.take_outbox(next).unwrap();
        drop(queue);
        let mut queue = Queue::open(&path).unwrap();
        assert!(queue.add_outbox(new(1, 2000)).unwrap() > next);
    }

    /// A schema-6 file with Outbox Messages takes the iMIP marks: its Messages, files and ids
    /// stay, and a mark queues the mails of one change once.
    #[test]
    fn migrating_v6_keeps_the_outbox_and_adds_the_imip_marks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue");
        let mut queue = Queue::open(&path).unwrap();
        let queued = queue.add_outbox(new(1, 5000)).unwrap();
        queue
            .conn
            .execute_batch(
                "DROP TABLE move_plan; DROP TABLE move_keys; DROP TABLE moves; DROP TABLE invitation_mails; DROP TABLE invitations;
                 DROP TABLE own_answers; DROP TABLE imip_sent;
                 PRAGMA user_version=6;",
            )
            .unwrap();
        drop(queue);
        let mut queue = Queue::open(&path).unwrap();
        let version: u32 = (queue.conn)
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, VERSION);
        let ids = (queue.add_invitations(AccountId(1), "req-1", 6000, vec![new(1, 6000)])).unwrap();
        assert_eq!(ids.len(), 1);
        assert!(ids[0] > queued);
        let again = queue.add_invitations(AccountId(1), "req-1", 6000, vec![new(1, 6000)]);
        assert_eq!(again.unwrap(), []);
        let claimed = queue.claim_due(AccountId(1), 5000).unwrap().unwrap();
        assert_eq!(claimed.id, queued);
        assert_eq!(claimed.draft.attachments, new(1, 0).draft.attachments);
        assert_eq!(queue.outbox(0).unwrap().len(), 2);
    }

    /// The own-answer marks of a calendar conflict survive a restart; a conflict that
    /// stays open adds to them, a new conflict replaces them, and the end of "Keep mine" clears
    /// them. A schema-7 file takes the table.
    #[test]
    fn own_answer_marks_survive_a_restart_and_go_when_keep_mine_ends() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue");
        let queue = Queue::open(&path).unwrap();
        queue
            .conn
            .execute_batch(
                "DROP TABLE move_plan; DROP TABLE move_keys; DROP TABLE moves; DROP TABLE invitation_mails; DROP TABLE invitations;
                 DROP TABLE own_answers; PRAGMA user_version=7;",
            )
            .unwrap();
        drop(queue);
        let mut queue = Queue::open(&path).unwrap();
        let (me, other) = (AccountId(1), AccountId(2));
        let rid = Some("20261209T090000Z".to_owned());
        queue.mark_own_answers(me, 3, "inv", &[None], true).unwrap();
        queue
            .mark_own_answers(other, 3, "inv", &[None], true)
            .unwrap();
        queue
            .mark_own_answers(me, 3, "inv", std::slice::from_ref(&rid), false)
            .unwrap();
        drop(queue);
        let mut queue = Queue::open(&path).unwrap();
        let marks = |queue: &Queue, account| queue.own_answers(account, 3, "inv").unwrap();
        assert_eq!(marks(&queue, me), HashSet::from([None, rid.clone()]));
        queue
            .mark_own_answers(me, 3, "inv", std::slice::from_ref(&rid), true)
            .unwrap();
        assert_eq!(marks(&queue, me), HashSet::from([rid]));
        queue.clear_own_answers(me, 3, "inv").unwrap();
        assert!(marks(&queue, me).is_empty());
        assert_eq!(marks(&queue, other), HashSet::from([None]));
        assert!(queue.own_answers(me, 4, "inv").unwrap().is_empty());
    }

    #[test]
    fn startup_resumes_a_held_window_with_its_remaining_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue");
        let mut queue = Queue::open(&path).unwrap();
        let id = queue.add_outbox(new(1, 10_000)).unwrap();
        queue.set_undo_held(id, 3_000, true).unwrap();
        assert!(queue.next_due(AccountId(1)).unwrap().is_none());
        assert!(queue.claim_due(AccountId(1), i64::MAX).unwrap().is_none());
        drop(queue);
        let clock = crate::clock::Clock::new();
        let before = clock.now_ms();
        let mut queue = Queue::open(&path).unwrap();
        let due = queue.next_due(AccountId(1)).unwrap().unwrap();
        assert!((before + 6999..=clock.now_ms() + 7001).contains(&due));
        assert!(queue.claim_due(AccountId(1), due - 1).unwrap().is_none());
        assert_eq!(queue.claim_due(AccountId(1), due).unwrap().unwrap().id, id);
    }

    #[test]
    fn overlapping_folder_pages_count_a_message_once_after_an_upgrade_and_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue");
        let old = Connection::open(&path).unwrap();
        old.execute_batch(SCHEMA).unwrap();
        old.execute_batch(SCHEMA_2).unwrap();
        old.execute_batch(
            "PRAGMA user_version=2;
            INSERT INTO full_sync(account,messages,cursor) VALUES(1,1,'first');
            INSERT INTO seen VALUES(1,'existing');",
        )
        .unwrap();
        drop(old);
        let a = AccountId(1);
        let mut q = Queue::open(&path).unwrap();
        q.protect_seen(a, ["foreground"].into_iter()).unwrap();
        let page = SyncCursor("next".into());
        assert_eq!(
            q.add_seen(
                a,
                [("existing", true), ("foreground", true), ("bad", false)],
                &page
            )
            .unwrap(),
            2
        );
        drop(q);
        let mut q = Queue::open(&path).unwrap();
        assert_eq!(q.full_sync(a).unwrap(), Some(Some(page.clone())));
        assert_eq!(
            q.add_seen(
                a,
                [("foreground", true), ("another", true), ("another", true)],
                &page
            )
            .unwrap(),
            3
        );
        assert_eq!(q.seen(a).unwrap().len(), 4);
    }

    #[test]
    fn upgrading_a_sending_v3_job_preserves_progress_and_reconciles_unknown_flags() {
        use crate::edits::Resolution;
        use hyperbox_core::contract::model::FlagChanges;
        use hyperbox_core::contract::source::Action;
        use hyperbox_store::SqliteStore;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue");
        let old = Connection::open(&path).unwrap();
        old.execute_batch(SCHEMA).unwrap();
        old.execute_batch(SCHEMA_2).unwrap();
        old.execute_batch(
            "ALTER TABLE seen ADD COLUMN counted INTEGER NOT NULL DEFAULT 1;
            PRAGMA user_version=3; INSERT INTO full_sync VALUES (1,2,'checkpoint');
            INSERT INTO seen VALUES (1,'m',1);",
        )
        .unwrap();
        let job = Job::Apply(Action::SetFlags {
            remote_id: "m".into(),
            changes: FlagChanges {
                starred: Some(true),
                ..Default::default()
            },
        });
        old.execute(
            "INSERT INTO actions(account,remote_id,job,state) VALUES (1,'m',?,'sending')",
            [json(&job).unwrap()],
        )
        .unwrap();
        drop(old);
        let account = AccountId(1);
        let mut queue = Queue::open(&path).unwrap();
        assert_eq!(
            queue.full_sync(account).unwrap(),
            Some(Some(SyncCursor("checkpoint".into())))
        );
        assert_eq!(queue.seen(account).unwrap(), ["m".to_string()].into());
        let pending = queue.claim_job(account, 0).unwrap().unwrap();
        assert_eq!(pending.job, job);
        let mut store = SqliteStore::in_memory().unwrap();
        assert!(
            queue
                .settle_action(&mut store, account, &pending, Resolution::Rejected)
                .unwrap()
        );
        drop(queue);
        let mut queue = Queue::open(&path).unwrap();
        assert!(queue.claim_job(account, 0).unwrap().is_none());
        assert_eq!(queue.rechecks(account).unwrap(), ["m"]);
        queue.observed(account, "m", Some("folders")).unwrap();
        assert_eq!(queue.rechecks(account).unwrap(), ["m"]);
        queue.observed(account, "m", Some("flags")).unwrap();
        assert!(queue.rechecks(account).unwrap().is_empty());
    }

    #[test]
    fn a_newer_queue_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("q.sqlite3");
        Connection::open(&path)
            .unwrap()
            .pragma_update(None, "user_version", VERSION + 1)
            .unwrap();
        assert!(matches!(Queue::open(&path), Err(Error::Storage(_))));
    }
}
