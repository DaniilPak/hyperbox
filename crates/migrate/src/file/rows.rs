//! The rows of a file, as the app gives and takes them.

use hyperbox_core::contract::model::{
    CalendarBackend, FolderRole, Identity, MailBackend, MailSemantics, ProfileId, ServiceConfig,
    SubmitBackend, Timestamp,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What the person can choose for a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    Accounts,
    Settings,
    Events,
    Mail,
    SignIns,
}

/// When and by what the file was made, and the parts the person chose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct About {
    pub exported_at: Timestamp,
    pub app_version: String,
    pub parts: Vec<Part>,
}

/// An account without its secrets and without anything of the computer it was on. `key` names
/// it inside the file only.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountRow {
    pub key: i64,
    pub address: String,
    pub name: String,
    pub tone: u8,
    pub profile: ProfileId,
    pub sender_name: Option<String>,
    pub identities: Vec<Identity>,
    pub mail: ServiceConfig<MailBackend>,
    pub submit: ServiceConfig<SubmitBackend>,
    pub calendar: Option<ServiceConfig<CalendarBackend>>,
    pub semantics: MailSemantics,
    pub signatures: Option<Value>,
    pub icon: Option<Value>,
    /// The person's other choices for it, by name: `sync_days` (days of mail to keep, or
    /// "all"), `unified` (false: not in the unified mailboxes), `archive_folder` ({id, name}).
    pub choices: serde_json::Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderRow {
    pub key: i64,
    pub account: i64,
    pub name: String,
    pub role: Option<FolderRole>,
}

/// A message without its bytes ([`super::Archive::message`] reads them).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageRow {
    pub id: i64,
    pub account: i64,
    /// [`super::message_key`].
    pub key: String,
    pub date: Timestamp,
    /// Bytes of the message as the server has it.
    pub size: u64,
    pub seen: bool,
    pub starred: bool,
    pub answered: bool,
    /// The folders it is in ([`FolderRow::key`]).
    pub folders: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventRow {
    pub account: i64,
    /// The calendar's name.
    pub calendar: String,
    /// The account's main calendar.
    pub main: bool,
    pub uid: String,
    /// One iCalendar object.
    pub ics: String,
}

/// Whose secret it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Holder {
    /// The account with this key in the file.
    Account(i64),
    /// Hyperbox itself (the booking page's key).
    App,
}

/// One secret of the keyring. `kind` is the keyring's name for it ("password").
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignIn {
    pub holder: Holder,
    pub kind: String,
    pub secret: String,
}

impl std::fmt::Debug for SignIn {
    /// Never the secret: a debug text can reach a log.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SignIn({:?}, {})", self.holder, self.kind)
    }
}
