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
-- 'accounts', 'settings', 'sign_ins': what the person chose).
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
-- id: the account's key in this file. place: the person's order. identities, mail, submit,
-- calendar, semantics, signatures, icon: JSON. choices: a JSON object: 'sync_days' (days of
-- mail to keep, or 'all'), 'unified' (false: not in the unified mailboxes), 'archive_folder'.
CREATE TABLE accounts (
    id INTEGER PRIMARY KEY,
    place INTEGER NOT NULL,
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
    choices TEXT NOT NULL
);
-- At most one row, only in a file with a password: the sign-ins as JSON (`SignIn`), encrypted
-- with the same password in the age format.
CREATE TABLE sign_ins (
    data BLOB NOT NULL
);
";
