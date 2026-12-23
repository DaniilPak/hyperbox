//! Replies to sent mail: "Remind me if no reply" and "Cancel if someone replies".

use std::time::{SystemTime, UNIX_EPOCH};

use hyperbox_conformance::engine::*;
use hyperbox_conformance::mail::*;
use hyperbox_conformance::store::*;
use hyperbox_core::contract::Error;
use hyperbox_core::contract::model::{
    Account, Address, Draft, Flags, Identity, MessageId, ThreadId,
};
use hyperbox_core::contract::session::Session;
use hyperbox_core::contract::source::{Change, RemoteMessage};
use hyperbox_sync::{DEFAULT_POLL, DEFAULT_UNDO_WINDOW, Engine, Event, Watch};

const HOUR: i64 = 3600;

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

fn draft(subject: &str) -> Draft {
    Draft {
        to: vec![Address {
            name: Some("Lina Haddad".into()),
            email: "lina@example.com".into(),
        }],
        subject: subject.into(),
        text: "Can you confirm the gate?".into(),
        ..Draft::default()
    }
}

/// A Message on the server in the Gmail thread `thread`. No Date header: its date is
/// `received`, the server's time.
#[allow(clippy::too_many_arguments)]
fn message(
    remote: &str,
    folder: &str,
    thread: &str,
    from: &str,
    message_id: &str,
    answers: &str,
    received: i64,
    extra: &str,
) -> Change {
    let raw = format!(
        "From: {from}\r\n\
         To: Omar Nasser <omar@example.org>\r\n\
         Subject: Re: Gate\r\n\
         Message-ID: <{message_id}>\r\n\
         In-Reply-To: <{answers}>\r\n\
         References: <{answers}>\r\n\
         {extra}\
         MIME-Version: 1.0\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\
         \r\n\
         Gate B4.\r\n"
    );
    Change::New(RemoteMessage {
        remote_id: remote.into(),
        provider_thread: Some(thread.into()),
        folders: vec![folder.into()],
        flags: Flags::default(),
        received: Some(received),
        raw: raw.into_bytes(),
    })
}

fn lina_reply(remote: &str, thread: &str, answers: &str, received: i64) -> Change {
    message(
        remote,
        "INBOX",
        thread,
        "Lina Haddad <lina@example.com>",
        &format!("{remote}@mail.example.com"),
        answers,
        received,
        "",
    )
}

/// The Sent copy of the last sent Message, as Gmail keeps it, and its Message-ID.
fn sent_copy(fake: &Fake, thread: &str) -> (Change, String) {
    let raw = fake.script().sent.last().unwrap().0.clone();
    let text = String::from_utf8_lossy(&raw).to_string();
    let id = text
        .lines()
        .find_map(|l| l.strip_prefix("Message-ID: <"))
        .unwrap()
        .trim_end_matches('>')
        .to_string();
    let change = Change::New(RemoteMessage {
        remote_id: "sent-copy".into(),
        provider_thread: Some(thread.into()),
        folders: vec!["SENT".into()],
        flags: Flags {
            seen: true,
            ..Flags::default()
        },
        received: None,
        raw,
    });
    (change, id)
}

fn no_reply(events: &[Event]) -> Vec<ThreadId> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::NoReply { thread, .. } => Some(*thread),
            _ => None,
        })
        .collect()
}

async fn online(account: Account) -> Setup {
    let fake = Fake::new(gmail_folders());
    fake.script().send_keeps_copy = true;
    fake.page(
        vec![new(1, &["INBOX"], Flags::default(), Some("t-1"))],
        "c1",
        false,
    );
    let t = setup(account, fake).await;
    t.start();
    run_for(1).await;
    t
}

