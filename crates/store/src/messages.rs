//! Messages: their rows, Folders, references, bodies and search index entries.

use std::sync::LazyLock;

use hyperbox_core::contract::model::{
    AccountId, AttachmentInfo, Flags, FolderId, MessageBody, MessageId, MessageMeta, ThreadId,
};
use hyperbox_core::contract::{Error, Result};
use rusqlite::{Connection, OptionalExtension, Row, ToSql, params};

use crate::codec::{Json, json};
use crate::{Db, text, threading};

/// The columns `upsert` writes, in parameter order.
const COLUMNS: &str = "account, thread, remote_id, message_id, in_reply_to, refs, \
    provider_thread, subject, sender, reply_to, to_list, cc_list, date, snippet, seen, starred, \
    answered, draft, attachments, has_attachments, automated, size, body_missing, bcc_list, \
    list_post";
const COLUMN_COUNT: usize = 25;

fn placeholders() -> String {
    (1..=COLUMN_COUNT)
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ")
}

static INSERT: LazyLock<String> = LazyLock::new(|| {
    format!(
        "INSERT INTO messages ({COLUMNS}) VALUES ({}) RETURNING id",
        placeholders()
    )
});

static UPDATE: LazyLock<String> = LazyLock::new(|| {
    format!(
        "UPDATE messages SET ({COLUMNS}) = ({}) WHERE id = ?{}",
        placeholders(),
        COLUMN_COUNT + 1
    )
});

/// The Message's id and Thread, by its `remote_id`.
pub fn find(
    conn: &Connection,
    account: AccountId,
    remote_id: &str,
) -> Result<Option<(MessageId, ThreadId)>> {
    conn.prepare_cached("SELECT id, thread FROM messages WHERE account = ? AND remote_id = ?")
        .db()?
        .query_row(params![account.0, remote_id], |r| {
            Ok((MessageId(r.get(0)?), ThreadId(r.get(1)?)))
        })
        .optional()
        .db()
}

/// The stored state of a Message that `upsert` replaces.
struct Own {
    id: MessageId,
    thread: ThreadId,
    answered: bool,
    body_missing: bool,
}

/// Saves the Message, threads it and indexes it. Call in a transaction. `keep_answered`: the
/// Account's source reports no answered state (the Gmail API, Graph), so a saved `answered`
/// flag stays set (see [`Flags::answered`]). A
/// `missing` body never replaces a stored body: that body and its attachments stay.
pub fn upsert(
    conn: &Connection,
    meta: &MessageMeta,
    body: &MessageBody,
    keep_answered: bool,
) -> Result<MessageId> {
    let own: Option<Own> = conn
        .prepare_cached(
            "SELECT id, thread, answered, body_missing FROM messages
             WHERE account = ? AND remote_id = ?",
        )
        .db()?
        .query_row(params![meta.account.0, meta.remote_id], |r| {
            Ok(Own {
                id: MessageId(r.get(0)?),
                thread: ThreadId(r.get(1)?),
                answered: r.get(2)?,
                body_missing: r.get(3)?,
            })
        })
        .optional()
        .db()?;
    let thread = threading::place(conn, meta, own.as_ref().map(|o| (o.id.0, o.thread)))?;

    let kept = match &own {
        Some(o) if body.missing && !o.body_missing => Some(stored_body(conn, o.id)?),
        _ => None,
    };
    let (attachments, body) = match &kept {
        Some((attachments, body)) => (attachments.as_slice(), body),
        None => (meta.attachments.as_slice(), body),
    };
    let answered =
        meta.flags.answered || (keep_answered && own.as_ref().is_some_and(|o| o.answered));
    let refs = json(&meta.references)?;
    let sender = json(&meta.from)?;
    let reply_to = json(&meta.reply_to)?;
    let to = json(&meta.to)?;
    let cc = json(&meta.cc)?;
    let bcc = json(&meta.bcc)?;
    let has_attachments = attachments.iter().any(|a| !a.inline);
    let attachments = json(&attachments)?;
    let size = i64::try_from(meta.size).unwrap_or(i64::MAX);
    let values: [&dyn ToSql; COLUMN_COUNT] = [
        &meta.account.0,
        &thread.0,
        &meta.remote_id,
        &meta.message_id,
        &meta.in_reply_to,
        &refs,
        &meta.provider_thread,
        &meta.subject,
        &sender,
        &reply_to,
        &to,
        &cc,
        &meta.date,
        &meta.snippet,
        &meta.flags.seen,
        &meta.flags.starred,
        &answered,
        &meta.flags.draft,
        &attachments,
        &has_attachments,
        &meta.automated,
        &size,
        &body.missing,
        &bcc,
        &meta.list_post,
    ];
    let id = match own.map(|o| o.id) {
        Some(id) => {
            let mut all = values.to_vec();
            all.push(&id.0);
            conn.prepare_cached(&UPDATE).db()?.execute(&*all).db()?;
            conn.execute("DELETE FROM message_refs WHERE message = ?", [id.0])
                .db()?;
            conn.execute("DELETE FROM message_fts WHERE rowid = ?", [id.0])
                .db()?;
            id
        }
        None => conn
            .prepare_cached(&INSERT)
            .db()?
            .query_row(values, |r| r.get(0).map(MessageId))
            .db()?,
    };

    let mut add_ref = conn
        .prepare_cached("INSERT OR IGNORE INTO message_refs (message, ref) VALUES (?, ?)")
        .db()?;
    for r in threading::references(meta) {
        add_ref.execute(params![id.0, r]).db()?;
    }
    set_folders(conn, meta.account, id, &meta.folders)?;
    save_body(conn, id, meta, body)?;
    threading::refresh(conn, thread)?;
    Ok(id)
}

