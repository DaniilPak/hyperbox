//! Compose → Outbox → the server, through the real sync engine and the demo source (nothing
//! leaves the process): a reply all carries the right recipients, subject, quote and threading
//! headers; an undone send never reaches the server; an expedited reply survives a missing original.
//! The person's own Message reads, while it leaves, as its synced copy will, and can be answered
//! and saved as an answer until the person takes it back; the Outbox reads QML gets change only
//! when the Outbox does. The server's copy of a reply changes nothing in the list or the reader.

use std::sync::Arc;
use std::time::Duration;

use hyperbox::compose::{Kind, Request, Start};
use hyperbox::composer::drafts::editor_draft;
use hyperbox::composer::original::{Named, Taken, downloaded, for_send, original, to_send};
use hyperbox::composer::{OutboxJson, hold};
use hyperbox::service::staged::{ServerCopy, Stage, Staged};
use hyperbox::view::{self, MessageView};
use hyperbox_conformance::engine::{Setup, gmail_account, run_for, setup};
use hyperbox_conformance::mail::{Fake, gmail_folders, new};
use hyperbox_core::contract::Error;
use hyperbox_core::contract::model::{
    AccountId, Address, DraftAttachment, Flags, MessageBody, MessageId, MessageMeta, ThreadId,
    ThreadRow,
};
use hyperbox_core::contract::query::Query;
use hyperbox_core::contract::session::Session;
use hyperbox_core::contract::source::{Change, RemoteMessage};
use hyperbox_core::contract::store::{Page, Store};
use hyperbox_demo::{DemoSource, demo_accounts};
use hyperbox_store::SqliteStore;
use hyperbox_sync::{DEFAULT_POLL, Engine, OutboxEnd, OutboxId, Watch};
use serde_json::Value;
use tokio::sync::Notify;

const UNDO: Duration = Duration::from_millis(100);

/// Waits until `ready` holds, at most 5 s.
async fn until(what: &str, mut ready: impl AsyncFnMut() -> bool) {
    for _ in 0..500 {
        if ready().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out: {what}");
}

/// The engine with the first demo Account synced, its id and its source.
async fn demo(queue: &std::path::Path) -> (Engine, AccountId, Arc<DemoSource>) {
    let engine = Engine::open(Box::new(SqliteStore::in_memory().unwrap()), queue, UNDO)
        .await
        .unwrap();
    let account = demo_accounts().remove(0);
    let source = Arc::new(DemoSource::new(account.tone));
    let id = engine.add_account(account).await.unwrap();
    engine
        .start(id, Session::single(source.clone()), DEFAULT_POLL)
        .unwrap();
    (engine, id, source)
}

/// The newest Message of the thread with `subject`, once it is synced.
async fn newest(engine: &Engine, subject: &str) -> (MessageMeta, MessageBody) {
    let subject = subject.to_string();
    let mut found = None;
    until("the demo thread syncs", async || {
        let subject = subject.clone();
        found = engine
            .read(move |store| {
                let page = Page {
                    before: None,
                    limit: 50,
                };
                let rows = store.threads(&Query::unified_inbox(), page)?;
                match rows.iter().find(|r| r.subject == subject) {
                    Some(row) => Ok(store.thread(row.id)?.pop()),
                    None => Ok(None),
                }
            })
            .await
            .unwrap();
        found.is_some()
    })
    .await;
    found.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reply_all_reaches_the_server_with_its_headers_and_an_undone_one_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let (engine, account, source) = demo(&dir.path().join("queue.sqlite3")).await;
    let own = engine.read(move |s| s.accounts()).await.unwrap()[0]
        .address
        .clone();
    let (meta, body) = newest(&engine, "Flight change for Friday").await;

    let start = Start::of(Kind::ReplyAll, &meta, &[own.as_str()], own.clone());
    let request = Request {
        quote_in_text: false,
        inline_files: vec![],
        kind: Kind::ReplyAll,
        account: account.0,
        recipients: start.reply_all.clone(),
        subject: start.subject.clone(),
        text: "Push it to 10:30, please.".into(),
        message: meta.id.0,
        at: None,
        from: None,
        signature: None,
        html: None,
        plain: false,
    };
    let draft = request.draft(Some((&meta, &body)), 0).unwrap();
    engine
        .send(account, draft, Some(meta.id), None)
        .await
        .unwrap();
    until("the reply is sent", async || {
        source.recorded().sent.len() == 1
    })
    .await;

    let (raw, thread) = source.recorded().sent.remove(0);
    assert_eq!(
        thread, meta.provider_thread,
        "the reply stays in its provider thread"
    );
    let (sent, sent_body) = hyperbox_mime::parse(&raw, account, "sent", None).unwrap();
    assert_eq!(sent.subject, "Re: Flight change for Friday");
    assert_eq!(sent.in_reply_to, meta.message_id);
    assert_eq!(sent.references.last(), meta.message_id.as_ref());
    let emails = |list: &[hyperbox_core::contract::model::Address]| -> Vec<String> {
        list.iter().map(|a| a.email.clone()).collect()
    };
    assert_eq!(emails(&sent.to), emails(std::slice::from_ref(&meta.from)));
    assert_eq!(
        emails(&sent.cc),
        emails(&meta.to[1..]),
        "the others in Cc, without me"
    );
    assert!(!emails(&sent.to).contains(&own) && !emails(&sent.cc).contains(&own));
    let text = sent_body.text.unwrap().replace("\r\n", "\n");
    assert!(
        text.starts_with("Push it to 10:30, please.\n\nOn "),
        "{text}"
    );
    assert!(
        text.contains("> Hi! Quick heads-up"),
        "the original is quoted: {text}"
    );

    // Undo in the window: it never leaves.
    let mut draft = request.draft(Some((&meta, &body)), 0).unwrap();
    draft.text = "Never mind.".into();
    let id = engine
        .send(account, draft, Some(meta.id), None)
        .await
        .unwrap();
    let back = engine.undo(id).await.unwrap();
    assert_eq!(back.text, "Never mind.");
    tokio::time::sleep(UNDO * 5).await;
    assert_eq!(source.recorded().sent.len(), 1);
    assert!(engine.outbox().await.unwrap().is_empty());
    engine.shutdown().await;
}

/// Expediting a queued reply after its original leaves SQLite keeps the original provider
/// thread and RFC headers that were recorded at compose time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sending_now_preserves_the_original_reply_after_a_server_delete() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("store.sqlite3");
    // A long undo window: only the resend makes it leave.
    let engine = Engine::open(
        Box::new(SqliteStore::open(&store).unwrap()),
        &dir.path().join("queue.sqlite3"),
        Duration::from_secs(600),
    )
    .await
    .unwrap();
    let account = demo_accounts().remove(0);
    let source = Arc::new(DemoSource::new(account.tone));
    let account = engine.add_account(account).await.unwrap();
    engine
        .start(account, Session::single(source.clone()), DEFAULT_POLL)
        .unwrap();
    let (meta, body) = newest(&engine, "Flight change for Friday").await;

    let request = Request {
        quote_in_text: false,
        inline_files: vec![],
        kind: Kind::Reply,
        account: account.0,
        recipients: Start::of(Kind::Reply, &meta, &[], String::new()).reply,
        subject: "Re: Flight change for Friday".into(),
        text: "Sounds good.".into(),
        message: meta.id.0,
        at: None,
        from: None,
        signature: None,
        html: None,
        plain: false,
    };
    let draft = request.draft(Some((&meta, &body)), 0).unwrap();
    let id = engine
        .send(account, draft, Some(meta.id), None)
        .await
        .unwrap();

    // The original leaves the store, as a sync does after a delete on the server.
    SqliteStore::open(&store)
        .unwrap()
        .delete_message(account, &meta.remote_id)
        .unwrap();
    let gone = meta.id;
    assert!(
        engine.read(move |s| s.message(gone)).await.is_err(),
        "the original is gone"
    );

    engine.send_now(id).await.unwrap();
    until("the reply is sent", async || {
        source.recorded().sent.len() == 1
    })
    .await;
    let (raw, thread) = source.recorded().sent.remove(0);
    assert_eq!(thread, meta.provider_thread);
    let (sent, sent_body) = hyperbox_mime::parse(&raw, account, "sent", None).unwrap();
    assert_eq!(sent.in_reply_to, meta.message_id);
    assert_eq!(sent.references.last(), meta.message_id.as_ref());
    assert!(sent_body.text.unwrap().starts_with("Sounds good."));
    assert!(engine.outbox().await.unwrap().is_empty());
    engine.shutdown().await;
}

