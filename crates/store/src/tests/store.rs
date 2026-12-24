//! Every `Store` method.

use hyperbox_core::contract::Error;
use hyperbox_core::contract::model::{Flags, FolderRole, MessageBody};
use hyperbox_core::contract::query::{self, Query};
use hyperbox_core::contract::source::SyncCursor;

use super::*;
use crate::{messages, schema};

fn not_found<T: std::fmt::Debug>(r: hyperbox_core::contract::Result<T>) -> bool {
    matches!(r, Err(Error::NotFound(_)))
}

#[test]
fn a_new_database_has_the_newest_schema() {
    let store = SqliteStore::in_memory().unwrap();
    assert_eq!(schema::version(&store.conn).unwrap(), schema::VERSION);
}

#[test]
fn a_file_database_keeps_its_data() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mail.db");
    let id = {
        let mut store = SqliteStore::open(&path).unwrap();
        store.add_account(&gmail_account(2)).unwrap()
    };
    let store = SqliteStore::open(&path).unwrap();
    assert_eq!(store.accounts().unwrap()[0].id, id);
    let mode: String = store
        .conn
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
}

/// The app writes the file on two connections: the engine's and the calendar's. A write that
/// starts with a read waits for the other connection too, and does not fail.
#[test]
fn a_write_waits_for_the_other_writer() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mail.db");
    let mut mail = SqliteStore::open(&path).unwrap();
    let id = mail.add_account(&imap_account(1)).unwrap();
    let second = mail.add_account(&imap_account(2)).unwrap();
    let mut other = SqliteStore::open(&path).unwrap();
    let folders = [folder("INBOX", "Inbox", Some(FolderRole::Inbox))];
    std::thread::scope(|threads| {
        threads.spawn(|| {
            for n in 0..400 {
                mail.set_folders(id, &folders)
                    .unwrap_or_else(|e| panic!("mail write {n}: {e}"));
            }
        });
        threads.spawn(|| {
            for n in 0..400 {
                other
                    .set_folders(second, &folders)
                    .unwrap_or_else(|e| panic!("other write {n}: {e}"));
            }
        });
    });
}

/// The bytes this connection's page cache holds now.
fn cache_used(store: &SqliteStore) -> i64 {
    let (mut now, mut high) = (0, 0);
    // SAFETY: the handle is the store's open connection, used on this thread only.
    let rc = unsafe {
        rusqlite::ffi::sqlite3_db_status(
            store.conn.handle(),
            rusqlite::ffi::SQLITE_DBSTATUS_CACHE_USED,
            &mut now,
            &mut high,
            0,
        )
    };
    assert_eq!(rc, rusqlite::ffi::SQLITE_OK);
    i64::from(now)
}

#[test]
fn a_connection_with_its_own_cache_keeps_to_it() {
    // SQLite (with memory management, as rusqlite bundles it) sizes one page cache for all the
    // connections of a process by the sum of their budgets: the check runs alone, in a process
    // of its own (this test binary again, with only this test).
    const ALONE: &str = "HYPERBOX_STORE_CACHE_ALONE";
    if std::env::var_os(ALONE).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::store::a_connection_with_its_own_cache_keeps_to_it",
            ])
            .env(ALONE, "1")
            .status()
            .unwrap();
        assert!(status.success(), "the check alone failed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mail.db");
    {
        let writer = SqliteStore::open(&path).unwrap();
        assert_eq!(writer.cache_kib().unwrap(), crate::CACHE_KIB);
        writer
            .conn
            .execute_batch(
                "CREATE TABLE big (b BLOB); WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL \
                 SELECT i + 1 FROM n WHERE i < 32000) INSERT INTO big SELECT randomblob(200) FROM n;",
            )
            .unwrap();
    }
    // 6.4 MB of table pages through a connection with a 512 KiB cache: it drops the least
    // recently used pages as it reads.
    let reader = SqliteStore::open_with_cache(&path, 512).unwrap();
    assert_eq!(reader.cache_kib().unwrap(), 512);
    let read: i64 = reader
        .conn
        .query_row("SELECT sum(length(b)) FROM big", [], |r| r.get(0))
        .unwrap();
    assert_eq!(read, 32000 * 200);
    let used = cache_used(&reader);
    assert!(
        used <= 640 * 1024,
        "the cache holds {used} bytes, over 512 KiB"
    );
}

