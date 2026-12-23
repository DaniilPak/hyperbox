use std::path::{Path, PathBuf};

use hyperbox_core::contract::model::{
    CredentialRef, Endpoint, FolderRole, MailBackend, MailSemantics, ProfileId, Security,
    ServiceConfig, Smtp, SubmitBackend,
};
use rusqlite::Connection;
use serde_json::json;
use tempfile::TempDir;

use super::*;

fn endpoint(host: &str) -> Endpoint {
    Endpoint {
        host: host.into(),
        port: 993,
        security: Security::Tls,
        user: "ana@example.com".into(),
    }
}

fn account(key: i64, address: &str) -> AccountRow {
    AccountRow {
        key,
        address: address.into(),
        name: "Work".into(),
        tone: 3,
        profile: ProfileId::Generic,
        sender_name: Some("Ana".into()),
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
        signatures: Some(json!({"ana@example.com": {"html": "<p>Ana</p>"}})),
        icon: None,
        choices: [("sync_days".into(), json!("all"))].into_iter().collect(),
    }
}

fn message(key: &str, folders: &[i64]) -> MessageRow {
    MessageRow {
        id: 0,
        account: 1,
        key: key.into(),
        date: 1_700_000_000,
        size: 0,
        seen: true,
        starred: false,
        answered: true,
        folders: folders.to_vec(),
    }
}

const RAW: &[u8] = b"Message-ID: <a@example.com>\r\nSubject: Hello\r\n\r\nHello\r\n";
const EVENT: &str = "BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n";

fn about() -> About {
    About {
        exported_at: 1_798_000_000,
        app_version: "0.1.80".into(),
        parts: vec![Part::Accounts, Part::Mail],
    }
}

fn sign_in() -> SignIn {
    SignIn {
        holder: Holder::Account(1),
        kind: "password".into(),
        secret: "open sesame".into(),
    }
}

fn writer(dir: &TempDir, password: Option<&str>) -> Writer {
    let w = Writer::create(&dir.path().join("export"), &about(), password).unwrap();
    w.account(&account(1, "ana@example.com")).unwrap();
    w.setting("appearance/mode", &json!("dark")).unwrap();
    w.theme("mine", "{}").unwrap();
    for (key, name, role) in [(1, "INBOX", Some(FolderRole::Inbox)), (2, "Travel", None)] {
        w.folder(&FolderRow {
            key,
            account: 1,
            name: name.into(),
            role,
        })
        .unwrap();
    }
    w.message(&message("id:a@example.com", &[1]), RAW).unwrap();
    // The same message in another folder is one message.
    w.message(&message("id:a@example.com", &[2]), RAW).unwrap();
    w.event(&EventRow {
        account: 1,
        calendar: "Home".into(),
        main: true,
        uid: "e1".into(),
        ics: EVENT.into(),
    })
    .unwrap();
    w
}

fn made(dir: &TempDir, password: Option<&str>) -> PathBuf {
    let path = dir.path().join("Hyperbox.hyperbox");
    let w = writer(dir, password);
    if password.is_some() {
        w.sign_ins(&[sign_in()]).unwrap();
    }
    w.finish(&path, &|| true).unwrap();
    path
}

fn open(path: &Path, password: Option<&str>) -> std::result::Result<Archive, OpenError> {
    Archive::open(path, password, &path.with_extension("open"))
}

fn names(dir: &TempDir) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn check(archive: &Archive) {
    assert_eq!(archive.about(), &about());
    assert_eq!(archive.accounts().unwrap(), [account(1, "ana@example.com")]);
    assert_eq!(
        archive.settings().unwrap(),
        [("appearance/mode".into(), json!("dark"))]
    );
    assert_eq!(archive.themes().unwrap(), [("mine".into(), "{}".into())]);
    let folders = archive.folders().unwrap();
    assert_eq!(folders[0].role, Some(FolderRole::Inbox));
    assert_eq!(
        (folders[1].name.as_str(), folders[1].role),
        ("Travel", None)
    );
    assert_eq!(archive.mail_size(1).unwrap(), (1, RAW.len() as u64));
    let list = archive.messages(1, 0, 10).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].folders, [1, 2]);
    assert!(list[0].seen && !list[0].starred && list[0].answered);
    assert_eq!(archive.message(list[0].id).unwrap(), RAW);
    assert!(archive.messages(1, list[0].id, 10).unwrap().is_empty());
    assert_eq!(archive.event_count(1).unwrap(), 1);
    assert_eq!(archive.events(1, 0, 10).unwrap()[0].ics, EVENT);
}