/// An HTML forward saved as a draft keeps its HTML and inline image across a restart,
/// and the send is the MIME the server draft had.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_html_forward_draft_survives_a_restart_and_sends_its_server_draft_mime() {
    use hyperbox::compose::Recipient;
    use hyperbox_core::contract::model::{Address, DraftAttachment};
    use hyperbox_sync::EditorDraft;
    const KEY: &str = "01234567-89ab-4cde-8fab-0123456789ab";
    const INLINE: i64 = 1_000_000;
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("store.sqlite3");
    let queue = dir.path().join("queue.sqlite3");
    let open = async || {
        Engine::open(Box::new(SqliteStore::open(&store).unwrap()), &queue, UNDO)
            .await
            .unwrap()
    };
    let engine = open().await;
    let account = demo_accounts().remove(0);
    let source = Arc::new(DemoSource::new(account.tone));
    let account = engine.add_account(account).await.unwrap();
    engine
        .start(account, Session::single(source.clone()), DEFAULT_POLL)
        .unwrap();
    let (meta, _) = newest(&engine, "Flight change for Friday").await;
    // A written HTML original with an inline image: the demo mail has none.
    let body = MessageBody {
        text: None,
        html: Some(
            "<html><body><table width=\"600\"><tr><td><img src=\"cid:logo@example.com\">\
             Receipt</td></tr></table><script>steal()</script></body></html>"
                .into(),
        ),
        missing: false,
    };
    let request = Request {
        quote_in_text: false,
        inline_files: vec![],
        kind: Kind::Forward,
        account: account.0,
        recipients: vec![Recipient::typed("sara@example.com")],
        subject: "Fwd: Receipt".into(),
        text: "FYI".into(),
        message: meta.id.0,
        at: None,
        from: None,
        signature: None,
        html: None,
        plain: false,
    };
    let logo = DraftAttachment {
        name: "logo.png".into(),
        mime_type: "image/png".into(),
        data: vec![0x89, b'P', b'N', b'G'],
        content_id: Some("logo@example.com".into()),
    };
    let own = engine.read(move |s| s.accounts()).await.unwrap()[0]
        .address
        .clone();
    let mut content = request.draft(Some((&meta, &body)), 0).unwrap();
    content.from = Some(Address {
        name: None,
        email: own,
    });
    let saved = EditorDraft {
        key: KEY.into(),
        account,
        revision: 1,
        updated: 100,
        editor: "{}".into(),
        summary: "{}".into(),
        content,
    };
    engine
        .save_editor_files(saved, None, vec![INLINE], vec![(INLINE, logo.clone())])
        .await
        .unwrap();
    until("the draft is on the server", async || {
        !source.recorded().drafts.is_empty()
    })
    .await;
    let mirrored = source.recorded().drafts.values().next().unwrap().clone();

    // A restart: the draft and its inline image come back from disk.
    engine.shutdown().await;
    let engine = open().await;
    engine
        .start(account, Session::single(source.clone()), DEFAULT_POLL)
        .unwrap();
    assert_eq!(engine.editor_file(KEY.into(), INLINE).await.unwrap(), logo);
    engine
        .send_editor(
            KEY.into(),
            account,
            request.draft(Some((&meta, &body)), 0).unwrap(),
            None,
            None,
            Default::default(),
            None,
        )
        .await
        .unwrap();
    until("the forward is sent", async || {
        source.recorded().sent.len() == 1
    })
    .await;
    let (raw, _) = source.recorded().sent.remove(0);
    let sent = hyperbox_mime::parse_draft(&raw).unwrap();
    let server = hyperbox_mime::parse_draft(&mirrored).unwrap();
    let html = sent.html.clone().unwrap();
    assert!(
        html.contains("<table width=\"600\">")
            && html.contains("src=\"cid:logo@example.com\"")
            && html.contains("Forwarded message")
            && !html.contains("steal"),
        "{html}"
    );
    assert_eq!(sent.attachments, vec![logo]);
    assert_eq!(
        (&sent.text, &sent.html, &sent.attachments, &sent.subject),
        (
            &server.text,
            &server.html,
            &server.attachments,
            &server.subject
        ),
        "the server draft is the sent MIME"
    );
    engine.shutdown().await;
}