#[test]
fn connections_that_open_together_migrate_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mail.db");
    let barrier = std::sync::Barrier::new(8);
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                barrier.wait();
                let store = SqliteStore::open(&path).unwrap();
                assert_eq!(schema::version(&store.conn).unwrap(), schema::VERSION);
            });
        }
    });
}

#[test]
fn a_database_from_a_newer_hyperbox_does_not_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mail.db");
    drop(SqliteStore::open(&path).unwrap());
    rusqlite::Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", schema::VERSION + 1)
        .unwrap();
    assert!(matches!(
        SqliteStore::open(&path),
        Err(Error::Storage(m)) if m.contains("newer")
    ));
}

#[test]
fn accounts_are_saved_and_listed() {
    let mut store = SqliteStore::in_memory().unwrap();
    let gmail = gmail_account(1);
    let imap = imap_account(4);
    let a = store.add_account(&gmail).unwrap();
    let b = store.add_account(&imap).unwrap();
    assert_ne!(a, b);
    assert_eq!(
        store.accounts().unwrap(),
        vec![Account { id: a, ..gmail }, Account { id: b, ..imap }]
    );
}

#[test]
fn an_update_changes_the_name_mark_and_settings_only() {
    let mut store = SqliteStore::in_memory().unwrap();
    let id = store.add_account(&imap_account(1)).unwrap();
    let other = store.add_account(&gmail_account(2)).unwrap();
    let saved = store.accounts().unwrap();
    let changed = Account {
        address: "changed@example.com".into(),
        name: "Work".into(),
        tone: 7,
        settings: serde_json::json!({ "sync_days": 30 }),
        ..saved[0].clone()
    };

    store.update_account(&changed).unwrap();

    let after = store.accounts().unwrap();
    assert_eq!(
        after[0],
        Account {
            address: saved[0].address.clone(),
            ..changed
        }
    );
    assert_eq!(after[1], saved[1]);
    assert_eq!(after[1].id, other);
    let gone = Account {
        id: AccountId(id.0 + 100),
        ..after[0].clone()
    };
    assert!(not_found(store.update_account(&gone)));
    assert!(not_found(store.update_accounts(&[saved[0].clone(), gone])));
    assert_eq!(
        store.accounts().unwrap(),
        after,
        "a failed batch saves nothing"
    );
}

#[test]
fn removing_an_account_removes_its_mail() {
    let mut f = fixture();
    let other = f.store.add_account(&imap_account(2)).unwrap();
    let mut mine = message(f.account, "a");
    mine.folders = vec![f.inbox];
    f.add_with(&mine, "flight");
    f.add_with(&message(other, "b"), "flight");
    f.store
        .set_cursor(f.account, &SyncCursor("c".into()))
        .unwrap();

    f.store.remove_account(f.account).unwrap();

    assert_eq!(f.store.accounts().unwrap().len(), 1);
    assert!(f.store.folders(f.account).unwrap().is_empty());
    let rows = f.rows(&query::parse("flight").unwrap());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].account, other);
    let count = |table: &str| -> i64 {
        f.store
            .conn
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(count("messages"), 1);
    assert_eq!(count("threads"), 1);
    assert_eq!(count("bodies"), 1);
    assert_eq!(count("message_refs"), 0);
    assert_eq!(count("message_folders"), 0);
    assert!(not_found(f.store.remove_account(f.account)));
}

