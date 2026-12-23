//! Opens a file that can come from anyone, and reads its rows.

use std::fs::File;
use std::io::{BufReader, BufWriter, Read};
use std::path::{Path, PathBuf};

use flate2::read::ZlibDecoder;
use rusqlite::config::DbConfig;
use rusqlite::limits::Limit;
use rusqlite::types::FromSql;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, params};
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::rows::{About, AccountRow, EventRow, FolderRow, MessageRow, SignIn};
use super::schema::{APPLICATION_ID, VERSION};
use super::writer::private_file;
use super::{Error, MAX_MESSAGE, Result, lock};

/// Why a file does not open.
#[derive(Debug, PartialEq, Eq)]
pub enum OpenError {
    /// The file has a password, and none was given.
    Locked,
    WrongPassword,
    /// A later Hyperbox made it.
    Newer,
    /// Not a Hyperbox file, or a changed or cut one.
    Damaged,
    /// The disk has no room to open it.
    NoRoom,
    Io(String),
}

impl From<Error> for OpenError {
    fn from(e: Error) -> Self {
        match e {
            Error::NoRoom => OpenError::NoRoom,
            Error::Io(detail) => OpenError::Io(detail),
            Error::Damaged(_) | Error::NotLocked => OpenError::Damaged,
        }
    }
}

impl From<rusqlite::Error> for OpenError {
    fn from(e: rusqlite::Error) -> Self {
        Error::from(e).into()
    }
}

/// The most rows of the small tables: more is not a file that Hyperbox made.
const MAX_ACCOUNTS: usize = 200;
const MAX_FOLDERS: usize = 50_000;
const MAX_SETTINGS: usize = 2_000;
const MAX_THEMES: usize = 500;

/// An open file that passed every check. Dropping it removes the unlocked copy.
pub struct Archive {
    conn: Option<Connection>,
    /// The copy without its lock, for a locked file.
    unlocked: Option<PathBuf>,
    password: Option<String>,
    about: About,
}

/// The file has a password. An empty or unreadable file has none.
pub fn is_locked(path: &Path) -> std::io::Result<bool> {
    let mut start = Vec::new();
    File::open(path)?
        .take(lock::MAGIC.len() as u64)
        .read_to_end(&mut start)?;
    Ok(start == lock::MAGIC)
}

impl Archive {
    /// Opens and checks the file at `path`. `working` is where the copy without the lock goes
    /// for a locked file, in a folder that only the person can read; the file itself is never
    /// written.
    pub fn open(
        path: &Path,
        password: Option<&str>,
        working: &Path,
    ) -> std::result::Result<Self, OpenError> {
        let io = |e: std::io::Error| OpenError::from(Error::from(e));
        if !is_locked(path).map_err(io)? {
            return Self::checked(path, None, None);
        }
        let password = password
            .filter(|p| !p.is_empty())
            .ok_or(OpenError::Locked)?;
        let _ = std::fs::remove_file(working);
        let copy = Unlocked(Some(working.to_owned()));
        let to = private_file(working)?;
        lock::decrypt(
            BufReader::new(File::open(path).map_err(io)?),
            BufWriter::with_capacity(256 * 1024, to),
            password,
        )
        .map_err(|e| match e {
            lock::Unlock::WrongPassword => OpenError::WrongPassword,
            lock::Unlock::Damaged => OpenError::Damaged,
            lock::Unlock::Io(e) => io(e),
        })?;
        Self::checked(working, Some(copy), Some(password.to_owned()))
    }