/// What the reader has for a Message you sent, right after the sync brings the server's copy and
/// before any body download: the body of the bytes that left, as a download would give it.
/// Before, the store had only the server's headers and preview, and the reader showed that
/// preview (its line breaks gone) until the body came from the server.
#[tokio::test(start_paused = true)]
async fn a_sent_message_reads_as_the_bytes_that_left_before_any_download() {
    use hyperbox::compose::Recipient;
    use hyperbox_conformance::engine::{gmail_account, run_for, setup};
    use hyperbox_conformance::mail::{Fake, gmail_folders, inbox};
    use hyperbox_core::contract::model::Flags;
    use hyperbox_core::contract::source::{Change, RemoteSummary};

    let fake = Fake::new(gmail_folders());
    fake.script().send_keeps_copy = true;
    // No body download answers during the test: only the sent bytes can fill a body.
    fake.script().body_delay = Some(Duration::from_secs(24 * 3600));
    fake.page(vec![inbox(1)], "c1", false);
    let t = setup(gmail_account(), fake).await;
    t.start();
    run_for(1).await;
    let (_, original) = t.find(1).await;
    let id = original.id;
    let (_, meta, body) = t.engine.read(move |s| s.message(id)).await.unwrap();

    let typed = "Hello Sara,\nLine one\nLine two\n\nAfter a blank line\n\n\nAfter two";
    let editor = "<p>Hello Sara,</p><p>Line one<br>Line two</p>\
        <p style=\"-qt-paragraph-type:empty;\"><br></p><p>After a blank line</p>\
        <p style=\"-qt-paragraph-type:empty;\"><br></p><p style=\"-qt-paragraph-type:empty;\"><br></p>\
        <p>After two</p>";
    let request = |kind: Kind, plain: bool| Request {
        kind,
        account: t.account.0,
        recipients: match kind {
            Kind::New => vec![Recipient::typed("sara@example.com")],
            _ => Start::of(kind, &meta, &[], String::new()).reply,
        },
        subject: "Lines".into(),
        text: typed.into(),
        message: if matches!(kind, Kind::New) {
            -1
        } else {
            meta.id.0
        },
        at: None,
        from: None,
        signature: None,
        html: (!plain).then(|| editor.into()),
        plain,
        quote_in_text: false,
        inline_files: Vec::new(),
    };
    let cases = [
        ("plain text", request(Kind::New, true), None),
        ("rich text", request(Kind::New, false), None),
        (
            "a reply with its quote",
            request(Kind::Reply, false),
            Some((&meta, &body)),
        ),
        (
            "a plain reply with its quote",
            request(Kind::Reply, true),
            Some((&meta, &body)),
        ),
    ];
    for (n, (case, request, original)) in cases.into_iter().enumerate() {
        let draft = request.draft(original, 0).unwrap();
        t.engine
            .send(t.account, draft, original.map(|(m, _)| m.id), None)
            .await
            .unwrap();
        // Sent and done with: the server's copy can come in any sync after this.
        while !t.engine.outbox().await.unwrap().is_empty() {
            run_for(1).await;
        }
        let (raw, _) = t.fake.script().sent[n].clone();
        let (sent, want) = hyperbox_mime::parse(&raw, t.account, "sent", None).unwrap();

        // Gmail's copy in Sent: its headers and a one-line preview, the body still on the server.
        let text = String::from_utf8(raw.clone()).unwrap();
        let (head, _) = text.split_once("\r\n\r\n").unwrap();
        let remote = format!("sent-{n}");
        t.fake.script().bodies.insert(remote.clone(), raw.clone());
        t.fake.page(
            vec![Change::Summary(RemoteSummary {
                arrived: false,
                remote_id: remote.clone(),
                provider_thread: None,
                folders: vec!["SENT".into()],
                flags: Flags {
                    seen: true,
                    ..Flags::default()
                },
                received: None,
                headers: format!("{head}\r\n\r\n").into_bytes(),
                snippet: "Hello Sara, Line one Line two After a blank line After two".into(),
                size: raw.len() as u64,
            })],
            &format!("c{}", n + 2),
            false,
        );
        run_for(120).await;

        let (_, stored) = t.find_remote(&remote).await;
        let id = stored.id;
        let (_, _, got) = t.engine.read(move |s| s.message(id)).await.unwrap();
        assert!(
            !got.missing,
            "{case}: the body is there before any download"
        );
        assert_eq!(
            (&got.text, &got.html),
            (&want.text, &want.html),
            "{case}: the body of the bytes that left"
        );
        assert_eq!(stored.attachments, sent.attachments, "{case}");
        assert_eq!(
            hyperbox::html::message_document(&got, false, "", false),
            hyperbox::html::message_document(&want, false, "", false),
            "{case}: the reader's page"
        );
    }
    assert!(
        t.fake.script().body_ids.is_empty(),
        "nothing was downloaded: {:?}",
        t.fake.script().body_ids
    );
    t.engine.shutdown().await;
}

/// The address of the conformance Account (`gmail_account`).
const OWN: &str = "omar@example.org";

fn own() -> Address {
    Address {
        name: None,
        email: OWN.into(),
    }
}

/// A Gmail Account on a fake server that keeps the Sent copy of what it sends, synced, with
/// Lina's message `m1` in its Inbox (provider thread `t1`).
async fn gmail() -> (Setup, MessageMeta, MessageBody) {
    let fake = Fake::new(gmail_folders());
    fake.script().send_keeps_copy = true;
    fake.page(
        vec![new(1, &["INBOX"], Flags::default(), Some("t1"))],
        "c1",
        false,
    );
    let t = setup(gmail_account(), fake).await;
    t.start();
    run_for(1).await;
    let id = t.find(1).await.1.id;
    let (_, meta, body) = t.engine.read(move |s| s.message(id)).await.unwrap();
    (t, meta, body)
}

/// A reply from the Account to `original`, named by `message`: its stored or its pending id.
fn reply(original: &MessageMeta, message: i64, text: &str) -> Request {
    Request {
        kind: Kind::Reply,
        account: original.account.0,
        recipients: Start::of(Kind::Reply, original, &[OWN], OWN.into()).reply,
        subject: hyperbox::compose::reply_subject(&original.subject),
        text: text.into(),
        message,
        at: None,
        from: None,
        signature: None,
        html: None,
        plain: false,
        quote_in_text: false,
        inline_files: Vec::new(),
    }
}

/// Queues the reply `request` to `original` with the undo window `undo` (`None`: the setting).
async fn send(
    t: &Setup,
    request: &Request,
    original: (&MessageMeta, &MessageBody),
    answers: Option<MessageId>,
    undo: Option<Duration>,
) -> OutboxId {
    let mut draft = request.draft(Some(original), 0).unwrap();
    draft.from = Some(own());
    t.engine
        .send_watched(t.account, draft, answers, None, Watch::default(), undo)
        .await
        .unwrap()
}

