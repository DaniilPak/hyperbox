//! Unit tests on an in-memory database. Shared fixtures are here.

mod accounts_16;
mod accounts_18;
mod accounts_19;
mod accounts_22;
mod accounts_27;
mod bodies;
mod calendar;
mod contacts;
mod files;
mod search;
mod search_28;
mod store;
mod threading;

use hyperbox_core::contract::model::{
    Account, AccountId, Address, AttachmentInfo, CredentialRef, Endpoint, Flags, FolderId,
    FolderRole, GrantId, MailBackend, MailSemantics, MessageBody, MessageId, MessageMeta,
    ProfileId, Security, ServiceConfig, Smtp, SubmitBackend, ThreadId, ThreadRow,
};
use hyperbox_core::contract::query::Query;
use hyperbox_core::contract::source::RemoteFolder;
use hyperbox_core::contract::store::{Page, Store};

use crate::SqliteStore;

/// A store with one IMAP Account and its Folders.
struct Fixture {
    store: SqliteStore,
    account: AccountId,
    inbox: FolderId,
    archive: FolderId,
    travel: FolderId,
}

fn fixture() -> Fixture {
    let mut store = SqliteStore::in_memory().unwrap();
    let account = store.add_account(&imap_account(1)).unwrap();
    let folders = store
        .set_folders(
            account,
            &[
                folder("INBOX", "Inbox", Some(FolderRole::Inbox)),
                folder("Archive", "Archive", Some(FolderRole::Archive)),
                folder("Travel", "Travel", None),
            ],
        )
        .unwrap();
    Fixture {
        store,
        account,
        inbox: folders[0].id,
        archive: folders[1].id,
        travel: folders[2].id,
    }
}

/// A password IMAP Account.
fn imap_account(n: u8) -> Account {
    let endpoint = |host: &str| Endpoint {
        host: host.into(),
        port: 993,
        security: Security::Tls,
        user: format!("me{n}@example.com"),
    };
    Account {
        id: AccountId(0),
        address: format!("me{n}@example.com"),
        name: format!("Account {n}"),
        tone: n,
        profile: ProfileId::Generic,
        identities: Vec::new(),
        mail: ServiceConfig::new(
            MailBackend::Imap(endpoint("imap.example.com")),
            CredentialRef::Password,
        ),
        submit: ServiceConfig::new(
            SubmitBackend::Smtp(Smtp {
                endpoint: endpoint("smtp.example.com"),
                saves_sent: false,
            }),
            CredentialRef::Password,
        ),
        calendar: None,
        semantics: MailSemantics::folders(),
        settings: serde_json::json!({}),
    }
}

/// An Account on the Gmail API.
fn gmail_account(n: u8) -> Account {
    let oauth = CredentialRef::OAuth {
        grant: GrantId::Mail,
    };
    Account {
        profile: ProfileId::Google,
        mail: ServiceConfig::new(MailBackend::GmailRest, oauth.clone()),
        submit: ServiceConfig::new(SubmitBackend::GmailRest, oauth),
        semantics: MailSemantics::gmail(),
        ..imap_account(n)
    }
}

fn folder(remote_id: &str, name: &str, role: Option<FolderRole>) -> RemoteFolder {
    RemoteFolder {
        remote_id: remote_id.into(),
        name: name.into(),
        role,
    }
}

fn person(name: &str, email: &str) -> Address {
    Address {
        name: Some(name.into()),
        email: email.into(),
    }
}

/// A plain Message: `remote_id` is also its Message-ID (`<remote_id>@example.com`).
fn message(account: AccountId, remote_id: &str) -> MessageMeta {
    MessageMeta {
        id: MessageId(0),
        account,
        remote_id: remote_id.into(),
        message_id: Some(mid(remote_id)),
        in_reply_to: None,
        references: Vec::new(),
        provider_thread: None,
        subject: format!("Subject {remote_id}"),
        from: person("Sam Lee", "sam@example.org"),
        reply_to: Vec::new(),
        to: vec![person("Me", "me1@example.com")],
        cc: Vec::new(),
        bcc: Vec::new(),
        date: 1_000,
        snippet: format!("snippet {remote_id}"),
        flags: Flags::default(),
        folders: Vec::new(),
        attachments: Vec::new(),
        automated: false,
        list_post: None,
        size: 1234,
    }
}

/// A Message that replies to `parent` (In-Reply-To and References).
fn reply(account: AccountId, remote_id: &str, parent: &str) -> MessageMeta {
    MessageMeta {
        in_reply_to: Some(mid(parent)),
        references: vec![mid(parent)],
        ..message(account, remote_id)
    }
}

fn mid(remote_id: &str) -> String {
    format!("{remote_id}@example.com")
}

fn text(t: &str) -> MessageBody {
    MessageBody {
        text: Some(t.into()),
        html: None,
        missing: false,
    }
}

fn attachment(inline: bool) -> AttachmentInfo {
    AttachmentInfo {
        name: "ticket.pdf".into(),
        mime_type: "application/pdf".into(),
        size: 2048,
        part: "2".into(),
        inline,
    }
}

const ALL: Page = Page {
    before: None,
    limit: 100,
};

impl Fixture {
    fn add(&mut self, meta: &MessageMeta) -> MessageId {
        self.store.upsert_message(meta, &text("")).unwrap()
    }

    fn add_with(&mut self, meta: &MessageMeta, body: &str) -> MessageId {
        self.store.upsert_message(meta, &text(body)).unwrap()
    }

    fn rows(&self, query: &Query) -> Vec<ThreadRow> {
        self.store.threads(query, ALL).unwrap()
    }

    /// The Thread that holds the Message with this `remote_id`.
    fn thread_of(&self, remote_id: &str) -> ThreadId {
        crate::messages::find(&self.store.conn, self.account, remote_id)
            .unwrap()
            .unwrap()
            .1
    }

    fn thread_count(&self) -> i64 {
        self.store
            .conn
            .query_row("SELECT count(*) FROM threads", [], |r| r.get(0))
            .unwrap()
    }
}
