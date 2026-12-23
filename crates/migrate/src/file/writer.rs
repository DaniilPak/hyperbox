//! Writes a file: the rows go into a working file, and [`Writer::finish`] makes the person's
//! file from it in one step, so a file with the chosen name is always complete.

use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

use flate2::Compression;
use flate2::write::ZlibEncoder;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use super::rows::{About, AccountRow, EventRow, FolderRow, MessageRow, SignIn};
use super::schema::{APPLICATION_ID, SCHEMA, VERSION};
use super::{Error, MAX_MESSAGE, Result, lock};

/// A file that is being made. Dropping it removes the working file.
pub struct Writer {
    /// `None` only while the writer goes away.
    conn: Option<Connection>,
    working: PathBuf,
    /// Encrypts the file; `None` for a file that anyone can open.
    password: Option<String>,
}

impl Writer {
    /// Starts a file. `working` is the path of the working file, in a folder that only the
    /// person can read; one that is there from a run that ended early is replaced.
    pub fn create(working: &Path, about: &About, password: Option<&str>) -> Result<Self> {
        remove(working)?;
        private_file(working)?;
        let conn = Connection::open(working)?;
        // The working file is made again after a crash: no journal, no waits for the disk.
        conn.pragma_update(None, "journal_mode", "OFF")?;
        conn.pragma_update(None, "synchronous", "OFF")?;
        conn.pragma_update(None, "application_id", APPLICATION_ID)?;
        conn.pragma_update(None, "user_version", VERSION)?;
        conn.execute_batch(SCHEMA)?;
        let writer = Self {
            conn: Some(conn),
            working: working.to_owned(),
            password: password.filter(|p| !p.is_empty()).map(str::to_owned),
        };
        writer.about(about)?;
        Ok(writer)
    }

    fn conn(&self) -> &Connection {
        self.conn.as_ref().expect("the working file is open")
    }

    fn about(&self, about: &About) -> Result<()> {
        for (name, value) in [
            ("exported_at", about.exported_at.to_string()),
            ("app_version", about.app_version.clone()),
            ("parts", serde_json::to_string(&about.parts)?),
        ] {
            self.conn().execute(
                "INSERT INTO about (name, value) VALUES (?1, ?2)",
                params![name, value],
            )?;
        }
        Ok(())
    }

    /// `name`: "category/key".
    pub fn setting(&self, name: &str, value: &Value) -> Result<()> {
        self.conn().execute(
            "INSERT OR REPLACE INTO settings (name, value) VALUES (?1, ?2)",
            params![name, value.to_string()],
        )?;
        Ok(())
    }

    pub fn theme(&self, name: &str, theme: &str) -> Result<()> {
        self.conn().execute(
            "INSERT OR REPLACE INTO themes (name, value) VALUES (?1, ?2)",
            params![name, theme],
        )?;
        Ok(())
    }

