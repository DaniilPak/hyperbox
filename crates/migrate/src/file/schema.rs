//! The schema of format version 1. Every table and column is documented here, because other
//! programs can read the file: `sqlite3 file.hyperbox .schema`.
//!
//! A later Hyperbox adds tables and columns without a new [`VERSION`]: a reader takes the ones
//! it knows and ignores the rest. A change that an older reader would misread raises
//! [`VERSION`], and an older Hyperbox then asks for an update.

/// `PRAGMA application_id`: "HyBx".
pub const APPLICATION_ID: i32 = 0x4879_4278;

/// `PRAGMA user_version`: the format's major version.
pub const VERSION: i32 = 1;

/// No CHECK, no DEFAULT with a call, no computed column, trigger or view: a reader refuses a
/// file that has one (`archive::plain_schema`).
pub(crate) const SCHEMA: &str = "
-- One row per fact: 'exported_at' (Unix seconds), 'app_version', and 'parts' (a JSON list of
-- 'accounts', 'settings', 'events', 'mail', 'sign_ins': what the person chose).
CREATE TABLE about (
    name TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL
);
-- name: 'category/key' as in Hyperbox's settings file. value: JSON.
CREATE TABLE settings (
    name TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL
);
-- The person's own themes. value: the theme file (JSON).
CREATE TABLE themes (
    name TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL
);
-- id: the account's key in this file, in the person's order. identities, mail, submit,
-- calendar, semantics, signatures, icon: JSON.
CREATE TABLE accounts (
    id INTEGER PRIMARY KEY,
    address TEXT NOT NULL,
    name TEXT NOT NULL,
    tone INTEGER NOT NULL,
    profile TEXT NOT NULL,
    sender_name TEXT,
    identities TEXT NOT NULL,
    mail TEXT NOT NULL,
    submit TEXT NOT NULL,
    calendar TEXT,
    semantics TEXT NOT NULL,
    signatures TEXT,
    icon TEXT,
    sync_days INTEGER
);
-- role: 'Inbox', 'Sent', 'Drafts', 'Archive', 'Trash', 'Spam', 'All', 'Starred', 'Important'.
CREATE TABLE folders (
    id INTEGER PRIMARY KEY,
    account INTEGER NOT NULL,
    name TEXT NOT NULL,
    role TEXT
);
-- key: 'id:' and the Message-ID, or 'sha:' and a hash of the message. data: the message as the
-- server has it (RFC 5322), zlib-compressed. size: its bytes before that. One row per message;
-- the folders it is in are in message_folders.
CREATE TABLE messages (
    id INTEGER PRIMARY KEY,
    account INTEGER NOT NULL,
    key TEXT NOT NULL,
    date INTEGER NOT NULL,
    size INTEGER NOT NULL,
    seen INTEGER NOT NULL,
    starred INTEGER NOT NULL,
    answered INTEGER NOT NULL,
    data BLOB NOT NULL
);
CREATE UNIQUE INDEX messages_key ON messages (account, key);
CREATE TABLE message_folders (
    message INTEGER NOT NULL,
    folder INTEGER NOT NULL,
    PRIMARY KEY (message, folder)
);
-- calendar: the calendar's name; main: it is the account's main calendar. data: one iCalendar
-- object (RFC 5545), a single event or a series with its changed occurrences.
CREATE TABLE events (
    id INTEGER PRIMARY KEY,
    account INTEGER NOT NULL,
    calendar TEXT NOT NULL,
    main INTEGER NOT NULL,
    uid TEXT NOT NULL,
    data TEXT NOT NULL
);
CREATE UNIQUE INDEX events_uid ON events (account, uid);
-- At most one row, only in a file with a password: the sign-ins as JSON (`SignIn`), encrypted
-- with the same password in the age format.
CREATE TABLE sign_ins (
    data BLOB NOT NULL
);
";
