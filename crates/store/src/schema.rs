//! The database schema as numbered migrations. `PRAGMA user_version` holds the number of
//! migrations applied. Never edit a migration that shipped: add a new one.

use hyperbox_core::contract::Result;
use rusqlite::{Connection, TransactionBehavior};

use crate::Db;
use Migration::{Code, Sql};

mod m14;
mod m16;
mod m18;
mod m19;
mod m20;
mod m21;
mod m22;
mod m27;
mod m28;

/// One schema step: SQL, or code where the copy needs the store's own functions.
enum Migration {
    Sql(&'static str),
    Code(fn(&Connection) -> Result<()>),
}

/// Migration `n` takes the schema from version `n` to `n + 1`.
const MIGRATIONS: &[Migration] = &[
    // 1: Accounts, Folders, Threads, Messages, and the search index.
    Sql(r#"
    CREATE TABLE accounts (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        provider TEXT NOT NULL,
        address TEXT NOT NULL,
        name TEXT NOT NULL,
        tone INTEGER NOT NULL,
        settings TEXT NOT NULL,
        cursor TEXT
    );

    CREATE TABLE folders (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        account INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        remote_id TEXT NOT NULL,
        name TEXT NOT NULL,
        role TEXT,
        UNIQUE (account, remote_id)
    );
    CREATE INDEX folders_role ON folders(role);

    -- One row per Thread with the values a mail list shows, kept current by every write.
    CREATE TABLE threads (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        account INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        date INTEGER NOT NULL DEFAULT 0,
        subject TEXT NOT NULL DEFAULT '',
        senders TEXT NOT NULL DEFAULT '[]',
        snippet TEXT NOT NULL DEFAULT '',
        count INTEGER NOT NULL DEFAULT 0,
        unread INTEGER NOT NULL DEFAULT 0,
        starred INTEGER NOT NULL DEFAULT 0,
        automated INTEGER NOT NULL DEFAULT 0,
        has_attachments INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX threads_date ON threads(date, id);
    CREATE INDEX threads_account ON threads(account);

    CREATE TABLE messages (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        account INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        thread INTEGER NOT NULL REFERENCES threads(id),
        remote_id TEXT NOT NULL,
        message_id TEXT,
        in_reply_to TEXT,
        refs TEXT NOT NULL,
        provider_thread TEXT,
        subject TEXT NOT NULL,
        sender TEXT NOT NULL,
        reply_to TEXT NOT NULL,
        to_list TEXT NOT NULL,
        cc_list TEXT NOT NULL,
        date INTEGER NOT NULL,
        snippet TEXT NOT NULL,
        seen INTEGER NOT NULL,
        starred INTEGER NOT NULL,
        answered INTEGER NOT NULL,
        draft INTEGER NOT NULL,
        attachments TEXT NOT NULL,
        has_attachments INTEGER NOT NULL,
        automated INTEGER NOT NULL,
        size INTEGER NOT NULL,
        UNIQUE (account, remote_id)
    );
    CREATE INDEX messages_thread ON messages(thread, date);
    CREATE INDEX messages_message_id ON messages(account, message_id);
    CREATE INDEX messages_provider_thread ON messages(account, provider_thread);

    CREATE TABLE bodies (
        message INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
        text TEXT,
        html TEXT
    );

    -- The Message-IDs a Message names in In-Reply-To and References.
    CREATE TABLE message_refs (
        message INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
        ref TEXT NOT NULL,
        PRIMARY KEY (message, ref)
    ) WITHOUT ROWID;
    CREATE INDEX message_refs_ref ON message_refs(ref);

    CREATE TABLE message_folders (
        message INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
        folder INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
        PRIMARY KEY (message, folder)
    ) WITHOUT ROWID;
    CREATE INDEX message_folders_folder ON message_folders(folder, message);

    -- Full-text search. The rowid is the Message id; the text itself is not kept here.
    CREATE VIRTUAL TABLE message_fts USING fts5(
        subject, sender, recipients, body,
        content = '', contentless_delete = 1,
        tokenize = 'unicode61 remove_diacritics 2'
    );
    "#),
    // 2: Messages saved without their body (contract v8), and the background download of
    // recent bodies.
    Sql(r#"
    ALTER TABLE messages ADD COLUMN body_missing INTEGER NOT NULL DEFAULT 0;
    CREATE INDEX messages_body_missing ON messages(account, date) WHERE body_missing;
    "#),
    // 3: Bounded server search results. The cached page contains provider message IDs only.
    Sql(r#"
    CREATE TABLE server_searches (
        account INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        query TEXT NOT NULL,
        remote_ids TEXT NOT NULL,
        result_limit INTEGER NOT NULL,
        more INTEGER NOT NULL,
        fetched_at INTEGER NOT NULL,
        UNIQUE (account, query)
    );
    "#),
    // 4: The attachment cache (contract v11): files and thumbnails on disk, by Message and
    // part. `used` orders the eviction; a record goes with its Message.
    Sql(r#"
    CREATE TABLE cached_files (
        message INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
        part TEXT NOT NULL,
        kind INTEGER NOT NULL,
        path TEXT NOT NULL UNIQUE,
        size INTEGER NOT NULL,
        used INTEGER NOT NULL,
        PRIMARY KEY (message, part, kind)
    ) WITHOUT ROWID;
    CREATE INDEX cached_files_used ON cached_files(used);
    "#),
    // 5: Calendars and single events. All-day ranges are local dates with exclusive ends.
    Sql(r#"
    CREATE TABLE calendars (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        account INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        remote_id TEXT NOT NULL,
        name TEXT NOT NULL,
        shade INTEGER NOT NULL DEFAULT 1,
        UNIQUE(account, remote_id)
    );
    CREATE TABLE calendar_events (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        calendar INTEGER NOT NULL REFERENCES calendars(id) ON DELETE CASCADE,
        uid TEXT NOT NULL,
        title TEXT NOT NULL,
        starts_ms INTEGER,
        ends_ms INTEGER,
        starts_date TEXT,
        ends_date TEXT,
        timezone TEXT,
        details TEXT NOT NULL DEFAULT '{}',
        UNIQUE(calendar, uid),
        CHECK ((starts_ms IS NOT NULL AND ends_ms IS NOT NULL AND starts_ms < ends_ms
                 AND starts_date IS NULL AND ends_date IS NULL)
            OR (starts_date IS NOT NULL AND ends_date IS NOT NULL AND starts_date < ends_date
                 AND starts_ms IS NULL AND ends_ms IS NULL))
    );
    CREATE INDEX calendar_event_end ON calendar_events(ends_ms, starts_ms)
        WHERE ends_ms IS NOT NULL;
    CREATE INDEX calendar_day_end ON calendar_events(ends_date, starts_date)
        WHERE ends_date IS NOT NULL;
    "#),
    // 6: Reserve a sequence before a calendar fetch. A late response cannot revive stale rows.
    Sql(r#"
    ALTER TABLE accounts ADD COLUMN calendar_requested INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE accounts ADD COLUMN calendar_applied INTEGER NOT NULL DEFAULT 0;
    "#),
    // 7: A token belongs to the exact query bounds (including local time-zone offsets).
    Sql(r#"
    CREATE TABLE calendar_sync_tokens (
        calendar INTEGER NOT NULL REFERENCES calendars(id) ON DELETE CASCADE,
        start_ms INTEGER NOT NULL,
        end_ms INTEGER NOT NULL,
        start_date TEXT NOT NULL,
        end_date TEXT NOT NULL,
        token TEXT NOT NULL,
        PRIMARY KEY(calendar, start_ms, end_ms, start_date, end_date)
    ) WITHOUT ROWID;
    "#),
    // 8: Provider capabilities. Reload each visited range once to hydrate guest
    // addresses and revisions absent from older cached events.
    Sql(r#"
    ALTER TABLE calendars ADD COLUMN writable INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE calendars ADD COLUMN is_primary INTEGER NOT NULL DEFAULT 0;
    DELETE FROM calendar_sync_tokens;
    "#),
    // Older expanded occurrences lack the master and original start for scoped writes.
    // Keep their cached event data and hydrate it on the next visit to the range.
    Sql(r#"
    DELETE FROM calendar_sync_tokens WHERE calendar IN (
        SELECT calendar FROM calendar_events
        WHERE json_extract(details, '$.recurringInstance') IS NOT 0
          AND json_extract(details, '$.seriesId') IS NULL
           OR (json_extract(details, '$.role') = 'guest' AND json_extract(details, '$.ownGuestCopy') IS NULL)
    );
    "#),
    // The local event editor has one suspended draft. Removing its calendar removes its contents.
    Sql(r#"
    CREATE TABLE calendar_workspace_draft (
        slot INTEGER PRIMARY KEY CHECK (slot = 1),
        calendar INTEGER NOT NULL REFERENCES calendars(id) ON DELETE CASCADE,
        draft TEXT NOT NULL
    );
    "#),
    // The event action queue (docs/adr/0011). An action keeps the rows it changed as they were
    // before it, to roll back; a sync leaves those rows alone until the action is done.
    Sql(r#"
    CREATE TABLE calendar_actions (
        id INTEGER PRIMARY KEY,
        request TEXT NOT NULL UNIQUE,
        calendar INTEGER NOT NULL REFERENCES calendars(id) ON DELETE CASCADE,
        uid TEXT NOT NULL,
        etag TEXT NOT NULL,
        action TEXT NOT NULL,
        attempts INTEGER NOT NULL DEFAULT 0,
        not_before_ms INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX calendar_action_event ON calendar_actions(calendar, uid, id);
    CREATE TABLE calendar_action_rows (
        action INTEGER NOT NULL REFERENCES calendar_actions(id) ON DELETE CASCADE,
        calendar INTEGER NOT NULL,
        uid TEXT NOT NULL,
        before TEXT,
        PRIMARY KEY(action, calendar, uid)
    );
    CREATE INDEX calendar_action_row_event ON calendar_action_rows(calendar, uid);
    "#),
    Sql(
        "CREATE TABLE calendar_checkpoints(account INTEGER PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE, generation INTEGER NOT NULL, revision INTEGER NOT NULL, state TEXT NOT NULL);",
    ),
    // 13: The calendar read model (docs/adr/0016 D5, D10). An object is one iCalendar resource
    // with its revision; an item is one uid and recurrence id ('' for a single event or a
    // master). A sync writes these next to `calendar_events` until the readers move.
    // `calendar_sync_tokens` stays: Google keeps one token per range until schema 15.
    Sql(r#"
    -- The color the server gives the calendar, as its provider string; a sync may overwrite it.
    -- A color the person picks gets its own column in the slice that adds the picker.
    ALTER TABLE calendars ADD COLUMN color TEXT;
    CREATE TABLE calendar_objects (
        calendar INTEGER NOT NULL REFERENCES calendars(id) ON DELETE CASCADE,
        uid TEXT NOT NULL,
        revision TEXT,
        handle TEXT NOT NULL,
        raw TEXT,
        PRIMARY KEY (calendar, uid)
    ) WITHOUT ROWID;
    CREATE TABLE calendar_items (
        calendar INTEGER NOT NULL,
        uid TEXT NOT NULL,
        recurrence_id TEXT NOT NULL DEFAULT '',
        kind TEXT NOT NULL CHECK (kind IN ('single', 'master', 'exception', 'server_instance')),
        instance TEXT,
        event TEXT NOT NULL,
        starts_ms INTEGER,
        ends_ms INTEGER,
        starts_date TEXT,
        ends_date TEXT,
        seen_generation INTEGER NOT NULL DEFAULT 0,
        state TEXT NOT NULL DEFAULT 'synced'
            CHECK (state IN ('synced', 'created', 'modified', 'deleted', 'conflict')),
        PRIMARY KEY (calendar, uid, recurrence_id),
        FOREIGN KEY (calendar, uid) REFERENCES calendar_objects(calendar, uid) ON DELETE CASCADE,
        CHECK ((starts_ms IS NOT NULL AND ends_ms IS NOT NULL AND starts_ms < ends_ms
                 AND starts_date IS NULL AND ends_date IS NULL)
            OR (starts_date IS NOT NULL AND ends_date IS NOT NULL AND starts_date < ends_date
                 AND starts_ms IS NULL AND ends_ms IS NULL))
    );
    CREATE UNIQUE INDEX calendar_item_instance ON calendar_items(calendar, instance)
        WHERE instance IS NOT NULL;
    CREATE INDEX calendar_item_end ON calendar_items(ends_ms, starts_ms)
        WHERE ends_ms IS NOT NULL;
    CREATE INDEX calendar_item_day_end ON calendar_items(ends_date, starts_date)
        WHERE ends_date IS NOT NULL;
    -- The local expansion of masters for the window: a cache, made again from the objects.
    CREATE TABLE calendar_occurrences (
        calendar INTEGER NOT NULL,
        uid TEXT NOT NULL,
        recurrence_id TEXT NOT NULL,
        starts_ms INTEGER,
        ends_ms INTEGER,
        starts_date TEXT,
        ends_date TEXT,
        PRIMARY KEY (calendar, uid, recurrence_id),
        FOREIGN KEY (calendar, uid) REFERENCES calendar_objects(calendar, uid) ON DELETE CASCADE,
        CHECK ((starts_ms IS NOT NULL AND ends_ms IS NOT NULL AND starts_ms < ends_ms
                 AND starts_date IS NULL AND ends_date IS NULL)
            OR (starts_date IS NOT NULL AND ends_date IS NOT NULL AND starts_date < ends_date
                 AND starts_ms IS NULL AND ends_ms IS NULL))
    ) WITHOUT ROWID;
    CREATE INDEX calendar_occurrence_end ON calendar_occurrences(ends_ms, starts_ms)
        WHERE ends_ms IS NOT NULL;
    CREATE INDEX calendar_occurrence_day_end ON calendar_occurrences(ends_date, starts_date)
        WHERE ends_date IS NOT NULL;
    -- A NULL side is a removal on that side.
    CREATE TABLE calendar_conflicts (
        calendar INTEGER NOT NULL REFERENCES calendars(id) ON DELETE CASCADE,
        uid TEXT NOT NULL,
        local TEXT,
        remote TEXT,
        PRIMARY KEY (calendar, uid),
        CHECK (local IS NOT NULL OR remote IS NOT NULL)
    ) WITHOUT ROWID;
    "#),
    // 14: `calendar_items` becomes the only copy of the events; `calendar_events` goes
    // (docs/adr/0016 D10). Its code is frozen in `m14`.
    Code(m14::upgrade),
    // 15: Contract v15 (docs/adr/0016 D5, D10). One opaque cursor per calendar replaces
    // the per-range tokens; a windowed backend keeps its window inside the cursor. The range
    // tokens cannot be converted, so the next sync is one window snapshot, and a staged refresh
    // of the old shape is dropped with them. Items get a stable id: AUTOINCREMENT never reuses
    // one, and a re-key updates the row in place. The old rowids become the ids. A deleted top
    // rowid was free for reuse at schema 14; the editor's saved draft is the only stored name of
    // an item ("e:N"), so the counter starts above it as well.
    Sql(r#"
    CREATE TABLE calendar_cursors (
        calendar INTEGER PRIMARY KEY REFERENCES calendars(id) ON DELETE CASCADE,
        cursor TEXT NOT NULL
    );
    DROP TABLE calendar_sync_tokens;
    DELETE FROM calendar_checkpoints;
    CREATE TABLE calendar_items_v15 (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        calendar INTEGER NOT NULL,
        uid TEXT NOT NULL,
        recurrence_id TEXT NOT NULL DEFAULT '',
        kind TEXT NOT NULL CHECK (kind IN ('single', 'master', 'exception', 'server_instance')),
        instance TEXT,
        event TEXT NOT NULL,
        starts_ms INTEGER,
        ends_ms INTEGER,
        starts_date TEXT,
        ends_date TEXT,
        seen_generation INTEGER NOT NULL DEFAULT 0,
        state TEXT NOT NULL DEFAULT 'synced'
            CHECK (state IN ('synced', 'created', 'modified', 'deleted', 'conflict')),
        UNIQUE (calendar, uid, recurrence_id),
        FOREIGN KEY (calendar, uid) REFERENCES calendar_objects(calendar, uid) ON DELETE CASCADE,
        CHECK ((starts_ms IS NOT NULL AND ends_ms IS NOT NULL AND starts_ms < ends_ms
                 AND starts_date IS NULL AND ends_date IS NULL)
            OR (starts_date IS NOT NULL AND ends_date IS NOT NULL AND starts_date < ends_date
                 AND starts_ms IS NULL AND ends_ms IS NULL))
    );
    INSERT INTO calendar_items_v15(id, calendar, uid, recurrence_id, kind, instance, event,
        starts_ms, ends_ms, starts_date, ends_date, seen_generation, state)
    SELECT rowid, calendar, uid, recurrence_id, kind, instance, event, starts_ms, ends_ms,
        starts_date, ends_date, seen_generation, state FROM calendar_items ORDER BY rowid;
    DROP TABLE calendar_items;
    ALTER TABLE calendar_items_v15 RENAME TO calendar_items;
    DELETE FROM sqlite_sequence WHERE name = 'calendar_items';
    INSERT INTO sqlite_sequence(name, seq) SELECT 'calendar_items', max(
        (SELECT coalesce(max(id), 0) FROM calendar_items),
        (SELECT coalesce(max(CAST(substr(json_extract(draft, '$.fields.occurrence.key'), 3)
            AS INTEGER)), 0) FROM calendar_workspace_draft
         WHERE json_valid(draft)
           AND json_extract(draft, '$.fields.occurrence.key') GLOB 'e:[0-9]*'));
    CREATE UNIQUE INDEX calendar_item_instance ON calendar_items(calendar, instance)
        WHERE instance IS NOT NULL;
    CREATE INDEX calendar_item_end ON calendar_items(ends_ms, starts_ms)
        WHERE ends_ms IS NOT NULL;
    CREATE INDEX calendar_item_day_end ON calendar_items(ends_date, starts_date)
        WHERE ends_date IS NOT NULL;
    "#),
    // 16: Contract v13 (docs/adr/0016 D2, D10). The typed Account record, made once from
    // `provider` and `settings`, which stay until their last reader moves; and
    // `oauth_grants`, which names the keyring secret of each OAuth grant. Frozen in `m16`.
    Code(m16::upgrade),
    // 17: The color a person picks for a calendar in Hyperbox (docs/adr/0016 "Owner
    // decisions (2026-11-18)"). It stays on this computer: no sync writes it and no action sends
    // it. NULL: the server's color, else the account's; 'account': the account's color;
    // 'oklch(L C H)': a picked color.
    Sql(r#"
    ALTER TABLE calendars ADD COLUMN picked_color TEXT
        CHECK (picked_color IS NULL OR picked_color = 'account' OR picked_color GLOB 'oklch(*)');
    "#),
    // 18: Contract v13 completed (docs/adr/0016 D2, D10). The typed columns are the
    // only record of an account's services: `provider` and the settings keys they hold go.
    // Frozen in `m18`.
    Code(m18::upgrade),
    // 19: Contract v14a (docs/adr/0016 D3). Whether the SMTP server keeps the Sent copy
    // moves from the `sent_copy` setting into the typed submit service. Frozen in `m19`.
    Code(m19::upgrade),
    // 20: Contract v16b (docs/adr/0016 D6). Each queued calendar action names its item
    // by key (`uid`, `recurrence_id`), and `etag` is the object's revision its write is based
    // on. Frozen in `m20`.
    Code(m20::upgrade),
    // 21: CalDAV writes. A CalDAV change that a build before the contract v16b fix queued
    // with no copy of the event before it is refused: the object is read again from the
    // server. Frozen in `m21`.
    Code(m21::upgrade),
    // 22: Contract v16e. `oauth_grants.issuer` may also be `fastmail`: the table
    // is made again with the new CHECK and every row. Frozen in `m22`.
    Code(m22::upgrade),
    // 23: The Bcc recipients a Message's header names, shown in the message details.
    // Only the sender's copy has them. Rows saved before this keep an empty list.
    Sql(r#"
    ALTER TABLE messages ADD COLUMN bcc_list TEXT NOT NULL DEFAULT '[]';
    "#),
    // 24: Calendar reminders fire once (calendar.md CR5, docs/adr/0011): one row per reminder that
    // fired, named by the occurrence and its time, kept 30 days.
    Sql(r#"
    CREATE TABLE calendar_reminders_fired (
        reminder TEXT PRIMARY KEY,
        fired_ms INTEGER NOT NULL
    ) WITHOUT ROWID;
    "#),
    // 25: Calendar changes by someone else (calendar.md C4–C8): the events of the next 60 days as
    // the last notification pass saw them, and how far that pass looked in each calendar.
    Sql(r#"
    CREATE TABLE calendar_seen (
        event INTEGER PRIMARY KEY,
        state TEXT NOT NULL
    );
    CREATE TABLE calendar_seen_horizons (
        calendar INTEGER PRIMARY KEY,
        horizon_ms INTEGER NOT NULL
    );
    "#),
    // 26: Contract v18. The `List-Post` address of a mailing list's Message, for Reply to
    // list. Rows saved before this have none until the Message is read again from the server.
    Sql(r#"
    ALTER TABLE messages ADD COLUMN list_post TEXT;
    "#),
    // 27: Twelve account colors. Tones 5 … 8 were rings in the colors of 1 … 4 and now name new
    // colors: an account with a ring (or a tone out of range) takes a free color. Frozen in `m27`.
    Code(m27::upgrade),
    // 28: Search ignores case, accents and Arabic and Hebrew points. Every Message is indexed
    // again. Frozen in `m28`.
    Code(m28::upgrade),
];

/// The schema version this build writes.
pub const VERSION: u32 = MIGRATIONS.len() as u32;

/// The schema version of the database.
pub fn version(conn: &Connection) -> rusqlite::Result<u32> {
    conn.pragma_query_value(None, "user_version", |r| r.get(0))
}

/// Brings the schema up to [`VERSION`], in one transaction. `IMMEDIATE` takes the write lock
/// before it reads the version, so two connections that open together do not both migrate.
pub fn migrate(conn: &mut Connection) -> Result<()> {
    migrate_to(conn, VERSION)
}

/// Brings the schema up to `target`. Tests use it to make the database of an older build.
pub(crate) fn migrate_to(conn: &mut Connection, target: u32) -> Result<()> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .db()?;
    for n in version(&tx).db()?..target {
        match MIGRATIONS[n as usize] {
            Sql(sql) => tx.execute_batch(sql).db()?,
            Code(step) => step(&tx)?,
        }
        tx.pragma_update(None, "user_version", n + 1).db()?;
    }
    tx.commit().db()
}