#[test]
fn set_folders_adds_updates_and_removes() {
    let mut f = fixture();
    let mut m = message(f.account, "a");
    m.folders = vec![f.inbox, f.travel];
    f.add(&m);

    let saved = f
        .store
        .set_folders(
            f.account,
            &[
                folder("Travel", "Trips", None),
                folder("INBOX", "Inbox", Some(FolderRole::Inbox)),
                folder("Receipts", "Receipts", None),
            ],
        )
        .unwrap();

    // Same remote_id, same id; the new name; returned in the order given.
    assert_eq!(saved[0].id, f.travel);
    assert_eq!(saved[0].name, "Trips");
    assert_eq!(saved[1].id, f.inbox);
    assert_eq!(saved[2].remote_id, "Receipts");
    assert!(saved.iter().all(|s| s.account == f.account));
    let mut listed = f.store.folders(f.account).unwrap();
    listed.sort_by_key(|x| x.id);
    let mut expected = saved.clone();
    expected.sort_by_key(|x| x.id);
    assert_eq!(listed, expected);
    // Archive is gone, and so is the Message's place in it.
    assert!(listed.iter().all(|x| x.id != f.archive));
    let (meta, _) = &f.store.thread(f.thread_of("a")).unwrap()[0];
    assert_eq!(meta.folders, vec![f.inbox, f.travel]);
    assert!(not_found(f.store.set_folders(AccountId(99), &[])));
}

/// Schema 26 (contract v18) adds `list_post` to a store that has mail: each Message stays and
/// has none, and a Message saved after the step keeps its list address.
#[test]
fn step_26_adds_the_list_address_and_keeps_every_message() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mail.sqlite");
    let (account, old) = {
        let mut store = SqliteStore::open(&path).unwrap();
        let account = store.add_account(&imap_account(1)).unwrap();
        let old = store
            .upsert_message(&message(account, "old"), &MessageBody::default())
            .unwrap();
        (account, old)
    };
    // The schema 25 table: as this build's without the new column.
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("ALTER TABLE messages DROP COLUMN list_post; PRAGMA user_version = 25;")
        .unwrap();
    drop(conn);

    let mut store = SqliteStore::open(&path).unwrap();
    assert_eq!(schema::version(&store.conn).unwrap(), schema::VERSION);
    let (_, meta, _) = store.message(old).unwrap();
    assert_eq!(
        meta,
        MessageMeta {
            id: old,
            ..message(account, "old")
        }
    );
    let mut post = message(account, "post");
    post.list_post = Some("team@lists.example.org".into());
    let id = store
        .upsert_message(&post, &MessageBody::default())
        .unwrap();
    assert_eq!(
        store.message(id).unwrap().1.list_post.as_deref(),
        Some("team@lists.example.org")
    );
}

#[test]
fn a_message_reads_back_as_saved() {
    let mut f = fixture();
    let mut meta = reply(f.account, "b", "a");
    meta.references = vec![mid("root"), mid("a")];
    meta.cc = vec![person("Ana", "ana@example.net")];
    meta.bcc = vec![person("Omar", "omar@example.org")];
    meta.reply_to = vec![
        person("Trips list", "trips@lists.example.com"),
        person("Ana", "ana@example.net"),
    ];
    meta.flags = Flags {
        seen: true,
        starred: true,
        answered: true,
        draft: false,
    };
    meta.folders = vec![f.inbox, f.travel];
    meta.attachments = vec![attachment(false), attachment(true)];
    meta.automated = true;
    meta.list_post = Some("trips@lists.example.com".into());
    meta.provider_thread = None;
    let body = MessageBody {
        text: Some("plain".into()),
        html: Some("<p>html</p>".into()),
        missing: false,
    };
    let id = f.store.upsert_message(&meta, &body).unwrap();

    let thread = f.store.thread(f.thread_of("b")).unwrap();
    assert_eq!(
        thread,
        vec![(MessageMeta { id, ..meta.clone() }, body.clone())]
    );
    assert_eq!(
        f.store.message(id).unwrap(),
        (f.thread_of("b"), MessageMeta { id, ..meta }, body)
    );
}

#[test]
fn remote_ids_lists_one_account_only() {
    let mut f = fixture();
    f.store
        .upsert_message(&reply(f.account, "x", "a"), &MessageBody::default())
        .unwrap();
    f.store
        .upsert_message(&reply(f.account, "y", "x"), &MessageBody::default())
        .unwrap();
    let mut ids = f.store.remote_ids(f.account).unwrap();
    ids.sort();
    assert!(ids.contains(&"x".to_string()) && ids.contains(&"y".to_string()));
    assert!(f.store.remote_ids(AccountId(999)).unwrap().is_empty());
}

