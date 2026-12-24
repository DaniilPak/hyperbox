//! Local composition, Outbox association, and the journal of remote draft copies.
use std::collections::BTreeSet;
use std::sync::Arc;

use hyperbox_core::contract::model::{AccountId, Draft, DraftAttachment, FolderRole, MessageId};
use hyperbox_core::contract::source::Action;
use hyperbox_core::contract::{Error, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::db::State;
use crate::edits::Projection;
use crate::queue::{Db, Queue, json, parse};
use crate::{Engine, Event, OutboxId, OutboxState};

pub(crate) const SCHEMA: &str = "
CREATE TABLE local_drafts (
    key TEXT PRIMARY KEY, account INTEGER NOT NULL, revision INTEGER NOT NULL,
    updated INTEGER NOT NULL, editor TEXT NOT NULL, summary TEXT NOT NULL,
    content TEXT NOT NULL, original TEXT,
    outbox INTEGER UNIQUE REFERENCES outbox(id) ON DELETE SET NULL
);
CREATE INDEX drafts_by_update ON local_drafts(updated DESC);
CREATE TABLE draft_imports (
    account INTEGER NOT NULL, remote TEXT NOT NULL,
    key TEXT NOT NULL REFERENCES local_drafts(key) ON DELETE CASCADE,
    PRIMARY KEY(account,remote)
);
CREATE TABLE draft_files (
    key TEXT NOT NULL REFERENCES local_drafts(key) ON DELETE CASCADE,
    pos INTEGER NOT NULL, name TEXT NOT NULL, mime_type TEXT NOT NULL, cid TEXT, data BLOB NOT NULL,
    PRIMARY KEY(key,pos)
);
CREATE TABLE draft_mirrors (
    account INTEGER NOT NULL, key TEXT NOT NULL, revision INTEGER NOT NULL,
    deleted INTEGER NOT NULL, pending INTEGER NOT NULL, first_pending INTEGER NOT NULL, due INTEGER NOT NULL, signing_key BLOB NOT NULL DEFAULT (randomblob(32)),
    attempted INTEGER NOT NULL DEFAULT 0, location_revision INTEGER, location TEXT, PRIMARY KEY(account,key)
);
-- A confirmed physical copy can remain in the header cache after its server replacement.
CREATE TABLE draft_locations (
    account INTEGER NOT NULL, key TEXT NOT NULL, location TEXT NOT NULL,
    PRIMARY KEY(account,location,key)
);
CREATE TRIGGER remember_draft_location AFTER UPDATE OF location ON draft_mirrors
WHEN NEW.location IS NOT NULL BEGIN
    INSERT OR IGNORE INTO draft_locations VALUES(NEW.account, NEW.key, NEW.location);
END;
CREATE INDEX pending_draft_mirrors ON draft_mirrors(account, pending, due);
";

/// Version 14: the size and time (Unix seconds) of each draft's last server copy, so a large
/// draft is not sent again in full every few seconds while the person types.
pub(crate) const SCHEMA_14: &str = "
ALTER TABLE draft_mirrors ADD COLUMN uploaded_bytes INTEGER NOT NULL DEFAULT 0;
ALTER TABLE draft_mirrors ADD COLUMN uploaded_at INTEGER NOT NULL DEFAULT 0;
";

/// Adds the columns of [`SCHEMA_14`] once: a file can say an older version than its tables.
pub(crate) fn migrate_14(db: &Connection) -> Result<()> {
    let done: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('draft_mirrors')
             WHERE name='uploaded_bytes')",
            [],
            |r| r.get(0),
        )
        .db()?;
    if !done {
        db.execute_batch(SCHEMA_14).db()?;
    }
    Ok(())
}

/// Version 15: the server drafts of other clients that a local editor came from (an import),
/// once that editor was sent or discarded. Each goes to the Trash through a queued job
/// ([`trash_retired`]); a row stays until that job is queued, so a stop on the way loses none.
pub(crate) const SCHEMA_15: &str = "
CREATE TABLE IF NOT EXISTS draft_retirements (
    account INTEGER NOT NULL, remote TEXT NOT NULL, PRIMARY KEY(account, remote)
) WITHOUT ROWID;
";

/// A server copy larger than this is a large draft (attachments, inline images).
const LARGE_DRAFT: i64 = 1024 * 1024;
/// A large draft goes to the server again at most this often (seconds) while it changes.
const LARGE_DRAFT_GAP: i64 = 60;

/// The composer owns these JSON formats. The list can be read without loading bodies or files.
pub struct EditorDraft {
    pub key: String,
    pub account: AccountId,
    pub revision: i64,
    pub updated: i64,
    pub editor: String,
    pub summary: String,
    pub content: Draft,
}

#[derive(serde::Serialize)]
pub struct DraftLocation {
    pub account: AccountId,
    pub key: String,
    pub location: String,
}

pub(crate) struct MirrorDraft {
    pub key: String,
    pub revision: i64,
    pub updated: i64,
    pub draft: Option<Draft>,
}

/// When the server copy of an edit made at `edited` is due. Three quiet seconds coalesce
/// normal typing; a continuous edit still reaches the server within twenty seconds of the
/// first unmirrored snapshot (`first_pending`). A large draft (`uploaded`: the size and time of
/// its last copy) waits a minute after that copy, so it is not sent again in full every few
/// seconds.
fn mirror_due(edited: i64, first_pending: Option<i64>, uploaded: (i64, i64)) -> i64 {
    let quiet = edited.saturating_add(3);
    let due = first_pending.map_or(quiet, |first| quiet.min(first.saturating_add(20)));
    match uploaded {
        (bytes, at) if bytes > LARGE_DRAFT => due.max(at.saturating_add(LARGE_DRAFT_GAP)),
        _ => due,
    }
}