/// Lets the engine run until the Outbox is empty, at most 2 minutes of paused time.
async fn until_sent(t: &Setup) {
    for _ in 0..120 {
        if t.engine.outbox().await.unwrap().is_empty() {
            return;
        }
        run_for(1).await;
    }
    panic!("the Outbox never emptied");
}

/// The card of a Message that leaves is the card of its synced copy: only the id, the Date (the
/// try that left is later than the send), the size and the Folders differ. The bytes that left are
/// a build of their own, with new MIME boundaries, and a real server adds its own headers; a card
/// names its size only in its loading status, rounded. So the card of the copy can stand in for it
/// with no visible change.
#[tokio::test(start_paused = true)]
async fn an_outgoing_message_reads_as_its_synced_copy() {
    let (t, lina, lina_body) = gmail().await;
    let request = Request {
        html: Some("<p>Push it to <b>10:30</b>, please.</p>".into()),
        ..reply(&lina, lina.id.0, "Push it to 10:30, please.")
    };
    let mut draft = request.draft(Some((&lina, &lina_body)), 0).unwrap();
    draft.from = Some(own());
    draft.cc.push(Address {
        name: Some("Sara Ali".into()),
        email: "sara@example.com".into(),
    });
    draft.attachments.push(DraftAttachment {
        name: "plan.pdf".into(),
        mime_type: "application/pdf".into(),
        data: b"%PDF-1.4 the plan".to_vec(),
        content_id: None,
    });
    let id = t
        .engine
        .send_watched(
            t.account,
            draft,
            Some(lina.id),
            None,
            Watch::default(),
            Some(Duration::ZERO),
        )
        .await
        .unwrap();
    let preview = t.engine.outbox_preview(id).await.unwrap();
    until_sent(&t).await;

    // The server's copy, as a sync brings it.
    let (raw, thread) = t.fake.script().sent[0].clone();
    t.fake.page(
        vec![Change::New(RemoteMessage {
            remote_id: "sent-copy".into(),
            provider_thread: thread,
            folders: vec!["SENT".into()],
            flags: Flags {
                seen: true,
                ..Flags::default()
            },
            received: None,
            raw,
        })],
        "c2",
        false,
    );
    run_for(120).await;
    let copy_id = t.find_remote("sent-copy").await.1.id;
    let (_, copy_meta, copy_body) = t.engine.read(move |s| s.message(copy_id)).await.unwrap();
    let account = t.engine.read(|s| s.accounts()).await.unwrap().remove(0);
    let account_id = account.id;
    let folders = t.engine.read(move |s| s.folders(account_id)).await.unwrap();

    let outgoing = view::pending_view(id, &preview, &account, &[OWN]);
    let copy = view::message_view(&copy_meta, &copy_body, &account, &folders, &[OWN]);
    assert_eq!(outgoing.id, -1 - id.0, "the pending id");
    assert!(!outgoing.unread, "the person's own message is read");
    assert_eq!(copy.folders, ["Sent"]);
    assert_eq!(outgoing.attachments.len(), 1);
    assert_eq!(
        view::MessageView {
            id: copy.id,
            date: copy.date,
            size: copy.size,
            folders: copy.folders.clone(),
            ..outgoing
        },
        copy
    );
    t.engine.shutdown().await;
}

/// The engine with the first demo Account, as `stage` has it, synced from `stage`'s source.
async fn staged(stage: Stage, queue: &std::path::Path) -> (Engine, AccountId) {
    let engine = Engine::open(Box::new(SqliteStore::in_memory().unwrap()), queue, UNDO)
        .await
        .unwrap();
    let account = stage.account(demo_accounts().remove(0));
    let source = Arc::new(Staged::new(stage, account.tone));
    let id = engine.add_account(account).await.unwrap();
    engine
        .start(id, Session::single(source), DEFAULT_POLL)
        .unwrap();
    (engine, id)
}

/// The Unified Inbox's row of `thread`.
async fn list_row(engine: &Engine, thread: ThreadId) -> ThreadRow {
    engine
        .read(move |store| {
            let page = Page {
                before: None,
                limit: 100,
            };
            let rows = store.threads(&Query::unified_inbox(), page)?;
            Ok(rows.into_iter().find(|row| row.id == thread))
        })
        .await
        .unwrap()
        .expect("the thread is listed")
}

/// The Message of `thread` with the Message-ID `message_id`, once it is stored.
async fn stored(
    engine: &Engine,
    thread: ThreadId,
    message_id: &str,
) -> Option<(MessageMeta, MessageBody)> {
    let message_id = message_id.to_owned();
    engine
        .read(move |store| {
            let messages = store.thread(thread)?;
            Ok((messages.into_iter()).find(|(m, _)| m.message_id.as_deref() == Some(&message_id)))
        })
        .await
        .unwrap()
}

/// `outgoing` with the id, the Date, the size and the Folders of `copy`: what the outgoing card
/// cannot know of the copy.
fn as_copy(outgoing: MessageView, copy: &MessageView) -> MessageView {
    MessageView {
        id: copy.id,
        date: copy.date,
        size: copy.size,
        folders: copy.folders.clone(),
        ..outgoing
    }
}