    fn checked(
        path: &Path,
        copy: Option<Unlocked>,
        password: Option<String>,
    ) -> std::result::Result<Self, OpenError> {
        rollback_journal(path)?;
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        harden(&conn)?;
        let id: i32 = conn.pragma_query_value(None, "application_id", |r| r.get(0))?;
        if id != APPLICATION_ID {
            return Err(OpenError::Damaged);
        }
        let version: i32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version > VERSION {
            return Err(OpenError::Newer);
        }
        if version < 1 {
            return Err(OpenError::Damaged);
        }
        plain_schema(&conn)?;
        let check: String = conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
        if check != "ok" {
            return Err(OpenError::Damaged);
        }
        let about = about(&conn)?;
        let archive = Self {
            conn: Some(conn),
            unlocked: copy.and_then(|mut c| c.0.take()),
            password,
            about,
        };
        // The rows that the first page shows: a file whose accounts do not read is damaged
        // before the person chooses, not half way through the import.
        archive.accounts()?;
        archive.folders()?;
        Ok(archive)
    }

    fn conn(&self) -> &Connection {
        self.conn.as_ref().expect("the file is open")
    }

    pub fn about(&self) -> &About {
        &self.about
    }

    /// Every setting: ("category/key", JSON).
    pub fn settings(&self) -> Result<Vec<(String, Value)>> {
        let rows: Vec<(String, String)> = self.rows(
            "SELECT name, value FROM settings ORDER BY name",
            MAX_SETTINGS,
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        rows.into_iter()
            .map(|(name, value)| Ok((name, serde_json::from_str(&value)?)))
            .collect()
    }

    /// Every theme: (name, the theme file).
    pub fn themes(&self) -> Result<Vec<(String, String)>> {
        self.rows(
            "SELECT name, value FROM themes ORDER BY name",
            MAX_THEMES,
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    }

    /// Every account, in the person's order.
    pub fn accounts(&self) -> Result<Vec<AccountRow>> {
        let mut statement = self.conn().prepare(
            "SELECT id, address, name, tone, profile, sender_name, identities, mail, submit,
                 calendar, semantics, signatures, icon, choices
             FROM accounts ORDER BY place, id",
        )?;
        let mut rows = statement.query([])?;
        let mut accounts = Vec::new();
        while let Some(r) = rows.next()? {
            if accounts.len() == MAX_ACCOUNTS {
                return Err(Error::Damaged("too many accounts".into()));
            }
            accounts.push(AccountRow {
                key: r.get(0)?,
                address: r.get(1)?,
                name: r.get(2)?,
                tone: r.get(3)?,
                profile: json(r, 4)?,
                sender_name: r.get(5)?,
                identities: json(r, 6)?,
                mail: json(r, 7)?,
                submit: json(r, 8)?,
                calendar: json_or_none(r, 9)?,
                semantics: json(r, 10)?,
                signatures: json_or_none(r, 11)?,
                icon: json_or_none(r, 12)?,
                choices: json(r, 13)?,
            });
        }
        Ok(accounts)
    }

    pub fn folders(&self) -> Result<Vec<FolderRow>> {
        self.rows(
            "SELECT id, account, name, role FROM folders ORDER BY id",
            MAX_FOLDERS,
            |r| {
                let role: Option<String> = r.get(3)?;
                Ok(FolderRow {
                    key: r.get(0)?,
                    account: r.get(1)?,
                    name: r.get(2)?,
                    // A role of a later version is a folder with a name.
                    role: role.and_then(|r| serde_json::from_value(Value::String(r)).ok()),
                })
            },
        )
    }

    /// How many messages `account` has in the file, and their size together.
    pub fn mail_size(&self, account: i64) -> Result<(u64, u64)> {
        let (count, size): (i64, i64) = self.conn().query_row(
            "SELECT COUNT(*), CAST(TOTAL(size) AS INTEGER) FROM messages WHERE account = ?1",
            [account],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok((count.max(0) as u64, size.max(0) as u64))
    }

    pub fn event_count(&self, account: i64) -> Result<u64> {
        let count: i64 = self.conn().query_row(
            "SELECT COUNT(*) FROM events WHERE account = ?1",
            [account],
            |r| r.get(0),
        )?;
        Ok(count.max(0) as u64)
    }

    /// The next messages of `account` after the row `after` (0 for the first), without their
    /// bytes.
    pub fn messages(&self, account: i64, after: i64, limit: usize) -> Result<Vec<MessageRow>> {
        let mut statement = self.conn().prepare_cached(
            "SELECT id, key, date, size, seen, starred, answered FROM messages
             WHERE id > ?2 AND account = ?1 ORDER BY id LIMIT ?3",
        )?;
        let mut list = statement
            .query_map(params![account, after, limit as i64], |r| {
                Ok(MessageRow {
                    id: r.get(0)?,
                    account,
                    key: r.get(1)?,
                    date: r.get(2)?,
                    size: r.get::<_, i64>(3)?.max(0) as u64,
                    seen: r.get(4)?,
                    starred: r.get(5)?,
                    answered: r.get(6)?,
                    folders: Vec::new(),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut folders = self.conn().prepare_cached(
            "SELECT folder FROM message_folders WHERE message = ?1 ORDER BY folder LIMIT 1000",
        )?;
        for message in &mut list {
            message.folders = folders
                .query_map([message.id], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
        }
        Ok(list)
    }

    /// The message's bytes as the file keeps them (compressed), for [`unpack`].
    pub fn packed_message(&self, id: i64) -> Result<Vec<u8>> {
        self.conn()
            .prepare_cached("SELECT data FROM messages WHERE id = ?1")?
            .query_row([id], |r| r.get(0))
            .optional()?
            .ok_or_else(|| Error::Damaged("no such message".into()))
    }

    /// The bytes of a message, as the server had it.
    pub fn message(&self, id: i64) -> Result<Vec<u8>> {
        unpack(&self.packed_message(id)?)
    }

    /// The next events of `account` after the first `skip`.
    pub fn events(&self, account: i64, skip: usize, limit: usize) -> Result<Vec<EventRow>> {
        Ok(self
            .conn()
            .prepare_cached(
                "SELECT calendar, main, uid, data FROM events WHERE account = ?1
                 ORDER BY uid LIMIT ?3 OFFSET ?2",
            )?
            .query_map(params![account, skip as i64, limit as i64], |r| {
                Ok(EventRow {
                    account,
                    calendar: r.get(0)?,
                    main: r.get(1)?,
                    uid: r.get(2)?,
                    ics: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// The sign-ins; none for a file without them, and for one that has no lock.
    pub fn sign_ins(&self) -> Result<Vec<SignIn>> {
        let Some(password) = &self.password else {
            return Ok(Vec::new());
        };
        let sealed: Option<Vec<u8>> = self
            .conn()
            .query_row("SELECT data FROM sign_ins LIMIT 1", [], |r| r.get(0))
            .optional()?;
        let Some(sealed) = sealed else {
            return Ok(Vec::new());
        };
        let mut open = Vec::new();
        lock::decrypt(sealed.as_slice(), &mut open, password)
            .map_err(|_| Error::Damaged("the sign-ins do not open".into()))?;
        Ok(serde_json::from_slice(&open)?)
    }

    fn rows<T>(
        &self,
        sql: &str,
        most: usize,
        read: impl Fn(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>> {
        let mut statement = self.conn().prepare(sql)?;
        let mut rows = statement.query([])?;
        let mut list = Vec::new();
        while let Some(row) = rows.next()? {
            if list.len() == most {
                return Err(Error::Damaged("too many rows".into()));
            }
            list.push(read(row)?);
        }
        Ok(list)
    }
}

impl Drop for Archive {
    fn drop(&mut self) {
        drop(self.conn.take());
        drop(Unlocked(self.unlocked.take()));
    }
}

/// A copy without its lock, removed when the open fails half way.
struct Unlocked(Option<PathBuf>);

impl Drop for Unlocked {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// The message in `packed`, at most [`MAX_MESSAGE`] bytes: a small row must not fill the memory.
pub fn unpack(packed: &[u8]) -> Result<Vec<u8>> {
    let mut raw = Vec::new();
    ZlibDecoder::new(packed)
        .take(MAX_MESSAGE + 1)
        .read_to_end(&mut raw)
        .map_err(|_| Error::Damaged("a message does not unpack".into()))?;
    if raw.len() as u64 > MAX_MESSAGE {
        return Err(Error::Damaged("a message is too big".into()));
    }
    Ok(raw)
}

fn json<T: DeserializeOwned>(row: &Row<'_>, at: usize) -> Result<T> {
    Ok(serde_json::from_str(&row.get::<_, String>(at)?)?)
}

fn json_or_none<T: DeserializeOwned>(row: &Row<'_>, at: usize) -> Result<Option<T>> {
    let text: Option<String> = row.get(at)?;
    Ok(text.map(|t| serde_json::from_str(&t)).transpose()?)
}

fn about(conn: &Connection) -> Result<About> {
    fn value<T: FromSql>(conn: &Connection, name: &str) -> Result<Option<T>> {
        Ok(conn
            .query_row("SELECT value FROM about WHERE name = ?1", [name], |r| {
                r.get(0)
            })
            .optional()?)
    }
    let missing = || Error::Damaged("the file does not say what it is".into());
    let exported_at: String = value(conn, "exported_at")?.ok_or_else(missing)?;
    let parts: String = value(conn, "parts")?.ok_or_else(missing)?;
    let parts: Vec<Value> = serde_json::from_str(&parts)?;
    Ok(About {
        exported_at: exported_at.parse().map_err(|_| missing())?,
        app_version: value(conn, "app_version")?.unwrap_or_default(),
        // A part of a later version is not one this Hyperbox can show.
        parts: parts
            .into_iter()
            .filter_map(|p| serde_json::from_value(p).ok())
            .collect(),
    })
}

/// The header says SQLite with a rollback journal, as [`super::Writer`] makes it. A file in WAL
/// mode would make SQLite write files beside it.
fn rollback_journal(path: &Path) -> std::result::Result<(), OpenError> {
    let mut header = [0u8; 20];
    File::open(path)
        .and_then(|mut f| f.read_exact(&mut header))
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::UnexpectedEof => OpenError::Damaged,
            _ => Error::from(e).into(),
        })?;
    if header.starts_with(b"SQLite format 3\0") && header[18..20] == [1, 1] {
        Ok(())
    } else {
        Err(OpenError::Damaged)
    }
}

/// SQLite's own advice for a database from a stranger (<https://sqlite.org/security.html>).
fn harden(conn: &Connection) -> Result<()> {
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_VIEW, false)?;
    conn.pragma_update(None, "cell_size_check", true)?;
    conn.pragma_update(None, "mmap_size", 0)?;
    conn.pragma_update(None, "query_only", true)?;
    conn.set_limit(Limit::SQLITE_LIMIT_LENGTH, MAX_MESSAGE as i32 + 1024 * 1024)?;
    conn.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)?;
    Ok(())
}

/// Only tables and indexes, with nothing in them that SQLite computes.
fn plain_schema(conn: &Connection) -> std::result::Result<(), OpenError> {
    let mut statement = conn.prepare("SELECT type, sql FROM sqlite_schema")?;
    let mut rows = statement.query([])?;
    let mut seen = 0;
    while let Some(row) = rows.next()? {
        seen += 1;
        let kind: String = row.get(0)?;
        let sql: Option<String> = row.get(1)?;
        let plain = match (kind.as_str(), &sql) {
            ("table", Some(sql)) => plain_sql(sql, &["table"]),
            ("index", Some(sql)) => plain_sql(sql, &["index", "unique"]),
            // The index of a PRIMARY KEY.
            ("index", None) => true,
            _ => false,
        };
        if !plain || seen > 1_000 {
            return Err(OpenError::Damaged);
        }
    }
    Ok(())
}

fn plain_sql(sql: &str, kinds: &[&str]) -> bool {
    if sql.len() > 64 * 1024 {
        return false;
    }
    let words: Vec<String> = sql
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    words.first().is_some_and(|w| w == "create")
        && words.get(1).is_some_and(|w| kinds.contains(&w.as_str()))
        && !words.iter().any(|w| {
            matches!(
                w.as_str(),
                "as" | "check" | "generated" | "default" | "where" | "collate" | "virtual"
            )
        })
}