/// Marks the draft's server copy as due: for an edit made at `edited`, or now for a delete.
fn mark(
    db: &Connection,
    account: i64,
    key: &str,
    revision: i64,
    edited: Option<i64>,
) -> Result<()> {
    let old: Option<(bool, i64, i64, i64)> = db
        .prepare_cached(
            "SELECT pending,first_pending,uploaded_bytes,uploaded_at FROM draft_mirrors
             WHERE account=? AND key=?",
        )
        .db()?
        .query_row(params![account, key], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .optional()
        .db()?;
    let first_pending = old.and_then(|(pending, first, ..)| pending.then_some(first));
    let first = first_pending.or(edited).unwrap_or(0);
    let due = edited.map_or(0, |at| {
        let uploaded = old.map_or((0, 0), |(_, _, bytes, at)| (bytes, at));
        mirror_due(at, first_pending, uploaded)
    });
    db.execute("INSERT INTO draft_mirrors(account,key,revision,deleted,pending,first_pending,due) VALUES (?1,?2,?3,?4,1,?5,?6)
        ON CONFLICT(account,key) DO UPDATE SET revision=excluded.revision,deleted=excluded.deleted,pending=1,
        first_pending=excluded.first_pending,due=excluded.due",
        params![account,key,revision,edited.is_none(),first,due]).db()?;
    Ok(())
}

fn write(db: &Connection, d: &EditorDraft, original: Option<&Draft>) -> Result<()> {
    let origin = original.map(json).transpose()?;
    db.execute("INSERT INTO local_drafts(key,account,revision,updated,editor,summary,content,original)
        VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
        ON CONFLICT(key) DO UPDATE SET account=excluded.account,revision=excluded.revision,
        updated=excluded.updated,editor=excluded.editor,summary=excluded.summary,content=excluded.content",
        params![d.key,d.account.0,d.revision,d.updated,d.editor,d.summary,json(&d.content)?,origin]).db()?;
    Ok(())
}

fn read_file(r: &rusqlite::Row<'_>) -> rusqlite::Result<DraftAttachment> {
    Ok(DraftAttachment {
        name: r.get(0)?,
        mime_type: r.get(1)?,
        content_id: r.get(2)?,
        data: r.get(3)?,
    })
}

fn load_files(db: &Connection, key: &str) -> Result<Vec<DraftAttachment>> {
    db.prepare_cached("SELECT name,mime_type,cid,data FROM draft_files WHERE key=? ORDER BY pos")
        .db()?
        .query_map([key], read_file)
        .db()?
        .collect::<rusqlite::Result<_>>()
        .db()
}

fn file_positions(db: &Connection, key: &str) -> Result<Vec<i64>> {
    db.prepare_cached("SELECT pos FROM draft_files WHERE key=? ORDER BY pos")
        .db()?
        .query_map([key], |r| r.get(0))
        .db()?
        .collect::<rusqlite::Result<_>>()
        .db()
}

fn store_files<'a>(
    db: &Connection,
    key: &str,
    files: impl IntoIterator<Item = (i64, &'a DraftAttachment)>,
) -> Result<()> {
    let mut insert = db
        .prepare_cached("INSERT INTO draft_files VALUES (?,?,?,?,?,?)")
        .db()?;
    for (pos, file) in files {
        insert
            .execute(params![
                key,
                pos,
                file.name,
                file.mime_type,
                file.content_id,
                file.data
            ])
            .db()?;
    }
    Ok(())
}

struct FileSelection {
    selected: Vec<i64>,
    additions: Vec<(i64, DraftAttachment)>,
}

fn reconcile_files(db: &Connection, key: &str, selection: FileSelection) -> Result<()> {
    let wanted: BTreeSet<_> = selection.selected.into_iter().collect();
    if wanted.first().is_some_and(|pos| *pos < 0) {
        return Err(Error::Invalid("Invalid draft attachment ID.".into()));
    }
    let mut present: BTreeSet<_> = file_positions(db, key)?.into_iter().collect();
    // A retry may supply bytes for an existing immutable position. Preserve its original bytes.
    store_files(
        db,
        key,
        selection.additions.iter().filter_map(|(pos, file)| {
            (wanted.contains(pos) && present.insert(*pos)).then_some((*pos, file))
        }),
    )?;
    if !wanted.is_subset(&present) {
        return Err(Error::Invalid(
            "A selected attachment is missing from the draft.".into(),
        ));
    }
    let mut remove = db
        .prepare_cached("DELETE FROM draft_files WHERE key=? AND pos=?")
        .db()?;
    for pos in present.difference(&wanted) {
        remove.execute(params![key, pos]).db()?;
    }
    Ok(())
}

/// Retain elements the plain-text editor cannot show, while using newly edited recipients/body.
fn apply_original(draft: &mut Draft, original: &Draft) {
    draft.reply_to.clone_from(&original.reply_to);
    draft.references.clone_from(&original.references);
    draft.in_reply_to.clone_from(&original.in_reply_to);
    if draft.text.trim_end() == original.text.trim_end() {
        draft.html.clone_from(&original.html);
    }
}

fn install_original(db: &Connection, mut editor: EditorDraft, mut original: Draft) -> Result<()> {
    let files = std::mem::take(&mut original.attachments);
    apply_original(&mut editor.content, &original);
    editor.content.attachments.clear();
    write(db, &editor, Some(&original))?;
    store_files(
        db,
        &editor.key,
        files.iter().enumerate().map(|(i, file)| (i as i64, file)),
    )
}

fn stop_mirror(db: &Connection, account: i64, key: &str, revision: i64) -> Result<()> {
    if db
        .prepare_cached("SELECT 1 FROM draft_mirrors WHERE account=? AND key=?")
        .db()?
        .exists(params![account, key])
        .db()?
    {
        mark(db, account, key, revision, None)?;
    }
    Ok(())
}

enum SaveOutcome {
    Stale,
    Saved {
        moved: Option<AccountId>,
        created: bool,
    },
}

fn save(
    db: &Connection,
    mut d: EditorDraft,
    original: Option<Draft>,
    mirror: bool,
) -> Result<SaveOutcome> {
    let old: Option<(i64, i64, Option<i64>, Option<String>)> = db
        .query_row(
            "SELECT account,revision,outbox,original FROM local_drafts WHERE key=?",
            [&d.key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .db()?;
    let created = old.is_none();
    if created {
        let latest: Option<i64> = db
            .query_row(
                "SELECT max(revision) FROM draft_mirrors WHERE key=?",
                [&d.key],
                |r| r.get(0),
            )
            .db()?;
        if latest.is_some_and(|revision| revision >= d.revision) {
            return Ok(SaveOutcome::Stale);
        }
    }
    let mut moved = None;
    if let Some((account, revision, outbox, base)) = old {
        if outbox.is_some() {
            return Err(Error::Invalid(
                "This draft is already in the Outbox.".into(),
            ));
        }
        if revision >= d.revision {
            return Ok(SaveOutcome::Stale);
        }
        if account != d.account.0 {
            stop_mirror(db, account, &d.key, d.revision)?;
            moved = Some(AccountId(account));
        }
        if let Some(base) = base {
            apply_original(&mut d.content, &parse(&base)?);
        }
    }
    if mirror || !created {
        mark(db, d.account.0, &d.key, d.revision, Some(d.updated))?;
    }
    if let Some(original) = original.filter(|_| created) {
        install_original(db, d, original)?;
    } else {
        write(db, &d, None)?;
    }
    Ok(SaveOutcome::Saved { moved, created })
}

pub(crate) fn sent(db: &Connection, id: OutboxId) -> Result<()> {
    if let Some((key, account, revision)) = db
        .query_row(
            "SELECT key,account,revision FROM local_drafts WHERE outbox=?",
            [id.0],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            },
        )
        .optional()
        .db()?
    {
        stop_mirror(db, account, &key, revision + 1)?;
        retire_import(db, &key)?;
        db.execute("DELETE FROM local_drafts WHERE key=?", [key])
            .db()?;
    }
    Ok(())
}

/// The editor `key` is sent or discarded: the other client's server draft it was opened from
/// is done with too. Called in the transaction that removes the editor (and its import row).
fn retire_import(db: &Connection, key: &str) -> Result<()> {
    db.execute(
        "INSERT OR IGNORE INTO draft_retirements SELECT account, remote FROM draft_imports
         WHERE key=?",
        [key],
    )
    .db()?;
    Ok(())
}

/// Moves each retired server draft to the Trash, as the person's Trash action does: the store
/// first, then a queued job that the account sends, retries and holds through a move. It is
/// found by its exact server id; one that is gone, or already in the Trash, gets no job, so a
/// second run (after a stop) trashes nothing twice. Returns the accounts whose mail changed.
pub(crate) fn trash_retired(s: &mut State) -> Result<Vec<AccountId>> {
    let State { store, queue } = s;
    queue.recover_edit(store.as_mut())?;
    let rows: Vec<(i64, String)> = queue
        .conn
        .prepare_cached("SELECT account, remote FROM draft_retirements")
        .db()?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .db()?
        .collect::<rusqlite::Result<_>>()
        .db()?;
    let mut changed = Vec::new();
    for (account, remote) in rows {
        let account = AccountId(account);
        let ids = [remote.clone()];
        let mut found = None;
        for thread in store.threads_for_remote(account, &ids)? {
            found = store
                .thread(thread)?
                .into_iter()
                .map(|(meta, _)| meta)
                .find(|meta| meta.remote_id == remote);
            if found.is_some() {
                break;
            }
        }
        if let Some(meta) = found {
            let trash = store
                .folders(account)?
                .into_iter()
                .find(|f| f.role == Some(FolderRole::Trash))
                .map(|f| f.id);
            if !trash.is_some_and(|t| meta.folders.contains(&t)) {
                let action = Action::Trash {
                    remote_id: remote.clone(),
                };
                let folders = trash.into_iter().collect();
                queue.edit(store.as_mut(), &meta, action, Projection::Folders(folders))?;
                changed.push(account);
            }
        }
        queue
            .conn
            .execute(
                "DELETE FROM draft_retirements WHERE account=? AND remote=?",
                params![account.0, remote],
            )
            .db()?;
    }
    Ok(changed)
}

impl Queue {
    pub(crate) fn pending_draft(
        &self,
        account: AccountId,
        now: i64,
    ) -> Result<Option<MirrorDraft>> {
        let row = self
            .conn
            .query_row(
                "SELECT m.key,m.revision,d.updated,CASE WHEN m.deleted THEN NULL ELSE d.content END
          FROM draft_mirrors m LEFT JOIN local_drafts d ON d.key=m.key AND d.account=m.account
          WHERE m.account=? AND m.pending AND m.due<=? ORDER BY m.due,m.rowid LIMIT 1",
                [account.0, now],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get(1)?,
                        r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                        r.get::<_, Option<String>>(3)?,
                    ))
                },
            )
            .optional()
            .db()?;
        row.map(|(key, revision, updated, raw)| {
            let mut draft: Option<Draft> = raw.as_deref().map(parse).transpose()?;
            if let Some(d) = &mut draft {
                d.attachments = load_files(&self.conn, &key)?;
            }
            Ok(MirrorDraft {
                key,
                revision,
                updated,
                draft,
            })
        })
        .transpose()
    }

    /// The Account's drafts with no server copy of their last edit: an upload waits, the server
    /// refused it (an older copy can be there) or keeps no drafts (JMAP). A draft that was only
    /// opened from the server's Drafts is still there, unless a discard sent it to the Trash
    /// before Undo. A draft in the Outbox counts as an Outbox Message.
    pub(crate) fn local_only_drafts(&self, account: AccountId) -> Result<u32> {
        self.conn
            .query_row(
                "SELECT count(*) FROM local_drafts d WHERE d.account=? AND d.outbox IS NULL
                 AND NOT EXISTS(SELECT 1 FROM draft_mirrors m WHERE m.account=d.account AND m.key=d.key
                    AND NOT m.deleted AND m.location IS NOT NULL AND m.location_revision=d.revision)
                 AND (EXISTS(SELECT 1 FROM draft_mirrors m WHERE m.account=d.account AND m.key=d.key)
                    OR NOT EXISTS(SELECT 1 FROM draft_imports i WHERE i.account=d.account AND i.key=d.key))",
                [account.0],
                |r| r.get(0),
            )
            .db()
    }

    pub(crate) fn draft_mirrored(
        &self,
        account: AccountId,
        key: &str,
        revision: i64,
    ) -> Result<()> {
        self.conn
            .execute(
                "UPDATE draft_mirrors SET pending=0 WHERE account=? AND key=? AND revision=?",
                params![account.0, key, revision],
            )
            .db()?;
        Ok(())
    }
}