/// The server's copy of your reply changes nothing that shows. The thread's list row keeps the
/// preview, the Date, the count, the senders and the flags it had once the reply left, and the
/// copy reads as the reply did while it left. Gmail's copy comes with Gmail's preview and
/// without its body; a copy that Graph made lists its files only once its body comes, and the row
/// gets its paperclip then. The reply answers a machine's message: the thread becomes a person's.
#[tokio::test(start_paused = true)]
async fn the_sent_copy_changes_nothing_that_shows() {
    for (stage, files) in [
        (Stage::Copy(ServerCopy::Next), false),
        (Stage::Copy(ServerCopy::Next), true),
        (Stage::Copy(ServerCopy::Graph), true),
    ] {
        let case = format!("{stage:?}, files: {files}");
        let dir = tempfile::tempdir().unwrap();
        let (engine, account) = staged(stage, &dir.path().join("queue.sqlite3")).await;
        let (invoice, invoice_body) = newest(&engine, "Invoice 2026-11 is available").await;
        let record = engine.read(|s| s.accounts()).await.unwrap().remove(0);
        let own = record.address.clone();
        let invoice_id = invoice.id;
        let (thread, _, _) = engine.read(move |s| s.message(invoice_id)).await.unwrap();
        let before = list_row(&engine, thread).await;
        assert!(
            before.automated && !before.has_attachments && before.count == 1,
            "{case}: {before:?}"
        );

        let request = Request {
            kind: Kind::Reply,
            account: account.0,
            recipients: Start::of(Kind::Reply, &invoice, &[own.as_str()], own.clone()).reply,
            subject: hyperbox::compose::reply_subject(&invoice.subject),
            text: "Paid, thanks.".into(),
            message: invoice.id.0,
            at: None,
            from: None,
            signature: None,
            html: None,
            plain: false,
            quote_in_text: false,
            inline_files: Vec::new(),
        };
        let mut draft = request.draft(Some((&invoice, &invoice_body)), 0).unwrap();
        if files {
            draft.attachments.push(DraftAttachment {
                name: "receipt.pdf".into(),
                mime_type: "application/pdf".into(),
                data: b"%PDF-1.4 the receipt".to_vec(),
                content_id: None,
            });
        }
        let id = engine
            .send_watched(
                account,
                draft,
                Some(invoice.id),
                None,
                Watch::default(),
                Some(Duration::ZERO),
            )
            .await
            .unwrap();
        let preview = engine.outbox_preview(id).await.unwrap();
        until("the reply leaves", async || {
            engine.outbox().await.unwrap().is_empty()
        })
        .await;
        let outcome = engine.outbox_outcome(id).await.unwrap().unwrap();
        let OutboxEnd::Sent { date, .. } = outcome.how else {
            panic!("{case}: {outcome:?}");
        };

        // The person refreshes: the sync brings the server's copy.
        engine.wake(account);
        let mut copy = None;
        until("the copy syncs", async || {
            copy = stored(&engine, thread, &outcome.message_id).await;
            copy.is_some()
        })
        .await;
        let (meta, body) = copy.unwrap();

        let exact = stage != Stage::Copy(ServerCopy::Graph);
        let folders = engine.read(move |s| s.folders(account)).await.unwrap();
        let own_list = [own.as_str()];
        let pending = || view::pending_view(id, &preview, &record, &own_list);
        let shown = |meta: &MessageMeta, body: &MessageBody| {
            view::message_view(meta, body, &record, &folders, &own_list)
        };
        let mut senders = vec![preview.meta.from.clone()];
        senders.extend(
            (before.senders.iter())
                .filter(|s| !s.email.eq_ignore_ascii_case(&own))
                .cloned(),
        );
        let values = |row: ThreadRow| {
            (
                row.snippet,
                row.date,
                row.count,
                row.senders,
                row.automated,
                row.has_attachments,
            )
        };
        let expected = |paperclip| {
            let snippet = preview.meta.snippet.clone();
            (snippet, date, 2, senders.clone(), false, paperclip)
        };
        assert_eq!(
            values(list_row(&engine, thread).await),
            expected(exact && files),
            "{case}: the list row"
        );
        let copy_view = shown(&meta, &body);
        let want = if body.missing {
            let outgoing = as_copy(pending(), &copy_view);
            MessageView {
                attachments: if exact {
                    outgoing.attachments
                } else {
                    Vec::new()
                },
                body: Vec::new(),
                html: false,
                plain: false,
                remote_content: false,
                loading: true,
                ..outgoing
            }
        } else {
            as_copy(pending(), &copy_view)
        };
        assert_eq!(copy_view, want, "{case}: the copy, as the sync saved it");

        // A reader opens it: its body comes.
        engine.fetch_bodies(thread).await.unwrap();
        let (meta, body) = stored(&engine, thread, &outcome.message_id).await.unwrap();
        assert!(!body.missing, "{case}");
        assert_eq!(
            values(list_row(&engine, thread).await),
            expected(files),
            "{case}: the list row with the body"
        );
        let copy_view = shown(&meta, &body);
        assert_eq!(
            copy_view,
            as_copy(pending(), &copy_view),
            "{case}: the copy with its body"
        );
        engine.shutdown().await;
    }
}

/// Your own message, while it leaves, answers as your message: the reply goes to the people you
/// wrote to, quotes what you sent, and threads under your Message-ID, in the conversation's
/// provider thread.
#[tokio::test(start_paused = true)]
async fn a_reply_to_a_pending_message_threads_under_it() {
    let (t, lina, lina_body) = gmail().await;
    let first = reply(&lina, lina.id.0, "Push it to 10:30, please.");
    // In its undo window (the setting).
    let outbox = send(&t, &first, (&lina, &lina_body), Some(lina.id), None).await;
    let left_id = t.engine.outbox().await.unwrap()[0].message_id.clone();
    let pending = -1 - outbox.0;

    let mine = original(&t.engine, Named::of(pending as f64).unwrap())
        .await
        .unwrap();
    assert_eq!(
        mine.meta.id,
        MessageId(pending),
        "it keeps the id it was named by"
    );
    assert_eq!(mine.meta.message_id.as_deref(), Some(left_id.as_str()));
    assert_eq!(
        mine.answers,
        Some(lina.id),
        "until its copy is known, a reply joins the message it answers"
    );
    let start = Start::of(Kind::Reply, &mine.meta, &[OWN], OWN.into());
    assert_eq!(
        start.message, pending,
        "QML matches the answer by the id it asked with"
    );
    let to: Vec<&str> = start.reply.iter().map(|r| r.email.as_str()).collect();
    assert_eq!(to, ["lina@example.com"], "the people you wrote to");

    let second = reply(&mine.meta, pending, "Or 11, if that is easier.");
    let answered = for_send(&t.engine, Kind::Reply, Named::of(pending as f64), None)
        .await
        .unwrap()
        .expect("the pending original");
    let mut draft = second
        .draft(Some((&answered.meta, &answered.body)), 0)
        .unwrap();
    assert_eq!(draft.in_reply_to.as_deref(), Some(left_id.as_str()));
    assert!(
        draft.text.contains("> Push it to 10:30, please."),
        "the quote is what you sent: {}",
        draft.text
    );
    draft.from = Some(own());
    t.engine
        .send_watched(
            t.account,
            draft,
            answered.answers,
            None,
            Watch::default(),
            Some(Duration::ZERO),
        )
        .await
        .unwrap();
    until_sent(&t).await;

    let sent = t.fake.script().sent.clone();
    assert_eq!(sent.len(), 2);
    let (answer, thread) = sent
        .iter()
        .map(|(raw, thread)| {
            let meta = hyperbox_mime::parse(raw, t.account, "sent", None)
                .unwrap()
                .0;
            (meta, thread.clone())
        })
        .find(|(meta, _)| meta.in_reply_to.as_deref() == Some(left_id.as_str()))
        .expect("the reply to the pending message left");
    assert_eq!(
        answer.references,
        [lina.message_id.clone().unwrap(), left_id.clone()]
    );
    assert_eq!(thread.as_deref(), Some("t1"), "the conversation's thread");

    // It left: its pending id still names what left.
    let after = original(&t.engine, Named::Pending(outbox)).await.unwrap();
    assert_eq!(after.meta.message_id.as_deref(), Some(left_id.as_str()));
    t.engine.shutdown().await;
}