#[test]
fn a_file_gives_back_what_went_in_and_leaves_nothing_beside_it() {
    let dir = TempDir::new().unwrap();
    let path = made(&dir, None);
    assert!(!is_locked(&path).unwrap());
    let archive = open(&path, None).unwrap();
    check(&archive);
    assert!(archive.sign_ins().unwrap().is_empty());
    drop(archive);
    assert_eq!(names(&dir), ["Hyperbox.hyperbox"]);
}

#[test]
fn a_locked_file_needs_its_password_and_shows_nothing_without_it() {
    let dir = TempDir::new().unwrap();
    let path = made(&dir, Some("correct horse"));
    let bytes = std::fs::read(&path).unwrap();
    for clear in [&b"example.com"[..], b"sesame", b"SQLite", b"Hello"] {
        assert!(!bytes.windows(clear.len()).any(|w| w == clear));
    }
    assert!(is_locked(&path).unwrap());
    assert_eq!(open(&path, None).err(), Some(OpenError::Locked));
    assert_eq!(open(&path, Some("")).err(), Some(OpenError::Locked));
    assert_eq!(
        open(&path, Some("wrong")).err(),
        Some(OpenError::WrongPassword)
    );
    let archive = open(&path, Some("correct horse")).unwrap();
    check(&archive);
    assert_eq!(archive.sign_ins().unwrap(), [sign_in()]);
    // The copy without the lock never has the sign-ins in clear.
    let copy = std::fs::read(path.with_extension("open")).unwrap();
    assert!(!copy.windows(6).any(|w| w == b"sesame"));
    drop(archive);
    assert_eq!(names(&dir), ["Hyperbox.hyperbox"]);
}

#[test]
fn sign_ins_never_go_in_a_file_without_a_password() {
    let dir = TempDir::new().unwrap();
    for none in [None, Some("")] {
        let w = writer(&dir, none);
        assert_eq!(w.sign_ins(&[sign_in()]), Err(Error::NotLocked));
    }
    assert!(!format!("{:?}", sign_in()).contains("sesame"));
}

#[test]
fn a_stopped_export_keeps_the_old_file_and_removes_only_its_own() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("Hyperbox.hyperbox");
    std::fs::write(&path, "the last export").unwrap();
    for password in [None, Some("p")] {
        let w = writer(&dir, password);
        assert!(w.finish(&path, &|| false).is_err());
        drop(w);
        assert_eq!(std::fs::read(&path).unwrap(), b"the last export");
        assert_eq!(names(&dir), ["Hyperbox.hyperbox"]);
    }
}

#[test]
fn a_writer_makes_the_file_again_with_more_rows() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("Hyperbox.hyperbox");
    let w = writer(&dir, None);
    w.finish(&path, &|| true).unwrap();
    assert!(w.also_in(1, "id:a@example.com", &[]).unwrap());
    assert!(!w.also_in(1, "id:b@example.com", &[]).unwrap());
    w.message(&message("id:b@example.com", &[1]), RAW).unwrap();
    w.finish(&path, &|| true).unwrap();
    assert_eq!(open(&path, None).unwrap().mail_size(1).unwrap().0, 2);
}

/// The file after `sql` ran on it.
fn changed(sql: &str) -> std::result::Result<Archive, OpenError> {
    let dir = TempDir::new().unwrap();
    let path = made(&dir, None);
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(sql).unwrap();
    drop(conn);
    open(&path, None)
}

#[test]
fn a_later_hyperbox_can_add_to_the_file() {
    let archive = changed(
        "CREATE TABLE notes (id INTEGER PRIMARY KEY, text TEXT);
         ALTER TABLE accounts ADD COLUMN pronouns TEXT;
         UPDATE folders SET role = 'Snoozed' WHERE id = 2;
         UPDATE about SET value = '[\"accounts\",\"mail\",\"notes\"]' WHERE name = 'parts';",
    )
    .unwrap();
    check(&archive);
}

#[test]
fn a_file_of_a_later_format_asks_for_an_update() {
    assert_eq!(
        changed("PRAGMA user_version = 2").err(),
        Some(OpenError::Newer)
    );
}

#[test]
fn a_file_with_code_or_wrong_rows_is_refused() {
    for sql in [
        "CREATE TRIGGER t AFTER INSERT ON settings BEGIN DELETE FROM settings; END",
        "CREATE VIEW v AS SELECT 1",
        "CREATE VIRTUAL TABLE v USING fts5(x)",
        "CREATE TABLE t (a, b GENERATED ALWAYS AS (a + 1))",
        "CREATE TABLE t (a CHECK (length(a) > 1))",
        "CREATE INDEX i ON settings (lower(name)) WHERE name > 'a'",
        "DROP TABLE accounts",
        "DROP TABLE about",
        "PRAGMA application_id = 7",
        "PRAGMA user_version = 0",
        "PRAGMA journal_mode = WAL",
        "UPDATE accounts SET mail = 'no'",
        "UPDATE accounts SET tone = 'x'",
        "UPDATE accounts SET tone = 4000",
        "UPDATE about SET value = 'soon' WHERE name = 'exported_at'",
    ] {
        assert_eq!(changed(sql).err(), Some(OpenError::Damaged), "{sql}");
    }
}