#[test]
fn a_renamed_message_keeps_its_place() {
    let mut f = fixture();
    let id = f
        .store
        .upsert_message(&reply(f.account, "old", "a"), &MessageBody::default())
        .unwrap();
    f.store.rename_message(f.account, "old", "new").unwrap();
    assert_eq!(f.store.message(id).unwrap().1.remote_id, "new");
    assert!(not_found(f.store.rename_message(f.account, "old", "x")));
}

#[test]
fn a_rename_onto_a_synced_copy_keeps_one_message() {
    let mut f = fixture();
    let old = f
        .store
        .upsert_message(&reply(f.account, "old", "a"), &MessageBody::default())
        .unwrap();
    let new = f
        .store
        .upsert_message(&reply(f.account, "new", "a"), &MessageBody::default())
        .unwrap();
    f.store.rename_message(f.account, "old", "new").unwrap();
    assert!(not_found(f.store.message(old)));
    assert_eq!(f.store.message(new).unwrap().1.remote_id, "new");
}

#[test]
fn renaming_onto_a_header_keeps_the_cached_body_and_files() {
    let mut f = fixture();
    let mut src = reply(f.account, "old", "a");
    src.attachments = vec![attachment(false)];
    let body = MessageBody {
        text: Some("Cached before the move".into()),
        html: Some("<p>Cached before the move</p>".into()),
        missing: false,
    };
    f.store.upsert_message(&src, &body).unwrap();
    let mut dst = reply(f.account, "new", "a");
    dst.flags.seen = true;
    dst.folders = vec![f.archive];
    let new_id = f
        .store
        .upsert_message(
            &dst,
            &MessageBody {
                missing: true,
                ..Default::default()
            },
        )
        .unwrap();
    f.store.rename_message(f.account, "old", "new").unwrap();
    let (_, meta, saved) = f.store.message(new_id).unwrap();
    assert_eq!(saved, body);
    assert_eq!(meta.attachments, src.attachments);
    assert_eq!(meta.flags, dst.flags);
    assert_eq!(meta.folders, dst.folders);
}

/// The app and the sync engine hold ids: a deleted Message's id must never name another one.
#[test]
fn ids_are_never_reused() {
    let mut f = fixture();
    let first = f
        .store
        .upsert_message(&reply(f.account, "x", "a"), &MessageBody::default())
        .unwrap();
    f.store.delete_message(f.account, "x").unwrap();
    let second = f
        .store
        .upsert_message(&reply(f.account, "y", "a"), &MessageBody::default())
        .unwrap();
    assert!(second.0 > first.0, "{second:?} after {first:?}");
}

#[test]
fn an_unknown_message_is_not_found() {
    let f = fixture();
    assert!(not_found(f.store.message(MessageId(999))));
}

#[test]
fn upsert_replaces_by_remote_id() {
    let mut f = fixture();
    let first = f.add_with(&message(f.account, "a"), "volcano");
    let mut changed = message(f.account, "a");
    changed.subject = "New subject".into();
    changed.folders = vec![f.archive];
    let again = f.add_with(&changed, "glacier");

    assert_eq!(first, again);
    let thread = f.store.thread(f.thread_of("a")).unwrap();
    assert_eq!(thread.len(), 1);
    assert_eq!(thread[0].0.subject, "New subject");
    assert_eq!(thread[0].0.folders, vec![f.archive]);
    assert!(f.rows(&query::parse("volcano").unwrap()).is_empty());
    assert_eq!(f.rows(&query::parse("glacier").unwrap()).len(), 1);
    assert!(f.rows(&Query::unified_inbox()).is_empty());
    assert_eq!(f.thread_count(), 1);
}

#[test]
fn the_same_remote_id_in_two_accounts_is_two_messages() {
    let mut f = fixture();
    let other = f.store.add_account(&imap_account(2)).unwrap();
    let a = f.add(&message(f.account, "x"));
    let b = f.add(&message(other, "x"));
    assert_ne!(a, b);
    assert_eq!(f.rows(&Query::default()).len(), 2);
}