/// A draft can outlive its pending original (an Undo forgot the preview, a restart forgets them
/// all): its send answers the fallback, the Message the pending one answered. With none, the send
/// is refused and the draft stays. A forward never falls back: it would send that other Message.
#[tokio::test(start_paused = true)]
async fn a_draft_whose_pending_original_is_gone_sends_with_its_fallback() {
    let (t, lina, lina_body) = gmail().await;
    let first = reply(&lina, lina.id.0, "Push it to 10:30, please.");
    let outbox = send(&t, &first, (&lina, &lina_body), Some(lina.id), None).await;
    let pending = Named::of((-1 - outbox.0) as f64);
    t.engine.forget_preview(outbox);
    assert!(matches!(
        original(&t.engine, Named::Pending(outbox)).await,
        Err(Error::NotFound(_))
    ));

    let fallback = for_send(&t.engine, Kind::Reply, pending, Some(lina.id))
        .await
        .unwrap()
        .expect("the fallback stands in");
    assert_eq!(
        (fallback.meta.id, fallback.answers),
        (lina.id, Some(lina.id))
    );
    let request = reply(&lina, -1 - outbox.0, "Or 11?");
    let draft = request
        .draft(Some((&fallback.meta, &fallback.body)), 0)
        .unwrap();
    assert_eq!(draft.in_reply_to, lina.message_id);
    assert!(
        draft.text.contains("> The gate moved to B1."),
        "{}",
        draft.text
    );

    for gone in [None, Some(MessageId(9_999))] {
        let original = for_send(&t.engine, Kind::Reply, pending, gone)
            .await
            .unwrap();
        assert!(original.is_none(), "{gone:?}");
        assert_eq!(
            request.draft(None, 0).unwrap_err(),
            "The original message is gone."
        );
    }
    let forward = Request {
        kind: Kind::Forward,
        subject: "Fwd: Flight change".into(),
        ..request
    };
    assert!(
        for_send(&t.engine, forward.kind, pending, Some(lina.id))
            .await
            .unwrap()
            .is_none(),
        "a forward never sends the message the pending one answered"
    );
    assert_eq!(
        forward.draft(None, 0).unwrap_err(),
        "The original message is gone."
    );
    // A stored original that is gone is refused as before.
    assert!(matches!(
        for_send(&t.engine, Kind::Reply, Named::of(9_999.0), None).await,
        Err(Error::NotFound(_))
    ));
    t.engine.shutdown().await;
}

/// A message the person took back is no original, though the engine keeps its preview for a
/// while: a reply to it answers its fallback, the message it answered, and a forward of it is
/// refused. Before, a reply quoted text the person chose not to send, under a Message-ID that
/// never left.
#[tokio::test(start_paused = true)]
async fn a_message_taken_back_is_no_original() {
    let (t, lina, lina_body) = gmail().await;
    let first = reply(&lina, lina.id.0, "Push it to 10:30, please.");
    let outbox = send(&t, &first, (&lina, &lina_body), Some(lina.id), None).await;
    let pending = Some(Named::Pending(outbox));
    assert!(original(&t.engine, Named::Pending(outbox)).await.is_ok());

    t.engine.undo(outbox).await.unwrap();
    assert!(
        t.engine.outbox_preview(outbox).await.is_ok(),
        "the engine still has its preview"
    );
    assert!(matches!(
        original(&t.engine, Named::Pending(outbox)).await,
        Err(Error::NotFound(_))
    ));
    let fallback = for_send(&t.engine, Kind::Reply, pending, Some(lina.id))
        .await
        .unwrap()
        .expect("the fallback stands in");
    assert_eq!(
        (fallback.meta.id, fallback.answers),
        (lina.id, Some(lina.id))
    );
    assert!(
        for_send(&t.engine, Kind::Forward, pending, Some(lina.id))
            .await
            .unwrap()
            .is_none()
    );
    t.engine.shutdown().await;
}

/// A reply to your own message while it leaves is saved as it will be sent: its server draft
/// threads under your Message-ID and quotes what you sent.
#[tokio::test(start_paused = true)]
async fn a_saved_reply_to_a_pending_message_threads_under_it() {
    const KEY: &str = "01234567-89ab-4cde-8fab-0123456789ab";
    let (t, lina, lina_body) = gmail().await;
    let first = reply(&lina, lina.id.0, "Push it to 10:30, please.");
    let outbox = send(&t, &first, (&lina, &lina_body), Some(lina.id), None).await;
    let left_id = t.engine.outbox().await.unwrap()[0].message_id.clone();
    let mine = original(&t.engine, Named::Pending(outbox)).await.unwrap();
    let state = serde_json::json!({
        "kind": "reply",
        "account": t.account.0,
        "message": -1 - outbox.0,
        "fallbackMessage": lina.id.0,
        "recipients": Start::of(Kind::Reply, &mine.meta, &[OWN], OWN.into()).reply,
        "subject": hyperbox::compose::reply_subject(&lina.subject),
        "text": "Or 11, if that is easier.",
    });

    let saved = editor_draft(&t.engine, KEY.into(), 1, state, own())
        .await
        .unwrap()
        .content;
    assert_eq!(saved.in_reply_to.as_deref(), Some(left_id.as_str()));
    assert_eq!(
        saved.references,
        [lina.message_id.clone().unwrap(), left_id.clone()]
    );
    assert!(
        saved.text.starts_with("Or 11, if that is easier.")
            && saved.text.contains("> Push it to 10:30, please."),
        "the quote is what you sent: {}",
        saved.text
    );
    t.engine.shutdown().await;
}

