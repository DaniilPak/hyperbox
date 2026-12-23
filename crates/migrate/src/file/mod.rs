//! The Hyperbox file (docs/adr/0030): what one Hyperbox exports and another imports. No Qt, no
//! network, no store: the app gives this module the rows and takes them back.
//!
//! ```text
//! Writer ──rows──▶ working file (the profile's folder) ──finish──▶ <name>.hyperbox
//! <name>.hyperbox ──Archive::open (lock, checks)──▶ rows
//! ```
//!
//! A `.hyperbox` file is one SQLite database with the schema of [`schema`] and its own
//! application id. With a password the whole database is encrypted in the age format
//! (<https://age-encryption.org/v1>), so `age -d` opens it too. Sign-ins are only in a locked
//! file, and they are encrypted once more inside it: the working file never holds them in clear.
//!
//! A file can come from anyone. [`Archive::open`] reads it without its schema's code (no
//! trigger, view, virtual table or computed column), checks it whole before it gives a row, and
//! limits every size. A row that does not read is an error or is skipped, never a panic.

mod archive;
mod key;
mod lock;
mod rows;
pub mod schema;
mod writer;

#[cfg(test)]
mod tests;

pub use archive::{Archive, OpenError, is_locked, unpack};
pub use key::message_key;
pub use rows::{About, AccountRow, EventRow, FolderRow, Holder, MessageRow, Part, SignIn};
pub use writer::{Writer, private_file};

/// The extension of a Hyperbox file, without the dot.
pub const EXTENSION: &str = "hyperbox";

/// The biggest message a file can hold, in bytes: more than any provider takes.
pub const MAX_MESSAGE: u64 = 256 * 1024 * 1024;

/// What went wrong while a file is written or read.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// The disk has no room for the file.
    NoRoom,
    /// Passwords and sign-ins go only in a file with a password.
    NotLocked,
    /// The file does not hold what a Hyperbox file holds.
    Damaged(String),
    Io(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NoRoom => f.write_str("the disk is full"),
            Error::NotLocked => f.write_str("sign-ins need a file with a password"),
            Error::Damaged(detail) => write!(f, "the file is damaged: {detail}"),
            Error::Io(detail) => f.write_str(detail),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        match e.kind() {
            std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded => Error::NoRoom,
            _ => Error::Io(e.to_string()),
        }
    }
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        use rusqlite::ErrorCode::{DatabaseCorrupt, DiskFull, NotADatabase, TooBig, Unknown};
        match e.sqlite_error_code() {
            Some(DiskFull) => Error::NoRoom,
            Some(DatabaseCorrupt | NotADatabase | TooBig) => Error::Damaged(e.to_string()),
            // `Unknown`: a table or a column is not there (SQLITE_ERROR).
            Some(Unknown) => Error::Damaged(e.to_string()),
            Some(_) => Error::Io(e.to_string()),
            // A value of another type than the schema says, or a missing column.
            None => Error::Damaged(e.to_string()),
        }
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::Damaged(e.to_string())
    }
}