#[test]
fn upsert_messages_saves_a_batch_in_order() {
    let mut f = fixture();
    let batch: Vec<_> = ["c", "a", "b"]
        .iter()
        .map(|id| (reply(f.account, id, "root"), text(&format!("word{id}"))))
        .collect();
    let ids = f.store.upsert_messages(&batch).unwrap();
    for (id, (meta, _)) in ids.iter().zip(&batch) {
        let (saved, _) = f
            .store
            .thread(f.thread_of(&meta.remote_id))
            .unwrap()
            .into_iter()
            .find(|(m, _)| m.remote_id == meta.remote_id)
            .unwrap();
        assert_eq!(saved.id, *id);
    }
    assert_eq!(f.rows(&query::parse("worda").unwrap()).len(), 1);
    assert_eq!(f.store.upsert_messages(&[]).unwrap(), Vec::new());
}

#[test]
fn upsert_messages_saves_all_or_none() {
    let mut f = fixture();
    f.add(&message(f.account, "kept"));
    let batch = vec![
        (message(f.account, "a"), text("")),
        (message(f.account, "kept"), text("changed")),
        (message(AccountId(99), "b"), text("")),
    ];
    assert!(not_found(f.store.upsert_messages(&batch)));
    let rows = f.rows(&Query::default());
    assert_eq!(rows.len(), 1);
    assert!(f.rows(&query::parse("changed").unwrap()).is_empty());
    assert_eq!(f.thread_count(), 1);
}

#[test]
fn upsert_needs_a_known_account() {
    let mut f = fixture();
    let r = f
        .store
        .upsert_message(&message(AccountId(99), "a"), &text(""));
    assert!(not_found(r));
}

#[test]
fn set_flags_updates_the_message_and_its_thread() {
    let mut f = fixture();
    f.add(&message(f.account, "a"));
    let flags = Flags {
        seen: true,
        starred: true,
        answered: true,
        draft: true,
    };
    f.store.set_flags(f.account, "a", flags).unwrap();
    let thread = f.store.thread(f.thread_of("a")).unwrap();
    assert_eq!(thread[0].0.flags, flags);
    let row = &f.rows(&Query::default())[0];
    assert!(!row.unread);
    assert!(row.starred);

    f.store.set_flags(f.account, "a", Flags::default()).unwrap();
    let row = &f.rows(&Query::default())[0];
    assert!(row.unread);
    assert!(!row.starred);
    assert!(not_found(f.store.set_flags(f.account, "nope", flags)));
}

fn answered(f: &Fixture, account: AccountId, remote_id: &str) -> bool {
    let (_, thread) = messages::find(&f.store.conn, account, remote_id)
        .unwrap()
        .unwrap();
    let messages = f.store.thread(thread).unwrap();
    messages
        .iter()
        .find(|(m, _)| m.remote_id == remote_id)
        .unwrap()
        .0
        .flags
        .answered
}

/// The Gmail API and Graph report no answered state: the store keeps the local one.
#[test]
fn a_gmail_or_graph_account_keeps_the_answered_flag() {
    let mut f = fixture();
    let graph = Account {
        profile: ProfileId::Microsoft,
        mail: ServiceConfig::new(
            MailBackend::Graph,
            CredentialRef::OAuth {
                grant: GrantId::Mail,
            },
        ),
        ..gmail_account(3)
    };
    for (n, account) in [gmail_account(2), graph].iter().enumerate() {
        let id = f.store.add_account(account).unwrap();
        let remote = format!("r{n}");
        let mut m = message(id, &remote);
        f.add(&m);
        assert!(!answered(&f, id, &remote));

        // A reply was sent: the engine sets answered locally.
        let set = Flags {
            answered: true,
            ..Flags::default()
        };
        f.store.set_flags(id, &remote, set).unwrap();
        assert!(answered(&f, id, &remote));
        // The source reports false: the store keeps true, from set_flags and from upsert.
        f.store.set_flags(id, &remote, Flags::default()).unwrap();
        assert!(answered(&f, id, &remote), "{:?}", account.mail.backend);
        m.flags.seen = true;
        f.add(&m);
        assert!(answered(&f, id, &remote), "{:?}", account.mail.backend);
        f.store.upsert_messages(&[(m, text(""))]).unwrap();
        assert!(answered(&f, id, &remote), "{:?}", account.mail.backend);
    }
}