/// A reply to your own message is not refused when the message you answered went from the store
/// (deleted on the server) before your message synced: it threads under your Message-ID by its
/// headers, as a reply with no provider thread does.
#[tokio::test(start_paused = true)]
async fn a_reply_to_a_pending_message_survives_the_answered_message() {
    let (t, lina, lina_body) = gmail().await;
    let first = reply(&lina, lina.id.0, "Push it to 10:30, please.");
    let outbox = send(&t, &first, (&lina, &lina_body), Some(lina.id), None).await;
    let left_id = t.engine.outbox().await.unwrap()[0].message_id.clone();
    t.fake.page(
        vec![Change::Deleted {
            remote_id: lina.remote_id.clone(),
        }],
        "c2",
        false,
    );
    run_for(120).await;
    let gone = lina.id;
    assert!(
        matches!(
            t.engine.read(move |s| s.message(gone)).await,
            Err(Error::NotFound(_))
        ),
        "the answered message is gone"
    );

    let mine = original(&t.engine, Named::Pending(outbox)).await.unwrap();
    assert_eq!(
        mine.answers, None,
        "nothing stored to join or mark answered"
    );
    let second = reply(&mine.meta, -1 - outbox.0, "Or 11, if that is easier.");
    let mut draft = second.draft(Some((&mine.meta, &mine.body)), 0).unwrap();
    draft.from = Some(own());
    t.engine
        .send_watched(
            t.account,
            draft,
            mine.answers,
            None,
            Watch::default(),
            Some(Duration::ZERO),
        )
        .await
        .expect("the reply is not refused");
    until_sent(&t).await;
    let threaded = t.fake.script().sent.iter().any(|(raw, _)| {
        let meta = hyperbox_mime::parse(raw, t.account, "sent", None)
            .unwrap()
            .0;
        meta.in_reply_to.as_deref() == Some(left_id.as_str())
    });
    assert!(threaded, "the reply threads under your Message-ID");
    t.engine.shutdown().await;
}

/// The row of the Outbox Message `id` in a read, null when it has none.
fn row(json: &OutboxJson, id: OutboxId) -> Value {
    let rows: Vec<Value> = serde_json::from_str(&json.rows).unwrap();
    rows.into_iter()
        .find(|r| r["id"] == id.0)
        .unwrap_or(Value::Null)
}

/// The outcome of the Outbox Message `id` in a read, null when it has none.
fn outcome(json: &OutboxJson, id: OutboxId) -> Value {
    let done: Vec<Value> = serde_json::from_str(&json.done).unwrap();
    done.into_iter()
        .find(|o| o["id"] == id.0)
        .unwrap_or(Value::Null)
}

/// QML hears of the Outbox only when a read differs (`set_outbox`): reads of an Outbox that does
/// not change must be equal while time passes, held, scheduled and sent Messages included. A
/// Message that leaves is in the outcomes of the read that no longer has its row.
#[tokio::test(start_paused = true)]
async fn reads_of_an_unchanged_outbox_are_equal() {
    let (t, lina, lina_body) = gmail().await;
    let message = reply(&lina, lina.id.0, "Push it to 10:30, please.");
    let left = send(
        &t,
        &message,
        (&lina, &lina_body),
        Some(lina.id),
        Some(Duration::ZERO),
    )
    .await;
    until("the sent outcome", async || {
        let json = OutboxJson::read(&t.engine).await.unwrap();
        let (row, outcome) = (row(&json, left), outcome(&json, left));
        assert!(
            !row.is_null() || !outcome.is_null(),
            "a read lacks both the row and its outcome"
        );
        !outcome.is_null()
    })
    .await;
    let json = OutboxJson::read(&t.engine).await.unwrap();
    assert_eq!(outcome(&json, left)["how"], "sent");
    let held = send(&t, &message, (&lina, &lina_body), Some(lina.id), None).await;
    let reread = Notify::new();
    hold(&t.engine, &reread, held, true).await;
    let mut scheduled = message.draft(Some((&lina, &lina_body)), 0).unwrap();
    scheduled.from = Some(own());
    let later = t
        .engine
        .send_watched(
            t.account,
            scheduled,
            Some(lina.id),
            Some(4_000_000_000),
            Watch::default(),
            None,
        )
        .await
        .unwrap();

    let first = OutboxJson::read(&t.engine).await.unwrap();
    assert!(!row(&first, held).is_null() && !row(&first, later).is_null());
    assert!(!outcome(&first, left).is_null());
    for _ in 0..9 {
        run_for(2).await;
        assert_eq!(OutboxJson::read(&t.engine).await.unwrap(), first);
    }
    t.engine.shutdown().await;
}

/// A hold changes the rows and sends no event: it asks for a new read, which shows the held time,
/// and the release shows the new send time.
#[tokio::test(start_paused = true)]
async fn a_hold_change_reloads_the_deadline() {
    let (t, lina, lina_body) = gmail().await;
    let message = reply(&lina, lina.id.0, "Push it to 10:30, please.");
    let id = send(
        &t,
        &message,
        (&lina, &lina_body),
        Some(lina.id),
        Some(Duration::from_secs(30)),
    )
    .await;
    let reread = Notify::new();
    let asked = async |reread: &Notify| {
        tokio::time::timeout(Duration::from_millis(1), reread.notified())
            .await
            .is_ok()
    };
    let before = row(&OutboxJson::read(&t.engine).await.unwrap(), id);
    let send_at = before["sendAtMs"].as_i64().unwrap();
    assert_eq!(before["heldMs"], Value::Null);
    assert!(!asked(&reread).await);

    run_for(5).await;
    hold(&t.engine, &reread, id, true).await;
    assert!(asked(&reread).await, "the hold asks for a read");
    let held = row(&OutboxJson::read(&t.engine).await.unwrap(), id);
    assert_eq!(held["sendAtMs"], send_at, "a time, not a count down");
    let held_ms = held["heldMs"].as_i64().unwrap();
    assert!((24_000..=25_000).contains(&held_ms), "{held_ms}");

    run_for(60).await;
    assert_eq!(
        t.engine.outbox().await.unwrap().len(),
        1,
        "it waits while held"
    );
    hold(&t.engine, &reread, id, false).await;
    assert!(asked(&reread).await, "the release asks for a read");
    let resumed = row(&OutboxJson::read(&t.engine).await.unwrap(), id);
    assert_eq!(resumed["heldMs"], Value::Null);
    let moved = resumed["sendAtMs"].as_i64().unwrap();
    assert!(
        moved >= send_at + 59_000,
        "the window resumes where it was held: {moved} after {send_at}"
    );
    t.engine.shutdown().await;
}