/// A new Message with "Remind me in 1 hour" leaves, and its Sent copy syncs at the next poll.
/// Returns the test's start time, the Message-ID and the Sent copy's Thread.
async fn sent_with_reminder(t: &mut Setup) -> (i64, String, ThreadId) {
    let start = unix_now();
    let watch = Watch {
        remind_at: Some(start + HOUR),
        ..Watch::default()
    };
    t.engine
        .send_watched(t.account, draft("Gate"), None, None, watch, None)
        .await
        .unwrap();
    run_for(11).await;
    assert_eq!(t.fake.script().sent.len(), 1);
    let (copy, id) = sent_copy(&t.fake, "t-9");
    t.fake.page(vec![copy], "c2", false);
    run_for(60).await;
    let thread = t.find_remote("sent-copy").await.0;
    (start, id, thread)
}

#[tokio::test(start_paused = true)]
async fn no_reply_by_the_time_brings_the_thread_back() {
    let mut t = online(gmail_account()).await;
    let (_, _, thread) = sent_with_reminder(&mut t).await;
    run_for(3000).await;
    assert!(no_reply(&t.events()).is_empty(), "not before its time");
    assert!(t.engine.reminders().await.unwrap().is_empty());
    run_for(700).await;
    assert_eq!(no_reply(&t.events()), vec![thread]);
    let reminders = t.engine.reminders().await.unwrap();
    assert_eq!(reminders.len(), 1);
    assert_eq!(
        (reminders[0].thread, reminders[0].subject.as_str()),
        (thread, "Gate")
    );
    // Once only.
    run_for(600).await;
    assert!(no_reply(&t.events()).is_empty());

    // Archive is "done": the reminder ends.
    t.engine.archive(thread).await.unwrap();
    assert!(t.engine.reminders().await.unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_reply_from_someone_else_ends_the_reminder_silently() {
    let mut t = online(gmail_account()).await;
    let (start, id, _) = sent_with_reminder(&mut t).await;
    t.fake
        .page(vec![lina_reply("r1", "t-9", &id, start + 600)], "c3", false);
    run_for(3800).await;
    assert!(no_reply(&t.events()).is_empty());
    assert!(t.engine.reminders().await.unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_reply_after_it_fired_takes_the_thread_out_again() {
    let mut t = online(gmail_account()).await;
    let (start, id, thread) = sent_with_reminder(&mut t).await;
    run_for(3700).await;
    assert_eq!(no_reply(&t.events()), vec![thread]);
    t.fake.page(
        vec![lina_reply("r1", "t-9", &id, start + 2 * HOUR)],
        "c3",
        false,
    );
    run_for(70).await;
    assert!(t.engine.reminders().await.unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn the_persons_own_mail_and_machine_mail_are_no_reply() {
    let mut account = gmail_account();
    account.identities = vec![Identity {
        address: Address {
            name: Some("Support".into()),
            email: "help@example.org".into(),
        },
        hosted: None,
    }];
    let mut t = online(account).await;
    let (start, id, thread) = sent_with_reminder(&mut t).await;
    let own = message(
        "own",
        "SENT",
        "t-9",
        "Support <Help@Example.org>",
        "own@example.org",
        &id,
        start + 300,
        "",
    );
    let away = message(
        "away",
        "INBOX",
        "t-9",
        "Lina Haddad <lina@example.com>",
        "away@mail.example.com",
        &id,
        start + 400,
        "Auto-Submitted: auto-replied\r\n",
    );
    t.fake.page(vec![own, away], "c3", false);
    run_for(3700).await;
    assert_eq!(no_reply(&t.events()), vec![thread]);
}

#[tokio::test(start_paused = true)]
async fn a_reminder_of_a_reply_watches_the_thread_it_answers() {
    let mut t = online(gmail_account()).await;
    let start = unix_now();
    let original = t.message_id(1).await;
    let watch = Watch {
        remind_at: Some(start + HOUR),
        ..Watch::default()
    };
    t.engine
        .send_watched(
            t.account,
            draft("Re: Gate"),
            Some(original),
            None,
            watch,
            None,
        )
        .await
        .unwrap();
    run_for(11).await;
    // Lina writes again in the thread; her earlier message is no reply.
    t.fake.page(
        vec![lina_reply(
            "r1",
            "t-1",
            "msg-1@mail.example.com",
            start + 900,
        )],
        "c2",
        false,
    );
    run_for(3800).await;
    assert!(no_reply(&t.events()).is_empty());
    assert!(t.engine.reminders().await.unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn the_thread_the_reply_answers_comes_back_when_no_one_writes() {
    let mut t = online(gmail_account()).await;
    let start = unix_now();
    let original = t.message_id(1).await;
    let thread = t.find(1).await.0;
    let watch = Watch {
        remind_at: Some(start + HOUR),
        ..Watch::default()
    };
    t.engine
        .send_watched(
            t.account,
            draft("Re: Gate"),
            Some(original),
            None,
            watch,
            None,
        )
        .await
        .unwrap();
    run_for(3800).await;
    assert_eq!(no_reply(&t.events()), vec![thread]);
}

#[tokio::test(start_paused = true)]
async fn undo_takes_the_reminder_with_it() {
    let mut t = online(gmail_account()).await;
    let watch = Watch {
        remind_at: Some(unix_now() + 60),
        ..Watch::default()
    };
    let id = t
        .engine
        .send_watched(t.account, draft("Gate"), None, None, watch, None)
        .await
        .unwrap();
    t.engine.undo(id).await.unwrap();
    run_for(600).await;
    assert!(no_reply(&t.events()).is_empty());
    assert!(t.engine.reminders().await.unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_reminder_due_while_hyperbox_was_closed_fires_after_the_first_sync() {
    let fake = Fake::new(gmail_folders());
    fake.script().send_keeps_copy = true;
    let dir = tempfile::tempdir().unwrap();
    let queue = dir.path().join("queue.sqlite3");
    let start = unix_now();
    let account = {
        let engine = Engine::open(file_store(&dir), &queue, DEFAULT_UNDO_WINDOW)
            .await
            .unwrap();
        let account = engine.add_account(gmail_account()).await.unwrap();
        engine
            .start(account, Session::single(fake.clone()), DEFAULT_POLL)
            .unwrap();
        run_for(1).await;
        let watch = Watch {
            remind_at: Some(start + HOUR),
            ..Watch::default()
        };
        engine
            .send_watched(account, draft("Gate"), None, None, watch, None)
            .await
            .unwrap();
        run_for(11).await;
        let (copy, _) = sent_copy(&fake, "t-9");
        fake.page(vec![copy], "c2", false);
        run_for(60).await;
        engine.shutdown().await;
        account
    };
    // Closed past the time.
    run_for(2 * HOUR as u64).await;
    // The first sync is slow: nothing fires before it.
    fake.script().sync_delay = Some(std::time::Duration::from_secs(30));
    let engine = Engine::open(file_store(&dir), &queue, DEFAULT_UNDO_WINDOW)
        .await
        .unwrap();
    // A new engine's wall time starts from the real clock again.
    engine.advance_clock(std::time::Duration::from_secs(2 * HOUR as u64));
    let mut events = engine.events();
    engine
        .start(account, Session::single(fake.clone()), DEFAULT_POLL)
        .unwrap();
    run_for(20).await;
    assert!(
        engine.reminders().await.unwrap().is_empty(),
        "not before a sync"
    );
    run_for(20).await;
    assert_eq!(engine.reminders().await.unwrap().len(), 1);
    let mut fired = 0;
    while let Ok(e) = events.try_recv() {
        fired += usize::from(matches!(e, Event::NoReply { .. }));
    }
    assert_eq!(fired, 1);
}

#[tokio::test(start_paused = true)]
async fn a_reply_that_came_while_hyperbox_was_closed_wins_over_the_reminder() {
    let fake = Fake::new(gmail_folders());
    fake.script().send_keeps_copy = true;
    let dir = tempfile::tempdir().unwrap();
    let queue = dir.path().join("queue.sqlite3");
    let start = unix_now();
    let (account, id) = {
        let engine = Engine::open(file_store(&dir), &queue, DEFAULT_UNDO_WINDOW)
            .await
            .unwrap();
        let account = engine.add_account(gmail_account()).await.unwrap();
        engine
            .start(account, Session::single(fake.clone()), DEFAULT_POLL)
            .unwrap();
        run_for(1).await;
        let watch = Watch {
            remind_at: Some(start + HOUR),
            ..Watch::default()
        };
        engine
            .send_watched(account, draft("Gate"), None, None, watch, None)
            .await
            .unwrap();
        run_for(11).await;
        let (copy, id) = sent_copy(&fake, "t-9");
        fake.page(vec![copy], "c2", false);
        run_for(60).await;
        engine.shutdown().await;
        (account, id)
    };
    run_for(2 * HOUR as u64).await;
    fake.page(
        vec![lina_reply("r1", "t-9", &id, start + HOUR / 2)],
        "c3",
        false,
    );
    let engine = Engine::open(file_store(&dir), &queue, DEFAULT_UNDO_WINDOW)
        .await
        .unwrap();
    engine.advance_clock(std::time::Duration::from_secs(2 * HOUR as u64));
    let mut events = engine.events();
    engine
        .start(account, Session::single(fake.clone()), DEFAULT_POLL)
        .unwrap();
    run_for(120).await;
    assert!(engine.reminders().await.unwrap().is_empty());
    while let Ok(e) = events.try_recv() {
        assert!(!matches!(e, Event::NoReply { .. }), "{e:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn offline_at_its_time_it_waits_for_a_sync() {
    let mut t = online(gmail_account()).await;
    let (_, _, thread) = sent_with_reminder(&mut t).await;
    t.fake.script().down = Some(Error::Offline("no network".into()));
    run_for(3800).await;
    assert!(
        no_reply(&t.events()).is_empty(),
        "the store may miss a reply"
    );
    t.fake.script().down = None;
    t.engine.wake(t.account);
    run_for(120).await;
    assert_eq!(no_reply(&t.events()), vec![thread]);
}

/// Message 1 is Lina's in thread t-1; a reply to it is scheduled in 10 minutes and cancels
/// when someone replies first.
async fn scheduled_reply(t: &Setup) -> (i64, hyperbox_sync::OutboxId) {
    let start = unix_now();
    let original: MessageId = t.message_id(1).await;
    let watch = Watch {
        cancel_on_reply: true,
        ..Watch::default()
    };
    let id = t
        .engine
        .send_watched(
            t.account,
            draft("Re: Gate"),
            Some(original),
            Some(start + 600),
            watch,
            None,
        )
        .await
        .unwrap();
    (start, id)
}

/// The Outbox says which scheduled mail cancels if someone replies: the Scheduled reader says so.
#[tokio::test(start_paused = true)]
async fn the_outbox_marks_a_scheduled_reply_that_cancels() {
    let t = online(gmail_account()).await;
    let (start, id) = scheduled_reply(&t).await;
    let plain = t
        .engine
        .send_watched(
            t.account,
            draft("Re: Gate"),
            Some(t.message_id(1).await),
            Some(start + 600),
            Watch::default(),
            None,
        )
        .await
        .unwrap();
    let outbox = t.engine.outbox().await.unwrap();
    let cancels = |wanted| {
        outbox
            .iter()
            .find(|m| m.id == wanted)
            .map(|m| m.cancel_on_reply)
    };
    assert_eq!(cancels(id), Some(true));
    assert_eq!(cancels(plain), Some(false));
}

#[tokio::test(start_paused = true)]
async fn a_scheduled_reply_stays_when_someone_replies_first() {
    let mut t = online(gmail_account()).await;
    let (start, id) = scheduled_reply(&t).await;
    t.fake.page(
        vec![lina_reply(
            "r1",
            "t-1",
            "msg-1@mail.example.com",
            start + 30,
        )],
        "c2",
        false,
    );
    run_for(70).await;
    let replied: Vec<_> = t
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::RepliedFirst(r) => Some(r),
            _ => None,
        })
        .collect();
    assert_eq!(replied.len(), 1);
    assert_eq!(
        (replied[0].outbox, replied[0].subject.as_str()),
        (id, "Re: Gate")
    );
    assert_eq!(replied[0].from.email, "lina@example.com");
    run_for(1200).await;
    assert!(t.fake.script().sent.is_empty(), "it never leaves");
    assert_eq!(t.engine.replied_first().await.unwrap().len(), 1);
    // The app takes it back to the Drafts.
    t.engine.undo(id).await.unwrap();
    assert!(t.engine.replied_first().await.unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_scheduled_reply_leaves_at_its_time_when_no_one_replies() {
    let mut t = online(gmail_account()).await;
    let (start, _) = scheduled_reply(&t).await;
    // The person's own mail in the thread is no reply.
    t.fake.page(
        vec![message(
            "own",
            "SENT",
            "t-1",
            "Omar Nasser <omar@example.org>",
            "own@example.org",
            "msg-1@mail.example.com",
            start + 30,
            "",
        )],
        "c2",
        false,
    );
    run_for(590).await;
    assert!(t.fake.script().sent.is_empty());
    run_for(70).await;
    assert_eq!(t.fake.script().sent.len(), 1);
    assert!(
        !t.events()
            .iter()
            .any(|e| matches!(e, Event::RepliedFirst(_)))
    );
}

#[tokio::test(start_paused = true)]
async fn a_reply_found_at_the_send_time_holds_it_before_it_leaves() {
    let fake = Fake::new(gmail_folders());
    fake.script().send_keeps_copy = true;
    fake.page(
        vec![new(1, &["INBOX"], Flags::default(), Some("t-1"))],
        "c1",
        false,
    );
    let dir = tempfile::tempdir().unwrap();
    let queue = dir.path().join("queue.sqlite3");
    let start = unix_now();
    let account = {
        let engine = Engine::open(file_store(&dir), &queue, DEFAULT_UNDO_WINDOW)
            .await
            .unwrap();
        let account = engine.add_account(gmail_account()).await.unwrap();
        engine
            .start(account, Session::single(fake.clone()), DEFAULT_POLL)
            .unwrap();
        run_for(1).await;
        let original = engine
            .read(|s| {
                s.threads(
                    &hyperbox_core::contract::query::Query::default(),
                    hyperbox_core::contract::store::Page {
                        before: None,
                        limit: 10,
                    },
                )
            })
            .await
            .unwrap();
        let first = engine
            .read(move |s| s.thread(original[0].id))
            .await
            .unwrap()[0]
            .0
            .id;
        engine
            .send_watched(
                account,
                draft("Re: Gate"),
                Some(first),
                Some(start + 600),
                Watch {
                    cancel_on_reply: true,
                    ..Watch::default()
                },
                None,
            )
            .await
            .unwrap();
        engine.shutdown().await;
        account
    };
    // Closed past the send time; Lina replied meanwhile.
    run_for(1200).await;
    fake.page(
        vec![lina_reply(
            "r1",
            "t-1",
            "msg-1@mail.example.com",
            start + 300,
        )],
        "c2",
        false,
    );
    let engine = Engine::open(file_store(&dir), &queue, DEFAULT_UNDO_WINDOW)
        .await
        .unwrap();
    engine.advance_clock(std::time::Duration::from_secs(1200));
    engine
        .start(account, Session::single(fake.clone()), DEFAULT_POLL)
        .unwrap();
    run_for(120).await;
    assert!(
        fake.script().sent.is_empty(),
        "the start sends nothing before a sync shows the reply"
    );
    assert_eq!(engine.replied_first().await.unwrap().len(), 1);
}