#[test]
fn an_imap_account_takes_the_answered_flag_from_the_server() {
    let mut f = fixture();
    let mut m = message(f.account, "i");
    m.flags.answered = true;
    f.add(&m);
    assert!(answered(&f, f.account, "i"));
    m.flags.answered = false;
    f.add(&m);
    assert!(!answered(&f, f.account, "i"));
    let set = Flags {
        answered: true,
        ..Flags::default()
    };
    f.store.set_flags(f.account, "i", set).unwrap();
    f.store.set_flags(f.account, "i", Flags::default()).unwrap();
    assert!(!answered(&f, f.account, "i"));
}

#[test]
fn set_message_folders_moves_the_message() {
    let mut f = fixture();
    let mut m = message(f.account, "a");
    m.folders = vec![f.inbox];
    f.add(&m);
    assert_eq!(f.rows(&Query::unified_inbox()).len(), 1);

    f.store
        .set_message_folders(f.account, "a", &[f.archive, f.travel])
        .unwrap();
    assert!(f.rows(&Query::unified_inbox()).is_empty());
    assert_eq!(f.rows(&query::parse("in:archive").unwrap()).len(), 1);
    let thread = f.store.thread(f.thread_of("a")).unwrap();
    assert_eq!(thread[0].0.folders, vec![f.archive, f.travel]);
    assert!(not_found(f.store.set_message_folders(
        f.account,
        "nope",
        &[]
    )));
}

#[test]
fn thread_gives_each_message_its_own_folders() {
    let mut f = fixture();
    let lists = [vec![f.travel, f.inbox], Vec::new(), vec![f.archive]];
    for (i, folders) in lists.iter().enumerate() {
        let mut m = reply(f.account, &format!("m{i}"), "root");
        m.date = i as i64;
        m.folders = folders.clone();
        f.add(&m);
    }
    let got: Vec<Vec<FolderId>> = f
        .store
        .thread(f.thread_of("m0"))
        .unwrap()
        .into_iter()
        .map(|(m, _)| m.folders)
        .collect();
    assert_eq!(got, [vec![f.inbox, f.travel], Vec::new(), vec![f.archive]]);
}

#[test]
fn a_message_takes_only_folders_of_its_account() {
    let mut f = fixture();
    let other = f.store.add_account(&imap_account(2)).unwrap();
    let foreign = f
        .store
        .set_folders(other, &[folder("INBOX", "Inbox", Some(FolderRole::Inbox))])
        .unwrap()[0]
        .id;
    for bad in [foreign, FolderId(999)] {
        let mut m = message(f.account, "new");
        m.folders = vec![f.inbox, bad];
        assert!(not_found(f.store.upsert_message(&m, &text(""))), "{bad:?}");
    }
    assert!(f.rows(&Query::default()).is_empty());
    assert_eq!(f.thread_count(), 0);

    let mut m = message(f.account, "a");
    m.folders = vec![f.inbox];
    f.add(&m);
    for bad in [foreign, FolderId(999)] {
        let r = f
            .store
            .set_message_folders(f.account, "a", &[f.archive, bad]);
        assert!(not_found(r), "{bad:?}");
    }
    let (meta, _) = &f.store.thread(f.thread_of("a")).unwrap()[0];
    assert_eq!(meta.folders, vec![f.inbox]);
}

#[test]
fn delete_message_updates_or_removes_its_thread() {
    let mut f = fixture();
    let mut a = message(f.account, "a");
    a.date = 100;
    f.add_with(&a, "volcano");
    let mut b = reply(f.account, "b", "a");
    b.date = 200;
    f.add_with(&b, "glacier");
    let thread = f.thread_of("a");

    f.store.delete_message(f.account, "b").unwrap();
    let row = &f.rows(&Query::default())[0];
    assert_eq!((row.id, row.count, row.date), (thread, 1, 100));
    assert!(f.rows(&query::parse("glacier").unwrap()).is_empty());

    f.store.delete_message(f.account, "a").unwrap();
    assert!(f.rows(&Query::default()).is_empty());
    assert!(not_found(f.store.thread(thread)));
    assert!(f.rows(&query::parse("volcano").unwrap()).is_empty());
    assert_eq!(f.thread_count(), 0);
    assert!(not_found(f.store.delete_message(f.account, "a")));
}