fn imported(db: &Connection, account: AccountId, remote: &str) -> Result<Option<String>> {
    let row: Option<(String, bool)> = db
        .query_row(
            "SELECT editor, outbox IS NOT NULL FROM draft_imports JOIN local_drafts USING(key)
         WHERE draft_imports.account=? AND remote=?",
            params![account.0, remote],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .db()?;
    match row {
        Some((_, true)) => Err(Error::Invalid(
            "This draft is already in the Outbox.".into(),
        )),
        Some((editor, false)) => Ok(Some(editor)),
        None => Ok(None),
    }
}

fn import(db: &Connection, editor: EditorDraft, original: Draft, remote: &str) -> Result<String> {
    let account = editor.account;
    if let Some(existing) = imported(db, account, remote)? {
        return Ok(existing);
    }
    let state = editor.editor.clone();
    let key = editor.key.clone();
    // A read only caches the foreign message. The first user edit starts its own mirror.
    install_original(db, editor, original)?;
    db.execute(
        "INSERT INTO draft_imports(account,remote,key) VALUES (?,?,?)",
        params![account.0, remote, key],
    )
    .db()?;
    Ok(state)
}

#[derive(Clone)]
pub struct DiscardedEditor {
    original: Option<Draft>,
    files: Vec<(i64, DraftAttachment)>,
    source: Option<(AccountId, String)>,
    mirrored: bool,
}

impl DiscardedEditor {
    pub fn file_metadata(&self) -> Vec<(i64, String, String, u64)> {
        self.files
            .iter()
            .map(|(pos, f)| {
                (
                    *pos,
                    f.name.clone(),
                    f.mime_type.clone(),
                    f.data.len() as u64,
                )
            })
            .collect()
    }
}

impl Engine {
    pub async fn save_editor(
        &self,
        d: EditorDraft,
        original: Option<DiscardedEditor>,
    ) -> Result<()> {
        self.persist_editor(d, original, None).await
    }

    pub async fn save_editor_files(
        &self,
        d: EditorDraft,
        undo: Option<DiscardedEditor>,
        selected: Vec<i64>,
        additions: Vec<(i64, DraftAttachment)>,
    ) -> Result<()> {
        self.persist_editor(
            d,
            undo,
            Some(FileSelection {
                selected,
                additions,
            }),
        )
        .await
    }

    pub async fn editor_file_metadata(
        &self,
        key: String,
    ) -> Result<Vec<(i64, String, String, u64)>> {
        self.inner
            .db
            .call(move |s| {
                let mut query = s.queue.conn.prepare_cached(
                "SELECT pos,name,mime_type,length(data) FROM draft_files WHERE key=? ORDER BY pos",
            ).db()?;
                query
                    .query_map([key], |r| {
                        let bytes: i64 = r.get(3)?;
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?, bytes as u64))
                    })
                    .db()?
                    .collect::<rusqlite::Result<_>>()
                    .db()
            })
            .await
    }

    pub async fn editor_file(&self, key: String, pos: i64) -> Result<DraftAttachment> {
        self.inner
            .db
            .call(move |s| {
                s.queue
                    .conn
                    .query_row(
                        "SELECT name,mime_type,cid,data FROM draft_files WHERE key=? AND pos=?",
                        params![key, pos],
                        read_file,
                    )
                    .optional()
                    .db()?
                    .ok_or_else(|| {
                        Error::Invalid("This draft attachment is no longer available.".into())
                    })
            })
            .await
    }

    async fn persist_editor(
        &self,
        d: EditorDraft,
        undo: Option<DiscardedEditor>,
        selection: Option<FileSelection>,
    ) -> Result<()> {
        let account = d.account;
        let outcome = self
            .inner
            .db
            .call(move |s| {
                crate::local::account(s.store.as_ref(), account)?;
                let tx = s.queue.conn.transaction().db()?;
                let key = d.key.clone();
                let mut undo = undo;
                let mirror = undo.as_ref().is_none_or(|u| u.mirrored);
                let original = undo.as_mut().and_then(|u| u.original.take());
                let outcome = save(&tx, d, original, mirror)?;
                if let SaveOutcome::Saved { created, .. } = outcome {
                    if let Some(undo) = undo.filter(|_| created) {
                        store_files(&tx, &key, undo.files.iter().map(|(pos, f)| (*pos, f)))?;
                        if let Some((account, remote)) = undo.source {
                            tx.execute(
                                "INSERT INTO draft_imports(account,remote,key) VALUES (?,?,?)",
                                params![account.0, remote, key],
                            )
                            .db()?;
                            tx.execute(
                                "DELETE FROM draft_retirements WHERE account=? AND remote=?",
                                params![account.0, remote],
                            )
                            .db()?;
                        }
                    }
                    if let Some(selection) = selection {
                        reconcile_files(&tx, &key, selection)?;
                    }
                }
                tx.commit().db()?;
                Ok(outcome)
            })
            .await?;
        let SaveOutcome::Saved { moved, .. } = outcome else {
            return Ok(());
        };
        self.emit(Event::DraftsChanged { account });
        self.kick(account);
        if let Some(old) = moved {
            self.emit(Event::DraftsChanged { account: old });
            self.kick(old);
        }
        Ok(())
    }

    /// A provider's message location is immutable. Reopening the same foreign copy resumes the
    /// local editor, even offline. An independently changed server draft has a new location.
    pub async fn imported_editor(
        &self,
        account: AccountId,
        remote: String,
    ) -> Result<Option<String>> {
        self.inner
            .db
            .call(move |s| imported(&s.queue.conn, account, &remote))
            .await
    }

    pub async fn import_editor(
        &self,
        draft: EditorDraft,
        original: Draft,
        remote: String,
    ) -> Result<String> {
        let account = draft.account;
        let editor = self
            .inner
            .db
            .call(move |s| {
                crate::local::account(s.store.as_ref(), account)?;
                let tx = s.queue.conn.transaction().db()?;
                let editor = import(&tx, draft, original, &remote)?;
                tx.commit().db()?;
                Ok(editor)
            })
            .await?;
        self.emit(Event::DraftsChanged { account });
        Ok(editor)
    }

    /// Retain sparse file IDs, bytes and imported MIME through the discard toast's Undo.
    pub async fn discard_editor(
        &self,
        key: String,
        revision: i64,
    ) -> Result<Option<DiscardedEditor>> {
        let result = self
            .inner
            .db
            .call(move |s| {
                let tx = s.queue.conn.transaction().db()?;
                let row = tx
                    .query_row(
                        "SELECT account,revision,outbox,original FROM local_drafts WHERE key=?",
                        [&key],
                        |r| {
                            Ok((
                                r.get::<_, i64>(0)?,
                                r.get::<_, i64>(1)?,
                                r.get::<_, Option<i64>>(2)?,
                                r.get::<_, Option<String>>(3)?,
                            ))
                        },
                    )
                    .optional()
                    .db()?;
                let Some((account, old, outbox, original)) = row else {
                    return Ok(None);
                };
                if old >= revision {
                    return Ok(None);
                }
                if outbox.is_some() {
                    return Err(Error::Invalid(
                        "This draft is already in the Outbox.".into(),
                    ));
                }
                let files = tx.prepare_cached("SELECT name,mime_type,cid,data,pos FROM draft_files WHERE key=? ORDER BY pos")
                    .db()?.query_map([&key], |r| Ok((r.get(4)?, read_file(r)?))).db()?.collect::<rusqlite::Result<Vec<_>>>().db()?;
                let original = if original.is_some() || !files.is_empty() {
                    let original = original.as_deref().map(parse).transpose()?;
                    let source = tx
                        .query_row(
                            "SELECT account, remote FROM draft_imports WHERE key=?",
                            [&key],
                            |r| Ok((AccountId(r.get(0)?), r.get(1)?)),
                        )
                        .optional()
                        .db()?;
                    let mirrored = tx.query_row(
                        "SELECT deleted=0 FROM draft_mirrors WHERE key=? AND account=?",
                        params![key, account], |r| r.get::<_, bool>(0),
                    ).optional().db()?.unwrap_or(false);
                    Some(DiscardedEditor {
                        original,
                        files,
                        source,
                        mirrored,
                    })
                } else {
                    None
                };
                if original.as_ref().is_some_and(|undo| !undo.mirrored) {
                    // An untouched import has no remote mirror to delete. Keep a local revision
                    // fence so a delayed save cannot resurrect it after discard.
                    tx.execute(
                        "INSERT INTO draft_mirrors(account,key,revision,deleted,pending,first_pending,due)
                         VALUES (?1,?2,?3,1,0,0,0) ON CONFLICT(account,key) DO UPDATE SET revision=excluded.revision",
                        params![account, key, revision],
                    ).db()?;
                } else {
                    stop_mirror(&tx, account, &key, revision)?;
                }
                retire_import(&tx, &key)?;
                tx.execute("DELETE FROM local_drafts WHERE key=?", [key])
                    .db()?;
                tx.commit().db()?;
                // The discard is saved; the account's loop trashes what is left here.
                let trashed = trash_retired(s).unwrap_or_else(|e| {
                    log::warn!("the discarded draft's server copy: {e}");
                    Vec::new()
                });
                Ok(Some((AccountId(account), original, trashed)))
            })
            .await?;
        if let Some((account, original, trashed)) = result {
            self.emit(Event::DraftsChanged { account });
            for changed in trashed {
                self.emit(Event::ThreadsChanged { account: changed });
            }
            self.kick(account);
            Ok(original)
        } else {
            Ok(None)
        }
    }

    pub async fn editor_counts(&self) -> Result<Vec<(AccountId, u32)>> {
        self.inner
            .db
            .call(|s| {
                let mut stmt=s.queue.conn.prepare_cached(
                "SELECT account, count(*) FROM local_drafts WHERE outbox IS NULL GROUP BY account"
            ).db()?;
                stmt.query_map([], |r| Ok((AccountId(r.get(0)?), r.get(1)?)))
                    .db()?
                    .collect::<rusqlite::Result<_>>()
                    .db()
            })
            .await
    }

    /// How many drafts removing the Account deletes for good: those with no server copy.
    pub async fn local_only_drafts(&self, account: AccountId) -> Result<u32> {
        self.inner
            .db
            .call(move |s| s.queue.local_only_drafts(account))
            .await
    }

    pub async fn editor_summaries(&self) -> Result<Vec<String>> {
        self.inner.db.call(|s| {
            let mut stmt = s.queue.conn.prepare_cached(
                "SELECT summary FROM local_drafts WHERE outbox IS NULL ORDER BY updated DESC,rowid DESC"
            ).db()?;
            stmt.query_map([], |r| r.get(0)).db()?.collect::<rusqlite::Result<_>>().db()
        }).await
    }

    pub async fn owned_draft_locations(&self) -> Result<Vec<DraftLocation>> {
        self.inner
            .db
            .call(|s| {
                let mut stmt = s
                    .queue
                    .conn
                    .prepare_cached("SELECT account,key,location FROM draft_locations UNION ALL SELECT account,'',remote FROM draft_imports")
                    .db()?;
                stmt.query_map([], |r| {
                    Ok(DraftLocation {
                        account: AccountId(r.get(0)?),
                        key: r.get(1)?,
                        location: r.get(2)?,
                    })
                })
                .db()?
                .collect::<rusqlite::Result<_>>()
                .db()
            })
            .await
    }

    /// A matching Message-ID alone also occurs on foreign copies. Check the provider's
    /// verified location before treating the clicked row as ours.
    pub async fn owned_draft(
        &self,
        account: AccountId,
        key: String,
        location: String,
    ) -> Result<bool> {
        self.inner
            .db
            .call(move |s| {
                let mut stmt = s
                    .queue
                    .conn
                    .prepare_cached(
                        "SELECT 1 FROM draft_locations WHERE account=? AND key=? AND location=?",
                    )
                    .db()?;
                stmt.exists(params![account.0, key, location]).db()
            })
            .await
    }

    pub async fn editor(&self, key: String, account: Option<AccountId>) -> Result<Option<String>> {
        self.inner.db.call(move|s|{
            s.queue.conn.query_row(
                "SELECT editor FROM local_drafts WHERE key=? AND (?2 IS NULL OR account=?2) AND outbox IS NULL",
                params![key,account.map(|a|a.0)],|r|r.get(0)
            ).optional().db()
        }).await
    }

    /// Sends the saved editor `key` as [`Engine::send_watched`] does; the editor stays with the
    /// Outbox Message until it leaves or is taken back ([`Engine::undo_editor`]).
    #[allow(clippy::too_many_arguments)]
    pub async fn send_editor(
        &self,
        key: String,
        account: AccountId,
        mut draft: Draft,
        reply: Option<MessageId>,
        at: Option<i64>,
        watch: crate::Watch,
        undo: Option<std::time::Duration>,
    ) -> Result<OutboxId> {
        let lookup = key.clone();
        let (draft, revision) = self
            .inner
            .db
            .call(move |s| {
                let (original, revision): (Option<String>, i64) = s
                    .queue
                    .conn
                    .query_row(
                        "SELECT original, revision FROM local_drafts
                 WHERE key=? AND account=? AND outbox IS NULL",
                        params![lookup, account.0],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()
                    .db()?
                    .ok_or_else(|| Error::Invalid("Save the draft before sending.".into()))?;
                if let Some(original) = original {
                    apply_original(&mut draft, &parse(&original)?);
                }
                draft.attachments = load_files(&s.queue.conn, &lookup)?;
                Ok((draft, revision))
            })
            .await?;
        self.queue_send(
            account,
            draft,
            reply,
            at,
            Some((key, revision)),
            watch,
            undo,
        )
        .await
    }

    /// Restore the editor in the same transaction that removes its Outbox row. An older row
    /// without an editor uses its full Draft as the base for subsequent edits and resends.
    pub async fn undo_editor(
        &self,
        id: OutboxId,
        fallback: impl FnOnce(AccountId, &Draft) -> Result<EditorDraft> + Send + 'static,
    ) -> Result<String> {
        let (account, editor) = self
            .inner
            .db
            .call(move |s| {
                let (account, editor) = s.queue.take_with(id, |tx, account, draft| {
                    let current: Option<String> = tx
                        .query_row(
                            "SELECT editor FROM local_drafts WHERE outbox=?",
                            [id.0],
                            |r| r.get(0),
                        )
                        .optional()
                        .db()?;
                    if let Some(editor) = current {
                        return Ok(editor);
                    }
                    let snapshot = fallback(account, &draft)?;
                    let editor = snapshot.editor.clone();
                    save(tx, snapshot, Some(draft), true)?;
                    Ok(editor)
                })?;
                Ok((account, editor))
            })
            .await?;
        self.emit(Event::Outbox {
            id,
            account,
            state: OutboxState::Undone,
        });
        self.kick(account);
        Ok(editor)
    }

    /// The full server MIME is needed to retain blind recipients and attachment bytes on import.
    pub async fn server_draft(&self, account: AccountId, remote: String) -> Result<Draft> {
        let raw = self.raw_message(account, &remote).await?;
        tokio::task::spawn_blocking(move || hyperbox_mime::parse_draft(&raw))
            .await
            .map_err(|_| Error::Storage("Could not read the draft.".into()))?
    }

    /// A Message as the server keeps it (RFC 5322 bytes), from the server: the store keeps
    /// only its parsed parts. A forward as an attachment sends these bytes.
    pub async fn raw_message(&self, account: AccountId, remote: &str) -> Result<Vec<u8>> {
        let source = self
            .loops()
            .running
            .get(&account)
            .map(|r| Arc::clone(&r.worker.source))
            .ok_or_else(|| Error::Offline("Connect this account and try again.".into()))?;
        source.body(remote).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::NewOutbox;
    use std::path::Path;
    use std::process::Command;

    fn editor(revision: i64, text: &str) -> EditorDraft {
        EditorDraft {
            key: "a".into(),
            account: AccountId(1),
            revision,
            updated: revision,
            editor: text.into(),
            summary: text.into(),
            content: Draft {
                text: text.into(),
                ..Default::default()
            },
        }
    }

    #[test]
    fn draft_mirror_deadline_coalesces_typing_with_a_maximum_wait() {
        let tmp = tempfile::tempdir().unwrap();
        let mut q = Queue::open(&tmp.path().join("queue.sqlite3")).unwrap();
        let account = AccountId(1);
        for rev in 1..=20 {
            persist(&mut q, editor(rev, "typing"), None);
            assert_eq!(
                q.next_draft_due(account).unwrap(),
                Some((rev + 3).min(21) * 1000)
            );
            assert!(q.pending_draft(account, rev).unwrap().is_none());
        }
        persist(&mut q, editor(21, "latest"), None);
        assert_eq!(q.pending_draft(account, 21).unwrap().unwrap().revision, 21);
        q.draft_mirrored(account, "a", 21).unwrap();
        persist(&mut q, editor(22, "more"), None);
        assert_eq!(q.next_draft_due(account).unwrap(), Some(25_000));
        assert_eq!(q.pending_draft(account, 25).unwrap().unwrap().revision, 22);
        mark(&q.conn, account.0, "a", 23, None).unwrap();
        assert_eq!(q.next_draft_due(account).unwrap(), Some(0));
        let tombstone = q.pending_draft(account, 22).unwrap().unwrap();
        assert!(tombstone.draft.is_none());
        assert_eq!(tombstone.revision, 23);
    }

    #[test]
    fn a_large_draft_waits_a_minute_after_its_last_server_copy() {
        // Small: three quiet seconds, at most twenty after the first unmirrored edit.
        assert_eq!(mirror_due(100, None, (0, 0)), 103);
        assert_eq!(mirror_due(130, Some(100), (LARGE_DRAFT, 95)), 120);
        // Large: a minute after the last copy, never sooner than a small one would be.
        assert_eq!(mirror_due(100, None, (LARGE_DRAFT + 1, 95)), 155);
        assert_eq!(mirror_due(130, Some(100), (5 * LARGE_DRAFT, 95)), 155);
        assert_eq!(mirror_due(300, None, (5 * LARGE_DRAFT, 95)), 303);

        let tmp = tempfile::tempdir().unwrap();
        let mut q = Queue::open(&tmp.path().join("queue.sqlite3")).unwrap();
        let account = AccountId(1);
        persist(&mut q, editor(1, "with a video"), None);
        q.draft_mirrored(account, "a", 1).unwrap();
        q.conn
            .execute(
                "UPDATE draft_mirrors SET uploaded_bytes=?, uploaded_at=4",
                [2 * LARGE_DRAFT],
            )
            .unwrap();
        persist(&mut q, editor(5, "more"), None);
        assert_eq!(q.next_draft_due(account).unwrap(), Some(64_000));
        assert!(q.pending_draft(account, 63).unwrap().is_none());
        // A delete is due at once, whatever the size.
        mark(&q.conn, account.0, "a", 6, None).unwrap();
        assert_eq!(q.next_draft_due(account).unwrap(), Some(0));
    }

    fn persist(queue: &mut Queue, d: EditorDraft, base: Option<Draft>) {
        let tx = queue.conn.transaction().unwrap();
        save(&tx, d, base, true).unwrap();
        tx.commit().unwrap();
    }

    #[test]
    fn interrupted_editor_and_outbox_recover_content_and_files() {
        const CHILD: &str = "HB062_TEST_CRASH_DRAFT";
        if let Some(file) = std::env::var_os(CHILD) {
            let mut queue = Queue::open(Path::new(&file)).unwrap();
            let tx = queue.conn.transaction().unwrap();
            save(&tx, editor(2, "partial"), None, true).unwrap();
            // Exit between SQLite writes and COMMIT, without running Rust destructors.
            std::process::exit(19);
        }
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("queue.sqlite");
        let base = Draft {
            text: "complete".into(),
            html: Some("<p>complete</p>".into()),
            attachments: vec![DraftAttachment {
                name: "a.pdf".into(),
                mime_type: "application/pdf".into(),
                data: vec![1, 25, 0],
                content_id: None,
            }],
            ..Default::default()
        };
        {
            let mut q = Queue::open(&file).unwrap();
            persist(&mut q, editor(1, "complete"), Some(base.clone()));
        }
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "drafts::tests::interrupted_editor_and_outbox_recover_content_and_files",
            ])
            .env(CHILD, &file)
            .output()
            .unwrap();
        assert_eq!(child.status.code(), Some(19));
        let mut q = Queue::open(&file).unwrap();
        let snapshot = q.pending_draft(AccountId(1), i64::MAX).unwrap().unwrap();
        assert_eq!(snapshot.revision, 1);
        assert_eq!(snapshot.draft.unwrap(), base);
        let enter = || NewOutbox {
            account: AccountId(1),
            draft: base.clone(),
            message_id: "mail@example.com".into(),
            provider_thread: None,
            reply: None,
            send_at: 1000,
            undo_window: true,
        };
        assert!(q.add_from_editor(enter(), Some(("a", 0)), None).is_err());
        let id = q.add_from_editor(enter(), Some(("a", 1)), None).unwrap();
        assert!(q.add_from_editor(enter(), Some(("a", 1)), None).is_err());
        drop(q);
        let mut q = Queue::open(&file).unwrap();
        assert_eq!(q.outbox(0).unwrap().len(), 1);
        assert_eq!(q.take_outbox(id).unwrap().1, base);
        assert!(
            q.conn
                .query_row(
                    "SELECT outbox IS NULL FROM local_drafts WHERE key='a'",
                    [],
                    |r| r.get::<_, bool>(0)
                )
                .unwrap()
        );
        // SMTP success and the remote deletion tombstone survive as one commit.
        let id = q.add_from_editor(enter(), Some(("a", 1)), None).unwrap();
        q.complete_send(id, AccountId(1), None, vec![], None, 0, &[])
            .unwrap();
        drop(q);
        let q = Queue::open(&file).unwrap();
        assert!(q.outbox(0).unwrap().is_empty());
        assert!(
            q.pending_draft(AccountId(1), i64::MAX)
                .unwrap()
                .unwrap()
                .draft
                .is_none()
        );
        assert!(
            !q.conn
                .prepare("SELECT 1 FROM draft_files")
                .unwrap()
                .exists([])
                .unwrap()
        );
    }

    #[test]
    fn opening_a_foreign_copy_is_read_only_and_reuses_its_offline_editor() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("queue.sqlite");
        let source = "Drafts/7:51";
        let mut q = Queue::open(&file).unwrap();
        let tx = q.conn.transaction().unwrap();
        assert_eq!(
            import(&tx, editor(1, "one"), Draft::default(), source).unwrap(),
            "one"
        );
        tx.commit().unwrap();
        drop(q);

        let mut q = Queue::open(&file).unwrap();
        let tx = q.conn.transaction().unwrap();
        assert_eq!(
            import(&tx, editor(1, "other"), Draft::default(), source).unwrap(),
            "one"
        );
        assert_eq!(imported(&tx, AccountId(2), source).unwrap(), None);
        tx.commit().unwrap();
        assert!(q.pending_draft(AccountId(1), i64::MAX).unwrap().is_none());
        persist(&mut q, editor(2, "edited"), None);
        assert_eq!(
            imported(&q.conn, AccountId(1), source).unwrap().as_deref(),
            Some("edited")
        );
        assert_eq!(
            q.pending_draft(AccountId(1), i64::MAX)
                .unwrap()
                .unwrap()
                .revision,
            2
        );
        let tx = q.conn.transaction().unwrap();
        stop_mirror(&tx, 1, "a", 3).unwrap();
        tx.execute("DELETE FROM local_drafts WHERE key='a'", [])
            .unwrap();
        tx.commit().unwrap();
        drop(q);
        let q = Queue::open(&file).unwrap();
        assert!(imported(&q.conn, AccountId(1), source).unwrap().is_none());
        assert!(
            q.pending_draft(AccountId(1), i64::MAX)
                .unwrap()
                .unwrap()
                .draft
                .is_none()
        );
    }

    /// The remove dialog says how many drafts go for good: those the server has no copy of.
    #[test]
    fn drafts_with_a_server_copy_are_not_local_only() {
        let mut q = Queue::open(Path::new(":memory:")).unwrap();
        let draft = |key: &str, revision| EditorDraft {
            key: key.into(),
            ..editor(revision, key)
        };
        let copied = |q: &Queue, key: &str| {
            q.conn
                .execute(
                    "UPDATE draft_mirrors SET location='Drafts/7:1', location_revision=revision
                     WHERE key=?",
                    [key],
                )
                .unwrap();
            q.draft_mirrored(AccountId(1), key, 1).unwrap();
        };
        let count = |q: &Queue| q.local_only_drafts(AccountId(1)).unwrap();

        persist(&mut q, draft("copied", 1), None);
        assert_eq!(count(&q), 1, "the upload waits");
        copied(&q, "copied");
        assert_eq!(count(&q), 0, "the server has it");
        persist(&mut q, draft("copied", 2), None);
        assert_eq!(count(&q), 1, "the last edit is only here");

        // The server refused the upload, or keeps no drafts: nothing waits, no copy exists.
        persist(&mut q, draft("refused", 1), None);
        q.draft_mirrored(AccountId(1), "refused", 1).unwrap();
        assert_eq!(count(&q), 2);

        // Opened from the server's Drafts and not changed.
        let tx = q.conn.transaction().unwrap();
        import(&tx, draft("opened", 1), Draft::default(), "Drafts/7:51").unwrap();
        tx.commit().unwrap();
        assert_eq!(count(&q), 2);
        persist(&mut q, draft("opened", 2), None);
        assert_eq!(count(&q), 3, "changed since");

        assert_eq!(q.local_only_drafts(AccountId(2)).unwrap(), 0);
    }

    #[test]
    fn mirror_ack_of_old_revision_cannot_hide_an_edit_or_account_move() {
        let mut q = Queue::open(Path::new(":memory:")).unwrap();
        persist(&mut q, editor(1, "one"), None);
        persist(&mut q, editor(2, "two"), None);
        q.draft_mirrored(AccountId(1), "a", 1).unwrap();
        assert_eq!(
            q.pending_draft(AccountId(1), i64::MAX)
                .unwrap()
                .unwrap()
                .draft
                .unwrap()
                .text,
            "two"
        );
        let mut next = editor(3, "another account");
        next.account = AccountId(2);
        persist(&mut q, next, None);
        q.draft_mirrored(AccountId(1), "a", 2).unwrap();
        assert!(
            q.pending_draft(AccountId(1), i64::MAX)
                .unwrap()
                .unwrap()
                .draft
                .is_none()
        );
        assert_eq!(
            q.pending_draft(AccountId(2), i64::MAX)
                .unwrap()
                .unwrap()
                .draft
                .unwrap()
                .text,
            "another account"
        );
        q.draft_mirrored(AccountId(1), "a", 3).unwrap();
        assert!(q.pending_draft(AccountId(1), i64::MAX).unwrap().is_none());
    }
}