/// Saves the body of a stored Message (contract v8) and indexes it. Call in a transaction.
/// Returns `false` when there is no such Message.
pub fn set_body(
    conn: &Connection,
    account: AccountId,
    remote_id: &str,
    attachments: &[AttachmentInfo],
    body: &MessageBody,
) -> Result<bool> {
    if body.missing {
        return Err(Error::Invalid(format!(
            "the body of {remote_id} to save is missing"
        )));
    }
    let Some((id, _)) = find(conn, account, remote_id)? else {
        return Ok(false);
    };
    conn.prepare_cached(
        "UPDATE messages SET attachments = ?, has_attachments = ?, body_missing = 0 WHERE id = ?",
    )
    .db()?
    .execute(params![
        json(&attachments)?,
        attachments.iter().any(|a| !a.inline),
        id.0
    ])
    .db()?;
    conn.execute("DELETE FROM message_fts WHERE rowid = ?", [id.0])
        .db()?;
    let (thread, meta, _) = by_id(conn, id)?.ok_or_else(|| Error::NotFound(remote_id.into()))?;
    save_body(conn, id, &meta, body)?;
    threading::refresh(conn, thread)?;
    Ok(true)
}

/// Writes the body row and the search index entry. The index entry must not exist.
fn save_body(
    conn: &Connection,
    id: MessageId,
    meta: &MessageMeta,
    body: &MessageBody,
) -> Result<()> {
    conn.prepare_cached(
        "INSERT INTO bodies (message, text, html) VALUES (?, ?, ?)
         ON CONFLICT (message) DO UPDATE SET text = excluded.text, html = excluded.html",
    )
    .db()?
    .execute(params![id.0, body.text, body.html])
    .db()?;
    conn.prepare_cached(
        "INSERT INTO message_fts (rowid, subject, sender, recipients, body)
         VALUES (?, ?, ?, ?, ?)",
    )
    .db()?
    .execute(params![
        id.0,
        text::fold(&meta.subject),
        text::fold(&text::people([&meta.from])),
        text::fold(&text::people(meta.to.iter().chain(&meta.cc))),
        text::fold(&text::body(body)),
    ])
    .db()?;
    Ok(())
}

/// The stored attachments and body of a Message.
fn stored_body(conn: &Connection, id: MessageId) -> Result<(Vec<AttachmentInfo>, MessageBody)> {
    conn.prepare_cached(
        "SELECT m.attachments, b.text, b.html FROM messages m
         LEFT JOIN bodies b ON b.message = m.id WHERE m.id = ?",
    )
    .db()?
    .query_row([id.0], |r| {
        Ok((
            r.get::<_, Json<_>>(0)?.0,
            MessageBody {
                text: r.get(1)?,
                html: r.get(2)?,
                missing: false,
            },
        ))
    })
    .db()
}

/// The newest messages in the account or folder, optionally limited to missing bodies.
pub fn recent_messages(
    conn: &Connection,
    account: AccountId,
    folder: Option<&str>,
    limit: u32,
    missing_only: bool,
) -> Result<Vec<(String, u64)>> {
    let scope = match folder {
        Some(hyperbox_core::contract::source::GMAIL_ARCHIVE_VIEW) => {
            "AND NOT EXISTS (
               SELECT 1 FROM message_folders mf JOIN folders f ON f.id = mf.folder
               WHERE mf.message = m.id AND f.role IN ('inbox','sent','drafts','trash','spam'))"
        }
        Some(_) => {
            "AND m.id IN (SELECT mf.message FROM message_folders mf JOIN folders f
                     ON f.id = mf.folder WHERE f.account = ?1 AND f.remote_id = ?3)"
        }
        None => "",
    };
    let body = if missing_only {
        "AND m.body_missing"
    } else {
        ""
    };
    let sql = format!(
        "SELECT m.remote_id, m.size FROM messages m WHERE m.account = ?1
                       {body} {scope} ORDER BY m.date DESC, m.id DESC LIMIT ?2"
    );
    let mut stmt = conn.prepare_cached(&sql).db()?;
    let mut rows = match folder {
        Some(folder) if folder != hyperbox_core::contract::source::GMAIL_ARCHIVE_VIEW => {
            stmt.query(params![account.0, limit, folder])
        }
        _ => stmt.query(params![account.0, limit]),
    }
    .db()?;
    let mut missing = Vec::new();
    while let Some(r) = rows.next().db()? {
        missing.push((
            r.get(0).db()?,
            r.get::<_, i64>(1).db()?.try_into().unwrap_or(0),
        ));
    }
    Ok(missing)
}