#[test]
fn thread_lists_messages_oldest_first() {
    let mut f = fixture();
    for (id, date) in [("c", 300), ("a", 100), ("b", 200)] {
        let mut m = message(f.account, id);
        m.references = vec![mid("root")];
        m.date = date;
        f.add(&m);
    }
    let thread = f.store.thread(f.thread_of("a")).unwrap();
    let order: Vec<_> = thread.iter().map(|(m, _)| m.remote_id.as_str()).collect();
    assert_eq!(order, ["a", "b", "c"]);
    assert!(not_found(f.store.thread(ThreadId(999))));
}

/// A Thread of three Messages (dates 100, 300, 200), saved newest first. `edit` changes each
/// Message by its index before it is saved.
fn row_of(edit: impl Fn(usize, &mut MessageMeta)) -> ThreadRow {
    let mut f = fixture();
    let mut messages: Vec<MessageMeta> = ["a", "b", "c"]
        .iter()
        .zip([100, 300, 200])
        .enumerate()
        .map(|(i, (id, date))| {
            let mut m = match i {
                0 => message(f.account, id),
                _ => reply(f.account, id, "a"),
            };
            m.date = date;
            m.flags.seen = true;
            edit(i, &mut m);
            m
        })
        .collect();
    messages.sort_by_key(|m| std::cmp::Reverse(m.date));
    for m in &messages {
        f.add(m);
    }
    let rows = f.rows(&Query::default());
    assert_eq!(rows.len(), 1);
    rows.into_iter().next().unwrap()
}

#[test]
fn a_thread_row_has_the_oldest_subject() {
    let row = row_of(|i, m| m.subject = ["Trip", "Re: Trip", "Re: Re: Trip"][i].into());
    assert_eq!(row.subject, "Trip");
}

#[test]
fn a_thread_row_has_the_newest_date_and_snippet() {
    let row = row_of(|i, m| m.snippet = format!("snippet {i}"));
    assert_eq!(
        (row.date, row.snippet.as_str(), row.count),
        (300, "snippet 1", 3)
    );
}

#[test]
fn a_thread_row_lists_senders_newest_first_once() {
    let lina = person("Lina", "lina@example.com");
    let sam = person("Sam", "sam@example.org");
    let row = row_of(|i, m| {
        m.from = match i {
            0 => lina.clone(),
            1 => sam.clone(),
            _ => person("LINA", "Lina@Example.com"),
        }
    });
    assert_eq!(row.senders, vec![sam, person("LINA", "Lina@Example.com")]);
}

#[test]
fn a_thread_row_is_unread_when_any_message_is() {
    assert!(!row_of(|_, _| {}).unread);
    assert!(row_of(|i, m| m.flags.seen = i != 2).unread);
}

#[test]
fn a_thread_row_is_starred_when_any_message_is() {
    assert!(!row_of(|_, _| {}).starred);
    assert!(row_of(|i, m| m.flags.starred = i == 0).starred);
}

#[test]
fn a_thread_row_is_automated_only_when_every_message_is() {
    assert!(row_of(|_, m| m.automated = true).automated);
    assert!(!row_of(|i, m| m.automated = i != 1).automated);
}

#[test]
fn a_thread_row_counts_attachments_that_are_not_inline() {
    assert!(!row_of(|_, m| m.attachments = vec![attachment(true)]).has_attachments);
    let row = row_of(|i, m| m.attachments = vec![attachment(i != 2)]);
    assert!(row.has_attachments);
}

#[test]
fn a_thread_row_follows_deletes() {
    let mut f = fixture();
    let mut a = message(f.account, "a");
    a.automated = true;
    a.flags.seen = true;
    let mut b = reply(f.account, "b", "a");
    b.flags.starred = true;
    f.add(&a);
    f.add(&b);
    let row = &f.rows(&Query::default())[0];
    assert!(row.unread && row.starred && !row.automated);
    f.store.delete_message(f.account, "b").unwrap();
    let row = &f.rows(&Query::default())[0];
    assert!(!row.unread && !row.starred && row.automated);
}

