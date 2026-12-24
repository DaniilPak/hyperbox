//! A server draft of another client, opened in Hyperbox (an import), goes to the Trash once its
//! editor is sent or discarded: it must not come back in Drafts. The worst cases: offline, and a
//! stop between the discard and the Trash job.

use hyperbox_conformance::engine::*;
use hyperbox_conformance::mail::*;
use hyperbox_conformance::store::*;
use hyperbox_core::contract::Error;
use hyperbox_core::contract::model::{AccountId, Address, Draft, Flags, FolderRole};
use hyperbox_core::contract::session::Session;
use hyperbox_core::contract::source::Action;
use hyperbox_sync::{DEFAULT_POLL, DEFAULT_UNDO_WINDOW, EditorDraft, Engine};

const KEY: &str = "44444444-1234-4123-8123-444444444444";

fn folders() -> Vec<hyperbox_core::contract::source::RemoteFolder> {
    let mut all = imap_folders();
    all.push(folder("Drafts", "Drafts", Some(FolderRole::Drafts)));
    all
}

/// Other clients' drafts `m1` and `m3` in Drafts, and an Inbox message `m2`.
fn server() -> std::sync::Arc<Fake> {
    let fake = Fake::new(folders());
    let draft = Flags {
        draft: true,
        seen: true,
        ..Flags::default()
    };
    fake.page(
        vec![
            new(1, &["Drafts"], draft, None),
            inbox(2),
            new(3, &["Drafts"], draft, None),
        ],
        "c1",
        false,
    );
    fake
}

fn editor(account: AccountId, revision: i64) -> EditorDraft {
    EditorDraft {
        key: KEY.into(),
        account,
        revision,
        updated: 100,
        editor: revision.to_string(),
        summary: String::new(),
        content: Draft {
            from: Some(Address {
                name: None,
                email: "author@example.com".into(),
            }),
            to: vec![Address {
                name: None,
                email: "lina@example.com".into(),
            }],
            text: format!("revision {revision}"),
            ..Default::default()
        },
    }
}

fn trashes(fake: &Fake) -> Vec<String> {
    fake.script()
        .applied
        .iter()
        .filter_map(|a| match a {
            Action::Trash { remote_id } => Some(remote_id.clone()),
            _ => None,
        })
        .collect()
}

async fn import(engine: &Engine, account: AccountId) {
    engine
        .import_editor(editor(account, 1), Draft::default(), "m1".into())
        .await
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_discarded_import_trashes_the_other_clients_draft_once() {
    let fake = server();
    let t = setup(imap_account(), fake.clone()).await;
    t.start();
    run_for(1).await;
    import(&t.engine, t.account).await;
    t.engine
        .save_editor(editor(t.account, 2), None)
        .await
        .unwrap();
    run_for(30).await;
    assert!(trashes(&fake).is_empty(), "an open draft stays");

    t.engine.discard_editor(KEY.into(), 3).await.unwrap();
    run_for(120).await;
    assert_eq!(trashes(&fake), ["m1"]);
    // Our own copy of the edit is removed too; the Inbox message is not touched.
    assert_eq!(
        fake.script().mirrored.last().map(|m| m.1.is_none()),
        Some(true)
    );
    assert_eq!(fake.script().applied.len(), 1);
}

/// Undo brings a discarded import back in Hyperbox only: its server draft is on its way to the
/// Trash by then, so removing the account would lose it.
#[tokio::test(start_paused = true)]
async fn an_import_that_undo_brought_back_is_only_on_this_computer() {
    let t = setup(imap_account(), server()).await;
    t.start();
    run_for(1).await;
    import(&t.engine, t.account).await;
    let local_only = || t.engine.local_only_drafts(t.account);
    assert_eq!(local_only().await.unwrap(), 0, "the server has it");
    let undo = t.engine.discard_editor(KEY.into(), 2).await.unwrap();
    t.engine
        .save_editor(editor(t.account, 3), undo)
        .await
        .unwrap();
    assert_eq!(local_only().await.unwrap(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_sent_import_trashes_the_other_clients_draft_after_the_send() {
    let fake = server();
    let t = setup(imap_account(), fake.clone()).await;
    t.start();
    run_for(1).await;
    import(&t.engine, t.account).await;
    t.engine
        .save_editor(editor(t.account, 2), None)
        .await
        .unwrap();
    let draft = editor(t.account, 2).content;
    t.engine
        .send_editor(
            KEY.into(),
            t.account,
            draft,
            None,
            None,
            Default::default(),
            None,
        )
        .await
        .unwrap();
    // In the undo window the draft is not sent, and its source stays.
    run_for(1).await;
    assert!(fake.script().sent.is_empty());
    assert!(trashes(&fake).is_empty());
    run_for(120).await;
    assert_eq!(fake.script().sent.len(), 1);
    assert_eq!(trashes(&fake), ["m1"]);
}

/// Offline at the discard, then Hyperbox stops: the next start sends the Trash once. A stop
/// right after the discard was saved, before the Trash job was queued, also trashes it once.
#[tokio::test(start_paused = true)]
async fn an_interrupted_discard_trashes_the_draft_once_after_a_restart() {
    let fake = server();
    let dir = tempfile::tempdir().unwrap();
    let queue = dir.path().join("queue.sqlite3");
    let open = || async {
        Engine::open(file_store(&dir), &queue, DEFAULT_UNDO_WINDOW)
            .await
            .unwrap()
    };
    {
        let engine = open().await;
        let account = engine.add_account(imap_account()).await.unwrap();
        engine
            .start(account, Session::single(fake.clone()), DEFAULT_POLL)
            .unwrap();
        run_for(1).await;
        import(&engine, account).await;
        fake.script().down = Some(Error::Offline("fixture".into()));
        engine.discard_editor(KEY.into(), 2).await.unwrap();
        run_for(30).await;
        assert!(trashes(&fake).is_empty());
    }
    fake.script().down = None;
    let start = || async {
        let engine = open().await;
        let account = engine.read(|s| s.accounts()).await.unwrap().remove(0).id;
        engine
            .start(account, Session::single(fake.clone()), DEFAULT_POLL)
            .unwrap();
        run_for(120).await;
        (engine, account)
    };
    let (engine, account) = start().await;
    assert_eq!(trashes(&fake), ["m1"]);
    drop(engine);

    // A stop right after a discard was saved, before its Trash job was queued: the discard's
    // transaction left the retirement row. The restart trashes that draft, once.
    let retire = |remote: &str| {
        let db = rusqlite::Connection::open(&queue).unwrap();
        db.execute(
            "INSERT INTO draft_retirements VALUES (?, ?)",
            rusqlite::params![account.0, remote],
        )
        .unwrap();
    };
    retire("m3");
    let (engine, _) = start().await;
    assert_eq!(trashes(&fake), ["m1", "m3"]);
    drop(engine);

    // The same row again for a draft already in the Trash: no second Trash.
    retire("m1");
    let (engine, _) = start().await;
    assert_eq!(trashes(&fake), ["m1", "m3"]);
    let left: i64 = rusqlite::Connection::open(&queue)
        .unwrap()
        .query_row("SELECT count(*) FROM draft_retirements", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0);
    drop(engine);
}