/// Once the sync names the server's copy of your message, the copy is the original: a reply to
/// the pending id answers the copy (its answered flag, its provider thread), still under the
/// pending id QML asked with, and its Outbox row answers the copy. A copy deleted since leaves
/// the preview to stand in, answering the message it answered.
#[tokio::test(start_paused = true)]
async fn a_pending_message_answers_as_its_synced_copy() {
    let (t, lina, lina_body) = gmail().await;
    let first = reply(&lina, lina.id.0, "Push it to 10:30, please.");
    let outbox = send(
        &t,
        &first,
        (&lina, &lina_body),
        Some(lina.id),
        Some(Duration::ZERO),
    )
    .await;
    until_sent(&t).await;
    let pending = -1 - outbox.0;
    let (raw, thread) = t.fake.script().sent[0].clone();
    let seen = Flags {
        seen: true,
        ..Flags::default()
    };
    t.fake.page(
        vec![Change::New(RemoteMessage {
            remote_id: "sent-copy".into(),
            provider_thread: thread,
            folders: vec!["SENT".into()],
            flags: seen,
            received: None,
            raw,
        })],
        "c2",
        false,
    );
    run_for(120).await;
    let copy_id = t.find_remote("sent-copy").await.1.id;
    let named = t.engine.outbox_outcome(outbox).await.unwrap();
    assert_eq!(
        named.and_then(|o| o.copy).map(|c| c.message),
        Some(copy_id),
        "the sync named the copy"
    );
    let mine = original(&t.engine, Named::Pending(outbox)).await.unwrap();
    assert_eq!(mine.meta.id, MessageId(pending), "the id QML asked with");
    assert_eq!(mine.answers, Some(copy_id), "a reply answers the copy");
    assert_eq!(mine.preview, None, "its files are on the server");
    let answered = for_send(&t.engine, Kind::Reply, Named::of(pending as f64), None)
        .await
        .unwrap()
        .expect("the copy");
    let mut draft = reply(&mine.meta, pending, "Or 11?")
        .draft(Some((&answered.meta, &answered.body)), 0)
        .unwrap();
    draft.from = Some(own());
    let next = t
        .engine
        .send_watched(
            t.account,
            draft,
            answered.answers,
            None,
            Watch::default(),
            None,
        )
        .await
        .unwrap();
    let row = (t.engine.outbox().await.unwrap().into_iter())
        .find(|r| r.id == next)
        .expect("the reply waits in its undo window");
    assert_eq!(row.reply, Some(copy_id), "its Outbox row answers the copy");
    t.engine.undo(next).await.unwrap();
    t.fake.page(
        vec![Change::Deleted {
            remote_id: "sent-copy".into(),
        }],
        "c3",
        false,
    );
    run_for(120).await;
    let gone = original(&t.engine, Named::Pending(outbox)).await.unwrap();
    assert_eq!(gone.meta.id, MessageId(pending));
    assert_eq!(gone.preview, Some(outbox), "the preview stands in");
    assert_eq!(gone.answers, Some(lina.id), "the message it answered");
    t.engine.shutdown().await;
}

/// Lina's message `m1` with a PDF, synced as its headers only: what an IMAP Account has until the
/// body downloads. `body_down` holds the download back.
async fn headers_only(down: Option<Error>) -> (Setup, MessageId) {
    let fake = Fake::new(gmail_folders());
    let summary = fake.summary(1, 1_800_000_000);
    fake.page(vec![summary], "c1", false);
    {
        let mut script = fake.script();
        script.send_keeps_copy = true;
        script.body_down = down;
        script.bodies.insert("m1".into(), with_plan());
    }
    let t = setup(gmail_account(), fake).await;
    t.start();
    run_for(1).await;
    let id = t.find(1).await.1.id;
    (t, id)
}

fn with_plan() -> Vec<u8> {
    concat!(
        "From: Lina Haddad <lina@example.com>\r\n",
        "To: omar@example.org\r\n",
        "Subject: Flight change\r\n",
        "Message-ID: <m1@example.com>\r\n",
        "Date: Mon, 9 Nov 2026 09:00:00 +0000\r\n",
        "MIME-Version: 1.0\r\n",
        "Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n",
        "--b\r\nContent-Type: text/plain\r\n\r\nThe gate moved to B1.\r\n",
        "--b\r\nContent-Type: application/pdf; name=\"plan.pdf\"\r\n",
        "Content-Disposition: attachment; filename=\"plan.pdf\"\r\n",
        "Content-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n--b--\r\n",
    )
    .into()
}

/// A forward is its original: while the body is not on this computer, or the original's files are
/// not in the draft yet, the send is refused and nothing goes to the Outbox. A reply leaves
/// without its quote, as the composer says it does.
#[tokio::test(start_paused = true)]
async fn a_forward_never_leaves_without_its_original() {
    let offline = Error::Offline("no network".into());
    let (t, id) = headers_only(Some(offline)).await;
    let named = Named::of(id.0 as f64);
    let forward = |files_added, quote_in_text| Taken {
        kind: Kind::Forward,
        files_added,
        quote_in_text,
    };
    assert!(
        original(&t.engine, named.unwrap())
            .await
            .unwrap()
            .body
            .missing,
        "the test needs a message without its body"
    );

    let refused = to_send(&t.engine, forward(false, false), named, None).await;
    let Err(Error::Invalid(text)) = refused.map(|_| ()) else {
        panic!("a forward without its original was not refused");
    };
    assert!(text.contains("not downloaded"), "{text}");
    let reply = Taken {
        kind: Kind::Reply,
        files_added: false,
        quote_in_text: false,
    };
    assert!(
        to_send(&t.engine, reply, named, None)
            .await
            .unwrap()
            .is_some()
    );

    // The network is back: the body downloads, and the files are known.
    t.fake.script().body_down = None;
    let whole = downloaded(&t.engine, named.unwrap()).await.unwrap();
    assert!(!whole.body.missing);
    assert_eq!(whole.meta.attachments.len(), 1);
    let refused = to_send(&t.engine, forward(false, false), named, None).await;
    let Err(Error::Invalid(text)) = refused.map(|_| ()) else {
        panic!("a forward without the original's files was not refused");
    };
    assert!(text.contains("attachments"), "{text}");
    assert!(
        to_send(&t.engine, forward(true, false), named, None)
            .await
            .unwrap()
            .is_some()
    );
    t.engine.shutdown().await;
}

/// `downloaded` waits for a body that is on its way, and tells why it did not come.
#[tokio::test(start_paused = true)]
async fn an_original_downloads_before_it_is_forwarded() {
    let offline = Error::Offline("no network".into());
    let (t, id) = headers_only(Some(offline.clone())).await;
    let named = Named::Stored(id);
    assert_eq!(downloaded(&t.engine, named).await.err(), Some(offline));

    {
        let mut script = t.fake.script();
        script.body_down = None;
        script.body_delay = Some(Duration::from_secs(5));
    }
    let whole = downloaded(&t.engine, named).await.unwrap();
    assert!(!whole.body.missing);
    assert!(whole.body.text.unwrap().contains("The gate moved to B1."));
    assert_eq!(whole.meta.attachments[0].name, "plan.pdf");
    t.engine.shutdown().await;
}