    pub fn account(&self, a: &AccountRow) -> Result<()> {
        let json = |v: &Option<Value>| v.as_ref().map(Value::to_string);
        let calendar = a.calendar.as_ref().map(serde_json::to_string).transpose()?;
        self.conn().execute(
            "INSERT INTO accounts (id, address, name, tone, profile, sender_name, identities,
                 mail, submit, calendar, semantics, signatures, icon, choices)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                a.key,
                a.address,
                a.name,
                a.tone,
                serde_json::to_string(&a.profile)?,
                a.sender_name,
                serde_json::to_string(&a.identities)?,
                serde_json::to_string(&a.mail)?,
                serde_json::to_string(&a.submit)?,
                calendar,
                serde_json::to_string(&a.semantics)?,
                json(&a.signatures),
                json(&a.icon),
                serde_json::to_string(&a.choices)?,
            ],
        )?;
        Ok(())
    }

    pub fn folder(&self, f: &FolderRow) -> Result<()> {
        let role = match f.role {
            Some(role) => serde_json::to_value(role)?.as_str().map(str::to_owned),
            None => None,
        };
        self.conn().execute(
            "INSERT OR REPLACE INTO folders (id, account, name, role) VALUES (?1, ?2, ?3, ?4)",
            params![f.key, f.account, f.name, role],
        )?;
        Ok(())
    }

    /// Puts the message in more folders. `false`: the file does not have it, so its bytes must
    /// come first.
    pub fn also_in(&self, account: i64, key: &str, folders: &[i64]) -> Result<bool> {
        let Some(id) = self.message_id(account, key)? else {
            return Ok(false);
        };
        self.link(id, folders)?;
        Ok(true)
    }

    fn message_id(&self, account: i64, key: &str) -> Result<Option<i64>> {
        Ok(self
            .conn()
            .prepare_cached("SELECT id FROM messages WHERE account = ?1 AND key = ?2")?
            .query_row(params![account, key], |r| r.get(0))
            .optional()?)
    }

    fn link(&self, message: i64, folders: &[i64]) -> Result<()> {
        for folder in folders {
            self.conn()
                .prepare_cached(
                    "INSERT OR IGNORE INTO message_folders (message, folder) VALUES (?1, ?2)",
                )?
                .execute(params![message, folder])?;
        }
        Ok(())
    }

    /// Adds a message with its bytes. A message with the same key is one message: the second
    /// copy only adds its folders. `row.id` and `row.size` are not read.
    pub fn message(&self, row: &MessageRow, raw: &[u8]) -> Result<()> {
        if raw.len() as u64 > MAX_MESSAGE {
            return Err(Error::Io("a message is too big for the file".into()));
        }
        let conn = self.conn();
        let id = match self.message_id(row.account, &row.key)? {
            Some(id) => id,
            None => {
                let mut packed = ZlibEncoder::new(Vec::new(), Compression::fast());
                packed.write_all(raw)?;
                conn.prepare_cached(
                    "INSERT INTO messages (account, key, date, size, seen, starred, answered, data)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                )?
                .execute(params![
                    row.account,
                    row.key,
                    row.date,
                    raw.len() as i64,
                    row.seen,
                    row.starred,
                    row.answered,
                    packed.finish()?,
                ])?;
                conn.last_insert_rowid()
            }
        };
        self.link(id, &row.folders)
    }

    /// Adds an event. The first of two with one uid stays: a second calendar of the account
    /// can show the same event.
    pub fn event(&self, e: &EventRow) -> Result<()> {
        self.conn()
            .prepare_cached(
                "INSERT OR IGNORE INTO events (account, calendar, main, uid, data)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?
            .execute(params![e.account, e.calendar, e.main, e.uid, e.ics])?;
        Ok(())
    }

    /// Adds the sign-ins. A file without a password refuses them.
    pub fn sign_ins(&self, list: &[SignIn]) -> Result<()> {
        let password = self.password.as_deref().ok_or(Error::NotLocked)?;
        let mut sealed = Vec::new();
        lock::encrypt(
            serde_json::to_vec(list)?.as_slice(),
            &mut sealed,
            password,
            &|| true,
        )?;
        let conn = self.conn();
        conn.execute("DELETE FROM sign_ins", [])?;
        conn.execute("INSERT INTO sign_ins (data) VALUES (?1)", params![sealed])?;
        Ok(())
    }

    /// Makes the person's file: a part file beside `target`, which takes its name when it is
    /// complete and on the disk. A file with that name is replaced only then. `go_on` returns
    /// `false` to stop; the part file goes. The writer stays open: more rows and a new `finish`
    /// make the file again. Gives the file's size.
    pub fn finish(&self, target: &Path, go_on: &dyn Fn() -> bool) -> Result<u64> {
        self.conn().cache_flush()?;
        let name = target
            .file_name()
            .ok_or_else(|| Error::Io("the file has no name".into()))?;
        let part = target.with_file_name(format!(
            ".{}.{}.part",
            name.to_string_lossy(),
            std::process::id()
        ));
        let made = self.write_part(&part, go_on).and_then(|size| {
            std::fs::rename(&part, target)?;
            Ok(size)
        });
        if made.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        made
    }

    fn write_part(&self, part: &Path, go_on: &dyn Fn() -> bool) -> Result<u64> {
        remove(part)?;
        let mut from = BufReader::new(File::open(&self.working)?);
        let mut to = private_file(part)?;
        match &self.password {
            Some(password) => lock::encrypt(from, BufWriter::new(&mut to), password, go_on)?,
            None => lock::copy(&mut from, &mut to, go_on)?,
        }
        to.sync_all()?;
        Ok(to.metadata()?.len())
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        drop(self.conn.take());
        let _ = std::fs::remove_file(&self.working);
    }
}

fn remove(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// A new file that only the person can read. It must not be there.
pub(crate) fn private_file(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    Ok(options.open(path)?)
}