#[test]
fn a_message_that_unpacks_without_end_stops() {
    use std::io::Write;
    let mut packed = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    let block = vec![0u8; 1024 * 1024];
    for _ in 0..=(MAX_MESSAGE / block.len() as u64) {
        packed.write_all(&block).unwrap();
    }
    assert!(matches!(
        unpack(&packed.finish().unwrap()),
        Err(Error::Damaged(_))
    ));
    assert!(unpack(b"not zlib").is_err());
}

/// Reads everything: no file may panic.
fn read_all(archive: &Archive) {
    let _ = archive.settings();
    let _ = archive.themes();
    let _ = archive.sign_ins();
    for account in archive.accounts().unwrap_or_default() {
        let _ = archive.mail_size(account.key);
        let _ = archive.events(account.key, 0, 100);
        for m in archive.messages(account.key, 0, 100).unwrap_or_default() {
            let _ = archive.message(m.id);
        }
    }
}

#[test]
fn changed_and_cut_files_never_panic() {
    let dir = TempDir::new().unwrap();
    let path = made(&dir, None);
    let good = std::fs::read(&path).unwrap();
    let bad = dir.path().join("bad.hyperbox");
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut random = move |below: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % below as u64) as usize
    };
    for round in 0..600 {
        let mut bytes = good.clone();
        if round % 4 == 0 {
            bytes.truncate(random(good.len()));
        } else {
            for _ in 0..=random(12) {
                let at = random(bytes.len());
                bytes[at] = random(256) as u8;
            }
        }
        std::fs::write(&bad, &bytes).unwrap();
        if let Ok(archive) = open(&bad, None) {
            read_all(&archive);
        }
    }
}

#[test]
fn a_changed_or_cut_locked_file_is_damaged() {
    let dir = TempDir::new().unwrap();
    let path = made(&dir, Some("p"));
    let good = std::fs::read(&path).unwrap();
    let mut flipped = good.clone();
    let last = flipped.len() - 40;
    flipped[last] ^= 1;
    for bytes in [&good[..good.len() - 100], &good[..60], &flipped] {
        std::fs::write(&path, bytes).unwrap();
        assert_eq!(open(&path, Some("p")).err(), Some(OpenError::Damaged));
    }
    assert_eq!(names(&dir), ["Hyperbox.hyperbox"]);
}

#[test]
fn other_files_are_not_hyperbox_files() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("x.hyperbox");
    for bytes in [&b""[..], b"PK\x03\x04", b"SQLite format 3\0"] {
        std::fs::write(&path, bytes).unwrap();
        assert_eq!(open(&path, None).err(), Some(OpenError::Damaged));
    }
    std::fs::remove_file(&path).unwrap();
    assert!(matches!(open(&path, None).err(), Some(OpenError::Io(_))));
}

/// A file that the first release of the format wrote: every later Hyperbox reads it.
/// `HYPERBOX_BLESS=1` writes it, for a new format version only.
#[test]
fn the_first_format_still_reads() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/file/v1.hyperbox");
    let dir = TempDir::new().unwrap();
    if std::env::var_os("HYPERBOX_BLESS").is_some() {
        std::fs::create_dir_all(fixture.parent().unwrap()).unwrap();
        std::fs::copy(made(&dir, None), &fixture).unwrap();
    }
    let path = dir.path().join("v1.hyperbox");
    std::fs::copy(&fixture, &path).unwrap();
    check(&open(&path, None).unwrap());
}

#[test]
fn a_message_key_reads_the_same_from_the_message_and_from_its_headers() {
    let key = |raw: &str| message_key(raw.as_bytes());
    assert_eq!(
        key("Message-ID: <a@example.com>\r\n\r\nHi"),
        "id:a@example.com"
    );
    // No Message-ID: the header fields, however the server folds them, and not the body.
    let whole = key(
        "Date: Mon, 1 Jan 2024 10:00:00 +0000\r\nFrom: Ana <a@example.com>\r\nSubject: One\r\n two\r\n\r\nHi",
    );
    let listed = key(
        "Subject: One  two\r\nFrom: Ana <a@example.com>\r\nDate: Mon, 1 Jan 2024 10:00:00 +0000\r\n\r\n",
    );
    assert!(whole.starts_with("sha:"));
    assert_eq!(whole, listed);
    // Nothing to tell it by but its bytes.
    assert!(key("X-A: 1\r\n\r\nHi").starts_with("raw:"));
}