/// Puts the Message in exactly these Folders. Each must be a Folder of `account`, else
/// [`Error::NotFound`]. Call in a transaction.
pub fn set_folders(
    conn: &Connection,
    account: AccountId,
    id: MessageId,
    folders: &[FolderId],
) -> Result<()> {
    let mut known = conn
        .prepare_cached("SELECT 1 FROM folders WHERE id = ? AND account = ?")
        .db()?;
    for f in folders {
        if !known.exists([f.0, account.0]).db()? {
            return Err(Error::NotFound(format!(
                "folder {} in account {}",
                f.0, account.0
            )));
        }
    }
    conn.execute("DELETE FROM message_folders WHERE message = ?", [id.0])
        .db()?;
    let mut add = conn
        .prepare_cached("INSERT OR IGNORE INTO message_folders (message, folder) VALUES (?, ?)")
        .db()?;
    for f in folders {
        add.execute([id.0, f.0]).db()?;
    }
    Ok(())
}

/// Removes the Message and its index entry. The caller refreshes its Thread.
pub fn delete(conn: &Connection, id: MessageId) -> Result<()> {
    conn.execute("DELETE FROM message_fts WHERE rowid = ?", [id.0])
        .db()?;
    conn.execute("DELETE FROM messages WHERE id = ?", [id.0])
        .db()?;
    Ok(())
}

/// The Thread's Messages with their bodies, oldest first.
/// The columns [`read`] reads, in order, from `messages m LEFT JOIN bodies b`.
macro_rules! message_columns {
    () => {
        "m.id, m.account, m.remote_id, m.message_id, m.in_reply_to, m.refs,
         m.provider_thread, m.subject, m.sender, m.to_list, m.cc_list, m.date,
         m.snippet, m.seen, m.starred, m.answered, m.draft, m.attachments,
         m.automated, m.size, b.text, b.html, m.reply_to,
         (SELECT json_group_array(folder) FROM (
             SELECT folder FROM message_folders WHERE message = m.id ORDER BY folder)),
         m.body_missing, m.bcc_list, m.list_post"
    };
}

pub fn in_thread(conn: &Connection, thread: ThreadId) -> Result<Vec<(MessageMeta, MessageBody)>> {
    let mut stmt = conn
        .prepare_cached(concat!(
            "SELECT ",
            message_columns!(),
            " FROM messages m LEFT JOIN bodies b ON b.message = m.id
             WHERE m.thread = ? ORDER BY m.date, m.id"
        ))
        .db()?;
    stmt.query_map([thread.0], read)
        .db()?
        .collect::<rusqlite::Result<_>>()
        .db()
}

/// One Message and its Thread; `None` when there is no such Message.
pub fn by_id(
    conn: &Connection,
    id: MessageId,
) -> Result<Option<(ThreadId, MessageMeta, MessageBody)>> {
    let mut stmt = conn
        .prepare_cached(concat!(
            "SELECT ",
            message_columns!(),
            ", m.thread FROM messages m LEFT JOIN bodies b ON b.message = m.id WHERE m.id = ?"
        ))
        .db()?;
    stmt.query_row([id.0], |r| {
        let (meta, body) = read(r)?;
        Ok((ThreadId(r.get(27)?), meta, body))
    })
    .optional()
    .db()
}

fn read(r: &Row<'_>) -> rusqlite::Result<(MessageMeta, MessageBody)> {
    let meta = MessageMeta {
        id: MessageId(r.get(0)?),
        account: AccountId(r.get(1)?),
        remote_id: r.get(2)?,
        message_id: r.get(3)?,
        in_reply_to: r.get(4)?,
        references: r.get::<_, Json<_>>(5)?.0,
        provider_thread: r.get(6)?,
        subject: r.get(7)?,
        from: r.get::<_, Json<_>>(8)?.0,
        reply_to: r.get::<_, Json<_>>(22)?.0,
        to: r.get::<_, Json<_>>(9)?.0,
        cc: r.get::<_, Json<_>>(10)?.0,
        bcc: r.get::<_, Json<_>>(25)?.0,
        date: r.get(11)?,
        snippet: r.get(12)?,
        flags: Flags {
            seen: r.get(13)?,
            starred: r.get(14)?,
            answered: r.get(15)?,
            draft: r.get(16)?,
        },
        folders: r.get::<_, Json<_>>(23)?.0,
        attachments: r.get::<_, Json<_>>(17)?.0,
        automated: r.get(18)?,
        list_post: r.get(26)?,
        size: r.get::<_, i64>(19)?.try_into().unwrap_or(0),
    };
    let body = MessageBody {
        text: r.get(20)?,
        html: r.get(21)?,
        missing: r.get(24)?,
    };
    Ok((meta, body))
}