#[test]
fn cursors_are_kept_per_account() {
    let mut f = fixture();
    let other = f.store.add_account(&gmail_account(2)).unwrap();
    assert_eq!(f.store.cursor(f.account).unwrap(), None);
    f.store
        .set_cursor(f.account, &SyncCursor("h1".into()))
        .unwrap();
    f.store
        .set_cursor(f.account, &SyncCursor("h2".into()))
        .unwrap();
    assert_eq!(
        f.store.cursor(f.account).unwrap(),
        Some(SyncCursor("h2".into()))
    );
    assert_eq!(f.store.cursor(other).unwrap(), None);
    assert!(not_found(f.store.cursor(AccountId(99))));
    assert!(not_found(
        f.store.set_cursor(AccountId(99), &SyncCursor("x".into()))
    ));
}

#[test]
fn notification_mail_only_keeps_unread_inbox_mail_and_marks_automated_mail() {
    let mut f = fixture();
    f.store.add_account(&imap_account(2)).unwrap();
    let folders = f
        .store
        .set_folders(
            f.account,
            &[
                folder("INBOX", "Inbox", Some(FolderRole::Inbox)),
                folder("Spam", "Spam", Some(FolderRole::Spam)),
                folder("Trash", "Trash", Some(FolderRole::Trash)),
            ],
        )
        .unwrap();
    let mut ids = Vec::new();
    for label in [
        "person",
        "read",
        "automated",
        "own",
        "archived",
        "spam",
        "trash",
        "draft",
    ] {
        let mut m = message(f.account, label);
        m.folders.push(folders[0].id);
        match label {
            "read" => m.flags.seen = true,
            "automated" => m.automated = true,
            "own" => m.from.email = "ME2@example.com".into(),
            "archived" => m.folders.clear(),
            "spam" => m.folders.push(folders[1].id),
            "trash" => m.folders.push(folders[2].id),
            "draft" => m.flags.draft = true,
            _ => {}
        }
        ids.push(f.store.upsert_message(&m, &MessageBody::default()).unwrap());
    }
    let result = f.store.notification_mail(f.account, &ids).unwrap();
    let mut kept: Vec<_> = result.iter().map(|r| (r.id, r.automated)).collect();
    kept.sort();
    assert_eq!(kept, [(ids[0], false), (ids[2], true)]);
    for label in ["person", "automated"] {
        f.store
            .set_flags(
                f.account,
                label,
                Flags {
                    seen: true,
                    ..Default::default()
                },
            )
            .unwrap();
    }
    assert!(
        f.store
            .notification_mail(f.account, &ids)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn draft_headers_page_each_message_within_its_account() {
    let mut db = SqliteStore::in_memory().unwrap();
    let mut expected = Vec::new();
    let role = [folder("draft", "Brouillons", Some(FolderRole::Drafts))];
    for n in [1, 2] {
        let account = db.add_account(&imap_account(n)).unwrap();
        let drafts = db.set_folders(account, &role).unwrap()[0].id;
        // Header-only server copies in the same reply thread are separate drafts.
        for mut meta in [message(account, "first"), reply(account, "second", "first")] {
            meta.folders = vec![drafts];
            meta.date = 300;
            let id = db
                .upsert_message(
                    &meta,
                    &MessageBody {
                        missing: true,
                        ..Default::default()
                    },
                )
                .unwrap();
            expected.push((account, id));
        }
        let mut plain = message(account, "undelivered");
        plain.flags.draft = true;
        db.upsert_message(&plain, &text("outside the mailbox"))
            .unwrap();
    }
    let all = db.draft_headers(None, 3).unwrap();
    let ids: Vec<_> = all.iter().map(|d| (d.account, d.id)).collect();
    assert_eq!(
        ids,
        expected.iter().rev().copied().take(3).collect::<Vec<_>>()
    );
    let scoped = db.draft_headers(Some(expected[0].0), 20).unwrap();
    assert_eq!(
        scoped.iter().map(|d| d.id).collect::<Vec<_>>(),
        [expected[1].1, expected[0].1]
    );
    let proof = (expected[0].0, mid("first"), "first".into());
    let imported = (expected[2].0, String::new(), "first".into());
    let counts = db.draft_counts(&[proof, imported]).unwrap();
    assert_eq!(counts, [(expected[0].0, 1), (expected[2].0, 1)]);
    assert_eq!(scoped[0].to, vec![person("Me", "me1@example.com")]);
}
