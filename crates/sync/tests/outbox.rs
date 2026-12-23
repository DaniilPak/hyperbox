//! The Outbox: undo window, scheduled send, offline, failures, the Sent copy and restarts.

use std::collections::HashSet;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hyperbox_conformance::engine::*;
use hyperbox_conformance::mail::*;
use hyperbox_conformance::store::*;
use hyperbox_core::contract::Error;
use hyperbox_core::contract::calendar::Rsvp;
use hyperbox_core::contract::model::{
    Account, AccountId, Address, CredentialRef, Draft, DraftAttachment, Flags, FolderRole, GrantId,
    Identity, MailBackend, MessageBody, MessageId, MessageMeta, ProfileId, ServiceConfig,
    SubmitBackend, ThreadId, ThreadRow,
};
use hyperbox_core::contract::query::Query;
use hyperbox_core::contract::session::Session;
use hyperbox_core::contract::source::{
    Action, Change, RemoteMessage, RemoteSummary, SentCopy, SyncCursor,
};
use hyperbox_sync::{
    DEFAULT_POLL, DEFAULT_UNDO_WINDOW, EditorDraft, Engine, Event, OutboxEnd, OutboxId, OutboxItem,
    OutboxOutcome, OutboxState, SyncedCopy, Watch,
};

fn draft() -> Draft {
    Draft {
        from: Some(Address {
            name: Some("Omar Nasser".into()),
            email: "OMAR@example.org".into(),
        }),
        to: vec![Address {
            name: None,
            email: "lina@example.com".into(),
        }],
        subject: "Boarding pass".into(),
        text: "See the attached pass.".into(),
        attachments: vec![DraftAttachment {
            name: "pass.pdf".into(),
            mime_type: "application/pdf".into(),
            data: b"%PDF-1.4 fake".to_vec(),
            content_id: None,
        }],
        ..Draft::default()
    }
}

fn outbox_states(events: &[Event], id: OutboxId) -> Vec<OutboxState> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Outbox { id: i, state, .. } if *i == id => Some(state.clone()),
            _ => None,
        })
        .collect()
}

/// The `SendFailed` events of `id`: whether each one waits for another try, and its error.
fn send_failures(events: &[Event], id: OutboxId) -> Vec<(bool, Error)> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::SendFailed {
                outbox,
                error,
                retrying,
                ..
            } if *outbox == id => Some((*retrying, error.clone())),
            _ => None,
        })
        .collect()
}

async fn online(account: Account) -> Setup {
    let gmail = account.mail.backend == MailBackend::GmailRest;
    let fake = Fake::new(if gmail {
        gmail_folders()
    } else {
        imap_folders()
    });
    fake.script().send_keeps_copy = gmail;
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

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

#[tokio::test(start_paused = true)]
async fn a_message_leaves_after_the_undo_window() {
    let mut t = online(gmail_account()).await;
    let id = t.engine.send(t.account, draft(), None, None).await.unwrap();
    run_for(9).await;
    assert!(t.fake.script().sent.is_empty());
    assert_eq!(
        t.engine.outbox().await.unwrap()[0].state,
        OutboxState::Queued
    );
    run_for(2).await;

    let (raw, thread) = t.fake.script().sent[0].clone();
    assert_eq!(t.fake.script().sent.len(), 1);
    assert_eq!(thread, None);
    let text = String::from_utf8_lossy(&raw);
    // The Account's address with the Draft's name, and a Message-ID in its domain.
    assert!(
        text.starts_with("From: Omar Nasser <omar@example.org>\r\n"),
        "{text}"
    );
    let message_id = text
        .lines()
        .find(|l| l.starts_with("Message-ID: <"))
        .unwrap();
    assert!(message_id.ends_with("@example.org>"), "{message_id}");
    assert!(text.contains("pass.pdf"));
    assert!(t.engine.outbox().await.unwrap().is_empty());
    assert_eq!(
        outbox_states(&t.events(), id),
        vec![OutboxState::Queued, OutboxState::Sending, OutboxState::Sent]
    );
    // Gmail keeps its own Sent copy.
    run_for(120).await;
    assert!(t.fake.script().appended.is_empty());
}

/// The demo dates its mail at its own fixed time (`Engine::date_mail_at`): the preview of what
/// leaves and the Date that left carry it, while the undo window still runs on wall time.
#[tokio::test(start_paused = true)]
async fn a_fixed_mail_date_dates_what_leaves_and_the_window_keeps_wall_time() {
    let t = online(gmail_account()).await;
    let fixed = 1_794_304_800;
    t.engine.date_mail_at(fixed);
    let id = t.engine.send(t.account, draft(), None, None).await.unwrap();
    let preview = t.engine.outbox_preview(id).await.unwrap();
    assert_eq!(preview.meta.date, fixed, "the preview is dated then");
    run_for(9).await;
    assert!(
        t.fake.script().sent.is_empty(),
        "the undo window runs on wall time"
    );
    run_for(2).await;
    assert_eq!(t.fake.script().sent.len(), 1);
    let how = t.engine.outbox_outcome(id).await.unwrap().map(|o| o.how);
    assert!(
        matches!(how, Some(OutboxEnd::Sent { date, .. }) if date == fixed),
        "{how:?}"
    );
    t.engine.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn a_message_from_an_identity_keeps_it_and_a_foreign_address_is_refused() {
    let mut account = gmail_account();
    account.identities = vec![Identity {
        address: Address {
            name: Some("Support".into()),
            email: "Help@Example.org".into(),
        },
        hosted: None,
    }];
    let t = online(account).await;
    let from = |email: &str| Draft {
        from: Some(Address {
            name: Some("Omar Nasser".into()),
            email: email.into(),
        }),
        ..draft()
    };
    t.engine
        .send(t.account, from("help@EXAMPLE.org"), None, None)
        .await
        .unwrap();
    run_for(11).await;
    // It must not leave from the Account's address either: nobody chose that one.
    let foreign = from("help@example.org.evil.example");
    let refused = t.engine.send(t.account, foreign, None, None).await;
    assert!(matches!(refused, Err(Error::Invalid(_))), "{refused:?}");
    run_for(11).await;
    let sent = t.fake.script().sent.clone();
    let first = String::from_utf8_lossy(&sent[0].0);
    // As the Account spells it, with the draft's name; the Message-ID stays in the Account's
    // domain.
    assert!(
        first.starts_with("From: Omar Nasser <Help@Example.org>\r\n"),
        "{first}"
    );
    assert_eq!(sent.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn undo_takes_the_message_back_before_it_leaves() {
    let mut t = online(gmail_account()).await;
    let id = t.engine.send(t.account, draft(), None, None).await.unwrap();
    run_for(5).await;
    let back = t.engine.undo(id).await.unwrap();
    assert_eq!(back.subject, "Boarding pass");
    assert_eq!(back.attachments, draft().attachments);
    run_for(120).await;
    assert!(t.fake.script().sent.is_empty());
    assert!(t.engine.outbox().await.unwrap().is_empty());
    assert_eq!(
        outbox_states(&t.events(), id),
        vec![OutboxState::Queued, OutboxState::Undone]
    );
    assert!(matches!(t.engine.undo(id).await, Err(Error::NotFound(_))));
}

#[tokio::test(start_paused = true)]
async fn hover_preserves_the_remaining_window_and_ignores_late_events() {
    let t = online(gmail_account()).await;
    let id = t.engine.send(t.account, draft(), None, None).await.unwrap();
    run_for(4).await;
    t.engine.set_undo_held(id, true).await.unwrap();
    run_for(100).await;
    t.engine.set_undo_held(id, true).await.unwrap();
    assert!(t.fake.script().sent.is_empty());
    t.engine.set_undo_held(id, false).await.unwrap();
    run_for(4).await;
    t.engine.set_undo_held(id, false).await.unwrap();
    assert!(t.fake.script().sent.is_empty());
    run_for(3).await;
    assert_eq!(t.fake.script().sent.len(), 1);
    t.engine.set_undo_held(id, true).await.unwrap();
    let next = t.engine.send(t.account, draft(), None, None).await.unwrap();
    assert!(next > id);
    assert!(matches!(
        t.engine.send_now(id).await,
        Err(Error::NotFound(_))
    ));
}

#[tokio::test(start_paused = true)]
async fn send_now_retries_the_original_reply_once() {
    let t = online(gmail_account()).await;
    let reply = t.message_id(1).await;
    t.fake
        .script()
        .send_answers
        .push_back(Err(Error::Rejected("refused".into())));
    let id = t
        .engine
        .send(t.account, draft(), Some(reply), None)
        .await
        .unwrap();
    t.engine.set_undo_held(id, true).await.unwrap();
    run_for(20).await;
    t.engine.send_now(id).await.unwrap();
    t.engine.set_undo_held(id, false).await.unwrap();
    run_for(1).await;
    let failed = &t.engine.outbox().await.unwrap()[0];
    assert_eq!(failed.id, id);
    assert!(matches!(failed.state, OutboxState::Failed(_)));
    t.engine.send_now(id).await.unwrap();
    run_for(3).await;
    assert!(t.engine.outbox().await.unwrap().is_empty());
    let server = t.fake.script();
    assert_eq!(server.sent.len(), 1);
    assert_eq!(server.sent[0].1.as_deref(), Some("t-1"));
    assert!(String::from_utf8_lossy(&server.sent[0].0).contains("pass.pdf"));
}

#[tokio::test(start_paused = true)]
async fn send_all_uses_current_state_when_a_queued_delivery_just_became_unconfirmed() {
    let t = online(gmail_account()).await;
    t.fake
        .script()
        .send_answers
        .push_back(Err(Error::SendUnconfirmed));
    let first = t.engine.send(t.account, draft(), None, None).await.unwrap();
    let second = t.engine.send(t.account, draft(), None, None).await.unwrap();
    t.engine.set_undo_held(second, true).await.unwrap();
    // The quit dialog saw two queued messages. The first then lost its acknowledgment.
    let snapshot = t.engine.outbox().await.unwrap();
    assert_eq!(snapshot.len(), 2);
    assert!(snapshot.iter().all(|m| m.state == OutboxState::Queued));
    run_for(12).await;
    assert_eq!(t.fake.calls("send").len(), 1);

    t.engine.send_all_queued_now().await.unwrap();
    t.engine.set_undo_held(second, false).await.unwrap();
    run_for(12).await;
    let remaining = t.engine.outbox().await.unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, first);
    assert_eq!(
        remaining[0].state,
        OutboxState::Failed(Error::SendUnconfirmed.to_string())
    );
    assert_eq!(t.fake.calls("send").len(), 2);
    assert_eq!(t.fake.script().sent.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn quitting_after_send_now_offline_keeps_one_due_message() {
    let fake = Fake::new(gmail_folders());
    fake.script().down = Some(Error::Offline("disconnected".into()));
    let dir = tempfile::tempdir().unwrap();
    let queue = dir.path().join("queue");
    let (account, id) = {
        let engine = Engine::open(file_store(&dir), &queue, DEFAULT_UNDO_WINDOW)
            .await
            .unwrap();
        let account = engine.add_account(gmail_account()).await.unwrap();
        engine
            .start(account, Session::single(fake.clone()), DEFAULT_POLL)
            .unwrap();
        let id = engine.send(account, draft(), None, None).await.unwrap();
        engine.set_undo_held(id, true).await.unwrap();
        engine.send_all_queued_now().await.unwrap();
        engine.set_undo_held(id, false).await.unwrap();
        run_for(1).await;
        engine.shutdown().await;
        (account, id)
    };
    let engine = Engine::open(file_store(&dir), &queue, DEFAULT_UNDO_WINDOW)
        .await
        .unwrap();
    assert_eq!(engine.outbox().await.unwrap()[0].id, id);
    engine
        .start(account, Session::single(fake.clone()), DEFAULT_POLL)
        .unwrap();
    run_for(10).await;
    assert!(fake.script().sent.is_empty());
    fake.script().down = None;
    engine.wake(account);
    run_for(60).await;
    assert_eq!(fake.script().sent.len(), 1);
    assert!(engine.outbox().await.unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn quitting_while_the_server_acknowledges_keeps_the_message_for_review() {
    let fake = Fake::new(gmail_folders());
    fake.script().send_delay = Some(std::time::Duration::from_secs(600));
    let dir = tempfile::tempdir().unwrap();
    let queue = dir.path().join("queue");
    let engine = Engine::open(file_store(&dir), &queue, DEFAULT_UNDO_WINDOW)
        .await
        .unwrap();
    let account = engine.add_account(gmail_account()).await.unwrap();
    engine
        .start(account, Session::single(fake.clone()), DEFAULT_POLL)
        .unwrap();
    let id = engine.send(account, draft(), None, None).await.unwrap();
    engine.send_now(id).await.unwrap();
    run_for(3).await;
    assert_eq!(fake.script().sent.len(), 1);
    assert!(matches!(engine.send_now(id).await, Err(Error::Invalid(_))));
    engine.shutdown().await;
    let reopened = Engine::open(file_store(&dir), &queue, DEFAULT_UNDO_WINDOW)
        .await
        .unwrap();
    assert_eq!(
        reopened.outbox().await.unwrap()[0].state,
        OutboxState::Failed(Error::SendUnconfirmed.to_string())
    );
    reopened
        .start(account, Session::single(fake.clone()), DEFAULT_POLL)
        .unwrap();
    run_for(600).await;
    assert_eq!(fake.script().sent.len(), 1);
    assert_eq!(
        reopened.undo(id).await.unwrap().attachments,
        draft().attachments
    );
}

#[tokio::test(start_paused = true)]
async fn a_scheduled_message_leaves_at_its_time() {
    let t = online(gmail_account()).await;
    let at = unix_now() + 3600;
    t.engine
        .send(t.account, draft(), None, Some(at))
        .await
        .unwrap();
    let listed = t.engine.outbox().await.unwrap();
    assert_eq!(listed[0].send_at, at);
    assert_eq!(listed[0].subject, "Boarding pass");
    run_for(3590).await;
    assert!(t.fake.script().sent.is_empty());
    run_for(20).await;
    assert_eq!(t.fake.script().sent.len(), 1);
}

/// Send later with Hyperbox closed at the time: the Message leaves as soon as it opens again.
#[tokio::test(start_paused = true)]
async fn a_scheduled_message_whose_time_passed_while_closed_leaves_at_start() {
    let fake = Fake::new(gmail_folders());
    let dir = tempfile::tempdir().unwrap();
    let queue = dir.path().join("queue.sqlite3");
    let at = unix_now() + 600;
    let account = {
        let engine = Engine::open(file_store(&dir), &queue, DEFAULT_UNDO_WINDOW)
            .await
            .unwrap();
        let account = engine.add_account(gmail_account()).await.unwrap();
        engine.send(account, draft(), None, Some(at)).await.unwrap();
        assert!(engine.outbox().await.unwrap()[0].scheduled);
        engine.shutdown().await;
        account
    };
    let engine = Engine::open(file_store(&dir), &queue, DEFAULT_UNDO_WINDOW)
        .await
        .unwrap();
    // It opens an hour later: the time passed while it was closed.
    engine.advance_clock(std::time::Duration::from_secs(3600));
    let waiting = engine.outbox().await.unwrap();
    assert!(!waiting[0].scheduled, "its time has passed: it is due");
    engine
        .start(account, Session::single(fake.clone()), DEFAULT_POLL)
        .unwrap();
    run_for(2).await;
    assert_eq!(fake.script().sent.len(), 1);
    assert!(engine.outbox().await.unwrap().is_empty());
}

/// Offline at the time (no network, so no send): the lists hear that the Message is due, and
/// move it from Scheduled to the Outbox then, not at the next Outbox change.
#[tokio::test(start_paused = true)]
async fn a_scheduled_message_offline_at_its_time_moves_to_the_outbox_then() {
    let mut t = online(gmail_account()).await;
    t.fake.script().down = Some(Error::Offline("network down".into()));
    let id = t
        .engine
        .send(t.account, draft(), None, Some(unix_now() + 600))
        .await
        .unwrap();
    run_for(590).await;
    t.events();
    assert!(t.engine.outbox().await.unwrap()[0].scheduled);
    run_for(15).await;
    assert_eq!(outbox_states(&t.events(), id), [OutboxState::Queued]);
    let waiting = t.engine.outbox().await.unwrap();
    assert!(!waiting[0].scheduled && waiting[0].state == OutboxState::Queued);
    assert!(t.fake.script().sent.is_empty());
}

#[tokio::test(start_paused = true)]
async fn only_a_message_with_a_send_time_to_come_is_scheduled() {
    let t = online(gmail_account()).await;
    let later = t
        .engine
        .send(t.account, draft(), None, Some(unix_now() + 3600))
        .await
        .unwrap();
    let now = t.engine.send(t.account, draft(), None, None).await.unwrap();
    let listed = t.engine.outbox().await.unwrap();
    let scheduled = |id| listed.iter().find(|m| m.id == id).unwrap().scheduled;
    assert!(scheduled(later));
    assert!(!scheduled(now), "the undo window is not a schedule");
}

#[tokio::test(start_paused = true)]
async fn a_new_time_moves_a_scheduled_message() {
    let t = online(gmail_account()).await;
    let id = t
        .engine
        .send(t.account, draft(), None, Some(unix_now() + 3600))
        .await
        .unwrap();
    let sooner = unix_now() + 60;
    t.engine.reschedule(id, sooner).await.unwrap();
    let listed = t.engine.outbox().await.unwrap();
    assert_eq!(listed[0].send_at, sooner);
    assert!(listed[0].scheduled);
    run_for(50).await;
    assert!(t.fake.script().sent.is_empty());
    run_for(20).await;
    assert_eq!(t.fake.script().sent.len(), 1);
    assert!(matches!(
        t.engine.reschedule(id, sooner + 600).await,
        Err(Error::NotFound(_))
    ));
}

#[tokio::test(start_paused = true)]
async fn a_message_in_its_undo_window_can_be_scheduled_instead() {
    let t = online(gmail_account()).await;
    let id = t.engine.send(t.account, draft(), None, None).await.unwrap();
    t.engine.reschedule(id, unix_now() + 3600).await.unwrap();
    assert!(t.engine.outbox().await.unwrap()[0].scheduled);
    run_for(60).await;
    assert!(t.fake.script().sent.is_empty(), "it waits for its new time");
}

/// "Send now and quit" sends what waits for the undo window, not what waits for its time.
#[tokio::test(start_paused = true)]
async fn send_all_now_leaves_scheduled_mail_for_its_time() {
    let t = online(gmail_account()).await;
    let later = t
        .engine
        .send(t.account, draft(), None, Some(unix_now() + 3600))
        .await
        .unwrap();
    t.engine.send(t.account, draft(), None, None).await.unwrap();
    t.engine.send_all_queued_now().await.unwrap();
    run_for(2).await;
    assert_eq!(t.fake.script().sent.len(), 1);
    let left = t.engine.outbox().await.unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].id, later);
    assert!(left[0].scheduled);
}

#[tokio::test(start_paused = true)]
async fn the_undo_window_follows_the_setting_and_zero_sends_at_once() {
    let t = online(gmail_account()).await;
    t.engine.set_undo_window(std::time::Duration::ZERO);
    t.engine.send(t.account, draft(), None, None).await.unwrap();
    run_for(1).await;
    assert_eq!(t.fake.script().sent.len(), 1, "Off: no undo window");

    t.engine.set_undo_window(std::time::Duration::from_secs(30));
    t.engine.send(t.account, draft(), None, None).await.unwrap();
    run_for(25).await;
    assert_eq!(t.fake.script().sent.len(), 1);
    run_for(10).await;
    assert_eq!(t.fake.script().sent.len(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_rejected_send_fails_and_is_not_retried() {
    let mut t = online(gmail_account()).await;
    t.fake
        .script()
        .send_answers
        .push_back(Err(Error::Rejected("recipient refused".into())));
    let id = t.engine.send(t.account, draft(), None, None).await.unwrap();
    run_for(600).await;
    assert_eq!(t.fake.calls("send").len(), 1);
    let failed = OutboxState::Failed("refused by the server: recipient refused".into());
    assert_eq!(t.engine.outbox().await.unwrap()[0].state, failed);
    let events = t.events();
    assert_eq!(
        outbox_states(&events, id),
        vec![OutboxState::Queued, OutboxState::Sending, failed]
    );
    // The usage data reads the error's kind from this event; the Outbox state has only text.
    assert_eq!(
        send_failures(&events, id),
        vec![(false, Error::Rejected("recipient refused".into()))]
    );
    // The app takes the failed Message back as a Draft.
    assert_eq!(t.engine.undo(id).await.unwrap().subject, "Boarding pass");
}

#[tokio::test(start_paused = true)]
async fn offline_holds_the_outbox_and_sends_once_later() {
    let mut t = online(gmail_account()).await;
    t.fake.script().down = Some(Error::Offline("network down".into()));
    let id = t.engine.send(t.account, draft(), None, None).await.unwrap();
    run_for(120).await;
    assert!(t.fake.calls("send").len() >= 2, "it tried and backs off");
    let failures = send_failures(&t.events(), id);
    assert!(
        !failures.is_empty()
            && failures
                .iter()
                .all(|(retrying, e)| *retrying && matches!(e, Error::Offline(_))),
        "{failures:?}"
    );
    assert!(t.fake.script().sent.is_empty());
    assert_eq!(
        t.engine.outbox().await.unwrap()[0].state,
        OutboxState::Queued
    );
    t.fake.script().down = None;
    run_for(600).await;
    assert_eq!(t.fake.script().sent.len(), 1);
    assert!(t.engine.outbox().await.unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn imap_appends_the_sent_copy_and_a_failed_append_never_sends_again() {
    let t = online(imap_account()).await;
    t.fake.script().append_answers.push_back(Err(Error::Server {
        message: "busy".into(),
        retry_after: Some(30),
    }));
    t.engine.send(t.account, draft(), None, None).await.unwrap();
    run_for(11).await;
    assert_eq!(t.fake.calls("append").len(), 1);
    run_for(60).await;
    let s = t.fake.script();
    assert_eq!(s.sent.len(), 1);
    assert_eq!(s.appended.len(), 1);
    let (folder, raw, flags) = &s.appended[0];
    assert_eq!(folder, "Sent");
    assert_eq!(raw, &s.sent[0].0);
    assert_eq!(
        *flags,
        Flags {
            seen: true,
            ..Flags::default()
        }
    );
}

/// Gmail over IMAP: Gmail's SMTP saves the Sent copy and does not name it. The submission
/// says so ([`SentCopy::ServerKept`] without an id), so the engine appends none (contract v14a).
#[tokio::test(start_paused = true)]
async fn imap_without_sent_copy_appends_nothing() {
    let fake = Fake::new(imap_folders());
    let store = Box::new(hyperbox_store::SqliteStore::in_memory().unwrap());
    let t = setup_on(imap_account(), fake.clone(), store).await;
    t.start();
    run_for(1).await;
    fake.script()
        .send_answers
        .push_back(Ok(SentCopy::ServerKept(None)));
    t.engine.send(t.account, draft(), None, None).await.unwrap();
    run_for(120).await;
    assert!(t.engine.outbox().await.unwrap().is_empty());
    let s = fake.script();
    assert_eq!(s.sent.len(), 1);
    assert!(s.appended.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_reply_keeps_the_provider_thread_and_marks_the_message_answered() {
    let t = online(gmail_account()).await;
    let reply = t.message_id(1).await;
    let mut d = draft();
    d.in_reply_to = Some("msg-1@mail.example.com".into());
    d.references = vec!["msg-1@mail.example.com".into()];
    t.engine
        .send(t.account, d, Some(reply), None)
        .await
        .unwrap();
    run_for(11).await;
    assert_eq!(t.fake.script().sent[0].1.as_deref(), Some("t-1"));
    assert!(t.find(1).await.1.flags.answered);
    assert!(t.fake.script().applied.iter().any(|a| matches!(
        a,
        Action::SetFlags { remote_id, changes } if remote_id == "m1" && changes.answered == Some(true)
    )));
}

#[tokio::test(start_paused = true)]
async fn a_draft_that_cannot_be_built_is_refused_at_once() {
    let t = online(gmail_account()).await;
    let mut d = draft();
    d.to = vec![Address {
        name: None,
        email: "bad\r\nBcc: x@example.com".into(),
    }];
    assert!(matches!(
        t.engine.send(t.account, d, None, None).await,
        Err(Error::Invalid(_))
    ));
    assert!(t.engine.outbox().await.unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn the_outbox_survives_a_restart() {
    let fake = Fake::new(gmail_folders());
    let dir = tempfile::tempdir().unwrap();
    let queue = dir.path().join("queue.sqlite3");
    let at = unix_now() + 600;
    let account = {
        let engine = Engine::open(file_store(&dir), &queue, DEFAULT_UNDO_WINDOW)
            .await
            .unwrap();
        let account = engine.add_account(gmail_account()).await.unwrap();
        engine.send(account, draft(), None, Some(at)).await.unwrap();
        account
    };
    let engine = Engine::open(file_store(&dir), &queue, DEFAULT_UNDO_WINDOW)
        .await
        .unwrap();
    assert_eq!(engine.outbox().await.unwrap()[0].send_at, at);
    engine
        .start(account, Session::single(fake.clone()), DEFAULT_POLL)
        .unwrap();
    run_for(590).await;
    assert!(fake.script().sent.is_empty());
    run_for(20).await;
    assert_eq!(fake.script().sent.len(), 1);
    let text = String::from_utf8_lossy(&fake.script().sent[0].0).to_string();
    assert!(text.contains("pass.pdf"), "attachments survive the restart");
}

#[tokio::test(start_paused = true)]
async fn the_undo_window_ends_on_time_during_a_long_first_sync() {
    let fake = Fake::new(gmail_folders());
    fake.script().sync_delay = Some(std::time::Duration::from_secs(5));
    for n in 1..=4 {
        fake.page(vec![inbox(n)], &format!("c{n}"), n < 4);
    }
    let t = setup(gmail_account(), fake.clone()).await;
    t.start();
    run_for(1).await;
    // The undo window ends at 11 s; the sync pages come at 5, 10, 15 and 20 s.
    t.engine.send(t.account, draft(), None, None).await.unwrap();
    run_for(16).await;
    assert_eq!(fake.script().sent.len(), 1, "sent between two pages");
    assert_eq!(fake.calls("sync").len(), 3, "the sync is not done yet");
    run_for(10).await;
    assert_eq!(
        t.threads(hyperbox_core::contract::query::Query::default())
            .await
            .len(),
        4
    );
}

#[tokio::test(start_paused = true)]
async fn sent_is_reported_once_the_server_took_it_even_when_the_store_fails_after() {
    let store = FailingStore::new();
    let message_fails = store.message_fails.clone();
    let fake = Fake::new(gmail_folders());
    fake.script().send_keeps_copy = true;
    fake.page(
        vec![new(1, &["INBOX"], Flags::default(), Some("t-1"))],
        "c1",
        false,
    );
    let mut t = setup_on(gmail_account(), fake.clone(), Box::new(store)).await;
    t.start();
    run_for(1).await;
    let reply = t.message_id(1).await;
    let id = t
        .engine
        .send(t.account, draft(), Some(reply), None)
        .await
        .unwrap();
    *message_fails.lock().unwrap() = true;
    run_for(11).await;

    assert_eq!(fake.script().sent.len(), 1);
    assert_eq!(
        outbox_states(&t.events(), id),
        vec![OutboxState::Queued, OutboxState::Sending, OutboxState::Sent]
    );
    assert!(t.engine.outbox().await.unwrap().is_empty());
    run_for(600).await;
    assert_eq!(fake.script().sent.len(), 1, "never sent again");
}

#[tokio::test(start_paused = true)]
async fn a_failing_outbox_does_not_stop_new_mail() {
    let fake = Fake::new(gmail_folders());
    let t = setup(gmail_account(), fake.clone()).await;
    t.start();
    run_for(1).await;
    // SMTP 451 again and again: the Message stays in the Outbox.
    fake.script().send_answers.extend((0..50).map(|_| {
        Err(Error::Server {
            message: "451 try again later".into(),
            retry_after: Some(30),
        })
    }));
    t.engine.send(t.account, draft(), None, None).await.unwrap();
    run_for(20).await;
    assert!(!fake.calls("send").is_empty());
    // New mail keeps coming while the Outbox fails.
    fake.page(vec![inbox(5)], "c2", false);
    run_for(120).await;
    assert_eq!(t.find(5).await.1.subject, "Gate change 5");
    assert_eq!(
        t.engine.outbox().await.unwrap()[0].state,
        OutboxState::Queued
    );
}

#[tokio::test(start_paused = true)]
async fn a_store_failure_on_the_answered_flag_still_completes_the_send() {
    let store = FailingStore::new();
    let flags_fail = store.flags_fail.clone();
    let fake = Fake::new(gmail_folders());
    fake.script().send_keeps_copy = true;
    fake.page(
        vec![new(1, &["INBOX"], Flags::default(), Some("t-1"))],
        "c1",
        false,
    );
    let mut t = setup_on(gmail_account(), fake.clone(), Box::new(store)).await;
    t.start();
    run_for(1).await;
    let reply = t.message_id(1).await;
    let id = t
        .engine
        .send(t.account, draft(), Some(reply), None)
        .await
        .unwrap();
    *flags_fail.lock().unwrap() = true;
    run_for(11).await;

    assert_eq!(
        outbox_states(&t.events(), id),
        vec![OutboxState::Queued, OutboxState::Sending, OutboxState::Sent]
    );
    assert!(t.engine.outbox().await.unwrap().is_empty());
    // The answered flag was committed with the send: the server gets it.
    assert!(fake.remote("m1").unwrap().flags.answered);
    run_for(600).await;
    assert_eq!(fake.script().sent.len(), 1, "never sent again");
}

/// The server's copy of `raw` as headers only, in `folder` (the sync brings the body later).
fn copy_without_body(fake: &Fake, remote: &str, raw: &[u8], folder: &str) -> Change {
    let text = String::from_utf8(raw.to_vec()).unwrap();
    let (head, _) = text.split_once("\r\n\r\n").unwrap();
    fake.script().bodies.insert(remote.into(), raw.to_vec());
    Change::Summary(RemoteSummary {
        arrived: false,
        remote_id: remote.into(),
        provider_thread: None,
        folders: vec![folder.into()],
        flags: Flags::default(),
        received: None,
        headers: format!("{head}\r\n\r\n").into_bytes(),
        snippet: "Line one Line two".into(),
        size: raw.len() as u64,
    })
}

async fn stored_body(t: &Setup, remote: &str) -> (MessageMeta, MessageBody) {
    let (_, meta) = t.find_remote(remote).await;
    let id = meta.id;
    let (_, meta, body) = t.engine.read(move |s| s.message(id)).await.unwrap();
    (meta, body)
}

/// The copy that SMTP's append put in Sent reads as the bytes that left, before any download;
/// a Message in another Folder with the same Message-ID (one sent back) downloads as before. A
/// sent Message with files downloads its body as before, and lists its files at once.
#[tokio::test(start_paused = true)]
async fn the_sent_copy_has_the_body_of_the_bytes_that_left() {
    let t = online(imap_account()).await;
    t.fake.script().body_delay = Some(std::time::Duration::from_secs(24 * 3600));
    let text = Draft {
        text: "Hello Sara,\nLine one\nLine two\n\nAfter a blank line".into(),
        html: Some(
            "<div dir=\"auto\">Hello Sara,</div><div dir=\"auto\">Line one<br>Line two</div>\
             <div dir=\"auto\"><br></div><div dir=\"auto\">After a blank line</div>"
                .into(),
        ),
        attachments: Vec::new(),
        ..draft()
    };
    t.engine.send(t.account, text, None, None).await.unwrap();
    t.engine.send(t.account, draft(), None, None).await.unwrap();
    run_for(11).await;
    let (text_raw, files_raw) = {
        let s = t.fake.script();
        (s.sent[0].0.clone(), s.sent[1].0.clone())
    };
    let changes = vec![
        copy_without_body(&t.fake, "sent-1", &text_raw, "Sent"),
        copy_without_body(&t.fake, "back-1", &text_raw, "INBOX"),
        copy_without_body(&t.fake, "sent-2", &files_raw, "Sent"),
    ];
    t.fake.page(changes, "c2", false);
    run_for(120).await;

    let (_, want) = hyperbox_mime::parse(&text_raw, t.account, "sent-1", None).unwrap();
    let (_, body) = stored_body(&t, "sent-1").await;
    assert!(!body.missing, "the Sent copy has its body");
    assert_eq!((&body.text, &body.html), (&want.text, &want.html));
    assert!(
        body.text
            .unwrap()
            .contains("Line one\r\nLine two\r\n\r\nAfter")
    );

    let (_, back) = stored_body(&t, "back-1").await;
    assert!(back.missing, "a Message outside Sent keeps its own body");
    let (meta, files) = stored_body(&t, "sent-2").await;
    assert!(files.missing, "a sent Message with files downloads");
    let (sent, _) = hyperbox_mime::parse(&files_raw, t.account, "sent-2", None).unwrap();
    assert_eq!(meta.attachments, sent.attachments, "the files that left");
    assert!(t.fake.script().body_ids.is_empty());
}

/// The thread row of the stored Message `remote`, and the Message.
async fn row_of(t: &Setup, remote: &str) -> (ThreadRow, MessageMeta) {
    let (thread, meta) = t.find_remote(remote).await;
    let row = (t.threads(Query::default()).await.into_iter())
        .find(|row| row.id == thread)
        .unwrap();
    (row, meta)
}

/// A reply with its quote, as the composer writes it.
fn quoted() -> Draft {
    Draft {
        text: "Push it to 10:30, please.\n\n\
               On Mon, 9 Nov 2026 at 09:41, Lina Haddad <lina@example.com> wrote:\n\
               > The gate moved to B1."
            .into(),
        ..draft()
    }
}

/// Bodies come only when a reader asks: what the sync saved stays as it saved it.
fn reader_only(fake: &Fake) {
    fake.script().prefetch_busy_until =
        Some(tokio::time::Instant::now() + Duration::from_secs(24 * 3600));
}

/// The server's copy of a Message you sent comes with the server's preview (Gmail's keeps the
/// quote that Hyperbox's leaves out). It gets the preview of the bytes that left, with or
/// without files, so its thread's list row keeps the preview it had while the Message left. A
/// Message in another Folder with the same Message-ID (one sent back to you) keeps its own
/// preview and lists no files before its body comes.
#[tokio::test(start_paused = true)]
async fn the_sent_copy_gets_the_sent_snippet() {
    let t = online(gmail_account()).await;
    reader_only(&t.fake);
    let text = Draft {
        attachments: Vec::new(),
        ..quoted()
    };
    t.engine.send(t.account, text, None, None).await.unwrap();
    t.engine
        .send(t.account, quoted(), None, None)
        .await
        .unwrap();
    run_for(11).await;
    let (text_raw, files_raw) = {
        let s = t.fake.script();
        (s.sent[0].0.clone(), s.sent[1].0.clone())
    };
    let changes = vec![
        copy_without_body(&t.fake, "sent-1", &text_raw, "SENT"),
        copy_without_body(&t.fake, "sent-2", &files_raw, "SENT"),
    ];
    t.fake.page(changes, "c2", false);
    run_for(120).await;
    let (ours, _) = hyperbox_mime::parse(&text_raw, t.account, "sent-1", None).unwrap();
    assert_eq!(ours.snippet, "Push it to 10:30, please.");
    for remote in ["sent-1", "sent-2"] {
        let (row, meta) = row_of(&t, remote).await;
        assert_eq!(meta.snippet, ours.snippet, "{remote}");
        assert_eq!(row.snippet, ours.snippet, "{remote}: the list row");
    }

    // The same Messages, sent back to you: each joins the thread of its Sent copy. The row of
    // the one with files gets its paperclip from the Sent copy, so the check reads the Message.
    let back = vec![
        copy_without_body(&t.fake, "back-1", &text_raw, "INBOX"),
        copy_without_body(&t.fake, "back-2", &files_raw, "INBOX"),
    ];
    t.fake.page(back, "c3", false);
    run_for(120).await;
    for remote in ["back-1", "back-2"] {
        let (_, back) = t.find_remote(remote).await;
        assert_eq!(back.snippet, "Line one Line two", "{remote} keeps its own");
        assert!(
            back.attachments.is_empty(),
            "{remote}: no files before its body"
        );
    }
    let (_, sent) = t.find_remote("sent-1").await;
    assert_eq!(sent.snippet, ours.snippet);
}

/// While a copy of the bytes that left has no body (Gmail, SMTP), it lists their files: its
/// thread's list row keeps its paperclip. The body that downloads lists the same files.
#[tokio::test(start_paused = true)]
async fn the_sent_copy_keeps_the_attachment_list() {
    for (account, sent_folder) in [(gmail_account(), "SENT"), (imap_account(), "Sent")] {
        let t = online(account).await;
        reader_only(&t.fake);
        t.engine
            .send(t.account, quoted(), None, None)
            .await
            .unwrap();
        run_for(11).await;
        let raw = t.fake.script().sent[0].0.clone();
        let (sent, _) = hyperbox_mime::parse(&raw, t.account, "copy", None).unwrap();
        assert_eq!(sent.attachments.len(), 1);
        let copy = copy_without_body(&t.fake, "copy", &raw, sent_folder);
        t.fake.page(vec![copy], "c2", false);
        run_for(120).await;

        let (row, meta) = row_of(&t, "copy").await;
        assert!(stored_body(&t, "copy").await.1.missing, "{sent_folder}");
        assert_eq!(meta.attachments, sent.attachments, "{sent_folder}");
        assert!(row.has_attachments, "{sent_folder}: the paperclip");

        t.engine.fetch_bodies(row.id).await.unwrap();
        let (row, meta) = row_of(&t, "copy").await;
        assert!(!stored_body(&t, "copy").await.1.missing, "{sent_folder}");
        assert_eq!(
            meta.attachments, sent.attachments,
            "{sent_folder}: the body's own"
        );
        assert!(row.has_attachments, "{sent_folder}");
        t.engine.shutdown().await;
    }
}

/// A page that stops after it saved the copy (a later change in it does not save) keeps its
/// cursor, and the sync reads the page again. Each save gives the copy the preview and the files
/// of the bytes that left, and so does a copy that the server sends again: what a save takes
/// stays for the next one.
#[tokio::test(start_paused = true)]
async fn the_sent_copy_keeps_its_parts_when_its_page_is_read_again() {
    let store = FailingStore::new();
    let fail = store.folders_fail_for.clone();
    let fake = Fake::new(gmail_folders());
    fake.script().send_keeps_copy = true;
    fake.page(
        vec![new(1, &["INBOX"], Flags::default(), Some("t-1"))],
        "c1",
        false,
    );
    let t = setup_on(gmail_account(), fake.clone(), Box::new(store)).await;
    t.start();
    run_for(1).await;
    reader_only(&fake);
    t.engine
        .send(t.account, quoted(), None, None)
        .await
        .unwrap();
    run_for(11).await;
    let raw = fake.script().sent[0].0.clone();
    let (sent, _) = hyperbox_mime::parse(&raw, t.account, "copy", None).unwrap();
    let want = (sent.snippet, sent.attachments);
    assert_eq!(want.1.len(), 1);
    let parts = async || {
        let (_, meta) = t.find_remote("copy").await;
        (meta.snippet, meta.attachments)
    };
    // The copy, then a change of message 1 that the store cannot save at first.
    let page = || {
        vec![
            copy_without_body(&fake, "copy", &raw, "SENT"),
            Change::Folders {
                remote_id: "m1".into(),
                folders: Vec::new(),
            },
        ]
    };
    *fail.lock().unwrap() = Some("m1".into());
    fake.page(page(), "c2", false);
    run_for(120).await;
    assert_eq!(
        t.cursor().await,
        Some(SyncCursor("c1".into())),
        "read again"
    );
    assert!(stored_body(&t, "copy").await.1.missing);
    assert_eq!(parts().await, want, "saved before the change that failed");

    *fail.lock().unwrap() = None;
    fake.page(page(), "c2", false);
    run_for(120).await;
    assert_eq!(t.cursor().await, Some(SyncCursor("c2".into())));
    assert!(t.find(1).await.1.folders.is_empty(), "the whole page saved");
    assert_eq!(parts().await, want, "saved again");

    let again = copy_without_body(&fake, "copy", &raw, "SENT");
    fake.page(vec![again], "c3", false);
    run_for(120).await;
    assert_eq!(t.cursor().await, Some(SyncCursor("c3".into())));
    assert!(stored_body(&t, "copy").await.1.missing);
    assert_eq!(parts().await, want, "the server's copy again");
}

/// A send whose preview is gone (one of an earlier run, or one the app stopped showing) leaves
/// its copy the parts of a parse of its bytes.
#[tokio::test(start_paused = true)]
async fn a_send_without_its_preview_keeps_the_parts_of_its_bytes() {
    let t = online(gmail_account()).await;
    reader_only(&t.fake);
    let id = t
        .engine
        .send(t.account, quoted(), None, None)
        .await
        .unwrap();
    t.engine.forget_preview(id);
    run_for(11).await;
    let raw = t.fake.script().sent[0].0.clone();
    let (sent, _) = hyperbox_mime::parse(&raw, t.account, "copy", None).unwrap();
    let copy = copy_without_body(&t.fake, "copy", &raw, "SENT");
    t.fake.page(vec![copy], "c2", false);
    run_for(120).await;

    let (row, meta) = row_of(&t, "copy").await;
    assert_eq!(meta.snippet, sent.snippet);
    assert_eq!(meta.attachments, sent.attachments);
    assert!(row.has_attachments);
}

/// A send that the server makes wait keeps its parts at its first try. A later try finds them
/// and starts their week again, and does not parse the Message (and decode its files) again.
/// The test changes the kept preview after the first try: a later try that kept its own parts
/// would put the preview of its bytes back.
#[tokio::test(start_paused = true)]
async fn a_new_try_of_a_send_keeps_the_parts_of_its_first_try() {
    let t = online(gmail_account()).await;
    t.fake.script().send_answers.push_back(Err(Error::Server {
        message: "451 try again later".into(),
        retry_after: Some(30),
    }));
    let id = t
        .engine
        .send(t.account, quoted(), None, None)
        .await
        .unwrap();
    t.engine.forget_preview(id);
    run_for(11).await;
    assert_eq!(t.fake.calls("send").len(), 1);
    assert!(t.fake.script().sent.is_empty());
    let queue = rusqlite::Connection::open(t.dir.path().join("queue.sqlite3")).unwrap();
    let kept = || -> (String, i64) {
        queue
            .query_row("SELECT snippet, at FROM sent_parts", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap()
    };
    let (snippet, first) = kept();
    assert_eq!(snippet, "Push it to 10:30, please.");
    queue
        .execute(
            "UPDATE sent_parts SET snippet = 'As the first try kept it'",
            [],
        )
        .unwrap();

    run_for(120).await;
    assert_eq!(t.fake.script().sent.len(), 1, "the next try went");
    let (snippet, last) = kept();
    assert_eq!(snippet, "As the first try kept it", "not kept again");
    assert!(last > first, "the week starts at the last try");
}

/// Graph's `sendMail` gives the Message to Exchange, which writes its own MIME of it: its copy
/// gets the preview of the bytes that left, and lists its files only once its body comes. So
/// does a Microsoft Account on SMTP, which sends through Graph once its tenant turns SMTP AUTH
/// off.
#[tokio::test(start_paused = true)]
async fn a_graph_copy_keeps_only_the_snippet() {
    let oauth = || CredentialRef::OAuth {
        grant: GrantId::Mail,
    };
    let graph = Account {
        profile: ProfileId::Microsoft,
        mail: ServiceConfig::new(MailBackend::Graph, oauth()),
        submit: ServiceConfig::new(SubmitBackend::Graph, oauth()),
        ..imap_account()
    };
    let microsoft_smtp = Account {
        profile: ProfileId::Microsoft,
        ..imap_account()
    };
    for account in [graph, microsoft_smtp] {
        let kind = format!("{:?}", account.submit.backend);
        let t = online(account).await;
        t.fake.script().send_keeps_copy = true;
        reader_only(&t.fake);
        t.engine
            .send(t.account, quoted(), None, None)
            .await
            .unwrap();
        run_for(11).await;
        let raw = t.fake.script().sent[0].0.clone();
        let (sent, _) = hyperbox_mime::parse(&raw, t.account, "copy", None).unwrap();
        t.fake.page(
            vec![copy_without_body(&t.fake, "copy", &raw, "Sent")],
            "c2",
            false,
        );
        run_for(120).await;

        let (row, meta) = row_of(&t, "copy").await;
        assert_eq!(meta.snippet, sent.snippet, "{kind}");
        assert!(
            meta.attachments.is_empty(),
            "{kind}: no list before the body"
        );
        assert!(!row.has_attachments, "{kind}");

        t.engine.fetch_bodies(row.id).await.unwrap();
        let (row, meta) = row_of(&t, "copy").await;
        assert_eq!(meta.attachments, sent.attachments, "{kind}: the body's own");
        assert!(row.has_attachments, "{kind}");
        t.engine.shutdown().await;
    }
}

const KEY: &str = "22222222-1234-4123-8123-222222222222";

/// A saved editor, for the send of an editor.
fn editor(account: AccountId) -> EditorDraft {
    EditorDraft {
        key: KEY.into(),
        account,
        revision: 1,
        updated: 100,
        editor: "editor".into(),
        summary: String::new(),
        content: draft(),
    }
}

/// How each Outbox Message ended, in the order they ended.
fn ends(outcomes: &[OutboxOutcome]) -> Vec<(OutboxId, &'static str)> {
    (outcomes.iter())
        .map(|o| match o.how {
            OutboxEnd::Sent { .. } => (o.id, "sent"),
            OutboxEnd::Undone { .. } => (o.id, "undone"),
        })
        .collect()
}

/// The headers of the `n`th Message the server took.
fn left(fake: &Fake, n: usize) -> MessageMeta {
    let raw = fake.script().sent[n].0.clone();
    hyperbox_mime::parse(&raw, AccountId(1), "sent", None)
        .unwrap()
        .0
}

/// How a send ended is kept with the Outbox, not only told in its events: an app that heard
/// none of them still reads which Message left and which were taken back.
#[tokio::test(start_paused = true)]
async fn outcomes_list_sent_and_undone_without_a_listener() {
    let fake = Fake::new(gmail_folders());
    fake.script().send_keeps_copy = true;
    let dir = tempfile::tempdir().unwrap();
    // Nothing subscribes to the engine's events.
    let engine = Engine::open(
        file_store(&dir),
        dir.path().join("queue"),
        DEFAULT_UNDO_WINDOW,
    )
    .await
    .unwrap();
    let account = engine.add_account(gmail_account()).await.unwrap();
    engine
        .start(account, Session::single(fake.clone()), DEFAULT_POLL)
        .unwrap();
    run_for(1).await;

    let mut answer = draft();
    answer.in_reply_to = Some("msg-1@mail.example.com".into());
    let sent = engine.send(account, answer, None, None).await.unwrap();
    let undone = engine.send(account, draft(), None, None).await.unwrap();
    engine.undo(undone).await.unwrap();
    engine.save_editor(editor(account), None).await.unwrap();
    let edited = engine
        .send_editor(
            KEY.into(),
            account,
            draft(),
            None,
            None,
            Watch::default(),
            None,
        )
        .await
        .unwrap();
    engine
        .undo_editor(edited, |_, _| {
            Err(Error::Invalid("the editor is saved".into()))
        })
        .await
        .unwrap();
    run_for(11).await;

    let (rows, outcomes) = engine.outbox_snapshot().await.unwrap();
    assert!(rows.is_empty());
    assert_eq!(
        ends(&outcomes),
        [(undone, "undone"), (edited, "undone"), (sent, "sent")]
    );
    let wire = left(&fake, 0);
    let outcome = &outcomes[2];
    assert_eq!(outcome.account, account);
    assert_eq!(Some(&outcome.message_id), wire.message_id.as_ref());
    assert_eq!(
        outcome.replied_message_id.as_deref(),
        Some("msg-1@mail.example.com")
    );
    assert!(matches!(outcome.how, OutboxEnd::Sent { date, .. } if date == wire.date));
    assert_eq!(outcome.copy, None);

    // A Message of a removed Account never leaves.
    let removed = engine.send(account, draft(), None, None).await.unwrap();
    engine.remove_account(account).await.unwrap();
    let (rows, outcomes) = engine.outbox_snapshot().await.unwrap();
    assert!(rows.is_empty());
    assert_eq!(ends(&outcomes).last(), Some(&(removed, "undone")));
}

/// A take that fails leaves the Message in the Outbox to leave at its time, so no outcome may
/// say that it was taken back: the app would then show a delivered Message as taken back.
#[tokio::test(start_paused = true)]
async fn a_failed_take_records_no_outcome() {
    let t = online(gmail_account()).await;
    // A send with no saved editor: the take needs the fallback, which fails.
    let id = t.engine.send(t.account, draft(), None, None).await.unwrap();
    let refused = (t.engine)
        .undo_editor(id, |_, _| Err(Error::Invalid("no editor".into())))
        .await;
    assert!(matches!(refused, Err(Error::Invalid(_))), "{refused:?}");
    let (rows, outcomes) = t.engine.outbox_snapshot().await.unwrap();
    assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), [id]);
    assert!(outcomes.is_empty(), "{outcomes:?}");

    run_for(11).await;
    let (rows, outcomes) = t.engine.outbox_snapshot().await.unwrap();
    assert!(rows.is_empty());
    assert_eq!(ends(&outcomes), [(id, "sent")]);
}

/// The same for an Account removal that the store refuses: nothing is dropped, and the Message
/// leaves when the loop runs again.
#[tokio::test(start_paused = true)]
async fn a_failed_account_removal_records_no_outcome() {
    let store = FailingStore::new();
    let remove_fails = store.remove_fails.clone();
    let fake = Fake::new(gmail_folders());
    fake.script().send_keeps_copy = true;
    let t = setup_on(gmail_account(), fake, Box::new(store)).await;
    t.start();
    run_for(1).await;
    let id = t.engine.send(t.account, draft(), None, None).await.unwrap();
    *remove_fails.lock().unwrap() = true;
    let refused = t.engine.remove_account(t.account).await;
    assert!(matches!(refused, Err(Error::Storage(_))), "{refused:?}");
    let (rows, outcomes) = t.engine.outbox_snapshot().await.unwrap();
    assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), [id]);
    assert!(outcomes.is_empty(), "{outcomes:?}");

    // The removal left the loop stopped.
    t.start();
    run_for(11).await;
    let (rows, outcomes) = t.engine.outbox_snapshot().await.unwrap();
    assert!(rows.is_empty());
    assert_eq!(ends(&outcomes), [(id, "sent")]);
}

/// Every read has each Message that was in the Outbox as a row or as an outcome, also between
/// the store change and its event: a view of the send never loses it. Most of the Messages
/// leave at once (no undo window), and some are taken back.
#[tokio::test(start_paused = true)]
async fn a_snapshot_never_lacks_both_the_row_and_its_outcome() {
    let mut t = online(gmail_account()).await;
    let engine = t.engine.clone();
    // The test gives the reader each Message that it sent; the reader tells which it saw end.
    let (acked, mut new) = tokio::sync::mpsc::unbounded_channel();
    let (saw_end, mut ended) = tokio::sync::watch::channel(HashSet::new());
    let (stop, stopped) = tokio::sync::watch::channel(false);
    // Reads the Outbox again and again while its Messages leave it.
    let reader = tokio::spawn(async move {
        let (mut open, mut lost) = (HashSet::new(), Vec::new());
        while !*stopped.borrow() {
            // Taken before the read, so the row of each was added before the read.
            while let Ok(id) = new.try_recv() {
                open.insert(id);
            }
            let (rows, outcomes) = engine.outbox_snapshot().await.unwrap();
            for id in open.clone() {
                if outcomes.iter().any(|o| o.id == id) {
                    open.remove(&id);
                    saw_end.send_modify(|ended| {
                        ended.insert(id);
                    });
                } else if rows.iter().all(|r| r.id != id) {
                    lost.push(id);
                }
            }
            tokio::task::yield_now().await;
        }
        lost
    });
    let mut expected = Vec::new();
    for n in 1..=200 {
        let id = (t.engine)
            .send_watched(
                t.account,
                draft(),
                None,
                None,
                Watch::default(),
                Some(Duration::ZERO),
            )
            .await
            .unwrap();
        acked.send(id).unwrap();
        loop {
            if let Event::Outbox {
                id: event,
                state: OutboxState::Sent,
                ..
            } = t.events.recv().await.unwrap()
                && event == id
            {
                break;
            }
        }
        ended.wait_for(|ended| ended.contains(&id)).await.unwrap();
        expected.push((id, "sent"));
        if n % 10 == 0 {
            let id = t.engine.send(t.account, draft(), None, None).await.unwrap();
            acked.send(id).unwrap();
            t.engine.undo(id).await.unwrap();
            ended.wait_for(|ended| ended.contains(&id)).await.unwrap();
            expected.push((id, "undone"));
        }
    }
    stop.send_replace(true);
    let lost = reader.await.unwrap();
    assert!(lost.is_empty(), "in neither list: {lost:?}");
    let (rows, outcomes) = t.engine.outbox_snapshot().await.unwrap();
    assert!(rows.is_empty());
    assert_eq!(ends(&outcomes), expected[expected.len() - 64..]);
}

/// A row names its Message as the server will get it, the Message it answers, and when it
/// leaves: a time, which the clock alone does not move, for the undo window of its own send.
#[tokio::test(start_paused = true)]
async fn outbox_rows_carry_the_message_id_reply_and_deadline() {
    let t = online(gmail_account()).await;
    let reply = t.message_id(1).await;
    let window = |secs| Some(Duration::from_secs(secs));
    let quick = t
        .engine
        .send_watched(
            t.account,
            draft(),
            Some(reply),
            None,
            Watch::default(),
            window(3),
        )
        .await
        .unwrap();
    t.engine.save_editor(editor(t.account), None).await.unwrap();
    let edited = t
        .engine
        .send_editor(
            KEY.into(),
            t.account,
            draft(),
            None,
            None,
            Watch::default(),
            window(7),
        )
        .await
        .unwrap();
    let plain = t.engine.send(t.account, draft(), None, None).await.unwrap();
    let at = unix_now() + 3600;
    let later = t
        .engine
        .send(t.account, draft(), None, Some(at))
        .await
        .unwrap();
    let rows = t.engine.outbox().await.unwrap();
    let row = |id| rows.iter().find(|r: &&OutboxItem| r.id == id).unwrap();
    let (quick_row, edited_row, plain_row, later_row) =
        (row(quick), row(edited), row(plain), row(later));

    assert_eq!(quick_row.reply, Some(reply));
    assert_eq!(plain_row.reply, None);
    // Each send's own window; the setting (10 s) when it names none.
    let after_quick = |r: &OutboxItem| r.send_at_ms - quick_row.send_at_ms;
    assert!(
        (3_500..4_500).contains(&after_quick(edited_row)),
        "{edited_row:?}"
    );
    assert!(
        (6_500..7_500).contains(&after_quick(plain_row)),
        "{plain_row:?}"
    );
    assert_eq!(quick_row.send_at, quick_row.send_at_ms.div_euclid(1000));
    assert!(quick_row.undo_window && edited_row.undo_window && plain_row.undo_window);
    assert_eq!(
        (later_row.send_at_ms, later_row.undo_window),
        (at * 1000, false)
    );
    assert!(
        rows.iter()
            .all(|r| r.held_ms.is_none() && r.sent_date.is_none())
    );
    assert_eq!(
        t.engine.outbox_deadline(quick).await.unwrap(),
        Some((quick_row.send_at_ms, None))
    );
    assert_eq!(t.engine.outbox_deadline(later).await.unwrap(), None);

    run_for(2).await;
    assert_eq!(
        t.engine.outbox().await.unwrap(),
        rows,
        "the clock moves no field"
    );
    run_for(2).await;
    assert_eq!(t.fake.script().sent.len(), 1);
    assert_eq!(
        left(&t.fake, 0).message_id.as_ref(),
        Some(&quick_row.message_id)
    );
    assert_eq!(
        t.engine.outbox_deadline(quick).await.unwrap(),
        None,
        "it left"
    );
    assert_eq!(
        t.engine.outbox_deadline(edited).await.unwrap(),
        Some((edited_row.send_at_ms, None))
    );
}

/// While the undo window is held, the row has the time the window has left, and that time
/// stays still until the hold ends.
#[tokio::test(start_paused = true)]
async fn a_held_row_reports_its_held_time() {
    let t = online(gmail_account()).await;
    let id = t.engine.send(t.account, draft(), None, None).await.unwrap();
    let (at, held) = t.engine.outbox_deadline(id).await.unwrap().unwrap();
    assert_eq!(held, None);
    run_for(4).await;
    t.engine.set_undo_held(id, true).await.unwrap();
    let rows = t.engine.outbox().await.unwrap();
    let left = rows[0].held_ms.expect("held");
    assert!((5_900..=6_000).contains(&left), "{left}");
    assert_eq!(rows[0].send_at_ms, at, "the time it had");
    assert_eq!(
        t.engine.outbox_deadline(id).await.unwrap(),
        Some((at, Some(left)))
    );
    run_for(100).await;
    assert_eq!(
        t.engine.outbox().await.unwrap(),
        rows,
        "a held time stays still"
    );

    t.engine.set_undo_held(id, false).await.unwrap();
    let resumed = t.engine.outbox().await.unwrap().remove(0);
    assert_eq!(resumed.held_ms, None);
    let moved = resumed.send_at_ms - at;
    assert!((99_900..=100_100).contains(&moved), "{moved}");
    assert_eq!(
        t.engine.outbox_deadline(id).await.unwrap(),
        Some((resumed.send_at_ms, None))
    );
    run_for(5).await;
    assert!(t.fake.script().sent.is_empty());
    run_for(2).await;
    assert_eq!(t.fake.script().sent.len(), 1);
    assert_eq!(t.engine.outbox_deadline(id).await.unwrap(), None);
}

/// The row and the outcome give the Date header of the bytes the server got. Each try builds
/// the Message again, with the Date of its own time.
#[tokio::test(start_paused = true)]
async fn the_claim_date_is_the_date_header_that_left() {
    let mut t = online(gmail_account()).await;
    t.fake.script().send_answers.push_back(Err(Error::Server {
        message: "451 try again later".into(),
        retry_after: Some(30),
    }));
    let id = t
        .engine
        .send_watched(
            t.account,
            draft(),
            None,
            None,
            Watch::default(),
            Some(Duration::ZERO),
        )
        .await
        .unwrap();
    run_for(1).await;
    let first = t.engine.outbox().await.unwrap().remove(0);
    assert_eq!(first.state, OutboxState::Queued, "a try that waits");
    let tried = first.sent_date.expect("tried");
    assert!(t.fake.script().sent.is_empty());

    // The second try is on the wire for a while.
    t.fake.script().send_delay = Some(Duration::from_secs(10));
    run_for(30).await;
    let sending = t.engine.outbox().await.unwrap().remove(0);
    assert_eq!(sending.state, OutboxState::Sending);
    let date = sending.sent_date.expect("sending");
    assert!(date >= tried + 30, "{date} after {tried}");
    assert_eq!(left(&t.fake, 0).date, date);

    run_for(10).await;
    let (rows, outcomes) = t.engine.outbox_snapshot().await.unwrap();
    assert!(rows.is_empty());
    assert_eq!(outcomes.len(), 1);
    assert_eq!(outcomes[0].id, id);
    assert!(matches!(outcomes[0].how, OutboxEnd::Sent { date: d, .. } if d == date));
    assert!(t.events().contains(&Event::Outbox {
        id,
        account: t.account,
        state: OutboxState::Sent
    }));
}

/// With no undo window a fast server takes the Message before the app asks for it: its row is
/// gone, and its preview is still there.
#[tokio::test(start_paused = true)]
async fn the_preview_survives_a_fast_delivery() {
    let t = online(gmail_account()).await;
    let (thread, original) = t.find(1).await;
    let mut answer = draft();
    answer.in_reply_to = original.message_id.clone();
    let id = t
        .engine
        .send_watched(
            t.account,
            answer,
            Some(original.id),
            None,
            Watch::default(),
            Some(Duration::ZERO),
        )
        .await
        .unwrap();
    run_for(1).await;
    assert_eq!(t.fake.script().sent.len(), 1);
    assert!(matches!(
        t.engine.outbox_draft(id).await,
        Err(Error::NotFound(_))
    ));

    // The app asks from a task of its own runtime.
    let engine = t.engine.clone();
    let preview = tokio::spawn(async move { engine.outbox_preview(id).await })
        .await
        .unwrap()
        .unwrap();
    let raw = t.fake.script().sent[0].0.clone();
    let (sent, body) = hyperbox_mime::parse(&raw, t.account, "", None).unwrap();
    assert_eq!(
        (preview.reply, preview.thread),
        (Some(original.id), Some(thread))
    );
    assert_eq!(preview.meta.message_id, sent.message_id);
    assert_eq!(preview.meta.in_reply_to, original.message_id);
    assert_eq!(preview.meta.subject, "Boarding pass");
    assert_eq!(preview.meta.attachments, sent.attachments);
    assert_eq!(preview.body, body);

    t.engine.forget_preview(id);
    assert!(matches!(
        t.engine.outbox_preview(id).await,
        Err(Error::NotFound(_))
    ));
}

/// The send returns as soon as its Message is queued: the preview's parse of its 20 MB of
/// files runs after.
#[tokio::test(start_paused = true)]
async fn the_ack_does_not_wait_for_the_preview() {
    let t = online(gmail_account()).await;
    let mut large = draft();
    large.attachments[0].data = vec![b'x'; 20 * 1024 * 1024];
    let id = t.engine.send(t.account, large, None, None).await.unwrap();
    let at_once = tokio::time::timeout(Duration::ZERO, t.engine.outbox_preview(id)).await;
    assert!(at_once.is_err(), "the parse still runs");

    let preview = t.engine.outbox_preview(id).await.unwrap();
    assert_eq!(preview.meta.attachments.len(), 1);
    assert_eq!(preview.meta.attachments[0].name, "pass.pdf");
    assert_eq!(preview.meta.attachments[0].size, 20 * 1024 * 1024);
}

const INVITATION: &[u8] = include_bytes!("fixtures/imip/google-request.eml");

/// The undo window a send gives is its own: an answer to an invitation waits the setting, and
/// so does a send that names no window. A changed answer takes the first one's mail back.
#[tokio::test(start_paused = true)]
async fn a_send_window_does_not_change_invitation_holds() {
    let fake = Fake::new(imap_folders());
    let invitation = Change::New(RemoteMessage {
        remote_id: "g1".into(),
        provider_thread: None,
        folders: vec!["INBOX".into()],
        flags: Flags::default(),
        received: None,
        raw: INVITATION.to_vec(),
    });
    fake.page(vec![invitation], "c1", false);
    let t = setup(imap_account(), fake.clone()).await;
    t.start();
    run_for(1).await;

    let quick = t
        .engine
        .send_watched(
            t.account,
            draft(),
            None,
            None,
            Watch::default(),
            Some(Duration::from_secs(2)),
        )
        .await
        .unwrap();
    let (_, mail) = t.find_remote("g1").await;
    let id = t
        .engine
        .invitation(mail.id)
        .await
        .unwrap()
        .unwrap()
        .id
        .unwrap();
    (t.engine)
        .answer_invitation(t.account, id, Rsvp::Yes, "answer-1".into())
        .await
        .unwrap();
    let plain = t.engine.send(t.account, draft(), None, None).await.unwrap();

    let rows = t.engine.outbox().await.unwrap();
    let at = |id| {
        rows.iter()
            .find(|r: &&OutboxItem| r.id == id)
            .unwrap()
            .send_at_ms
    };
    let answers: Vec<OutboxId> = (rows.iter())
        .map(|r| r.id)
        .filter(|r| ![quick, plain].contains(r))
        .collect();
    assert!(!answers.is_empty());
    // The setting is 10 s; the quick send gave 2 s.
    for waits in answers.iter().copied().chain([plain]) {
        let later = at(waits) - at(quick);
        assert!((7_500..8_500).contains(&later), "{later}");
    }

    (t.engine)
        .answer_invitation(t.account, id, Rsvp::No, "answer-2".into())
        .await
        .unwrap();
    let (rows, outcomes) = t.engine.outbox_snapshot().await.unwrap();
    for answer in answers {
        assert!(rows.iter().all(|r| r.id != answer));
        assert!(
            ends(&outcomes).contains(&(answer, "undone")),
            "{outcomes:?}"
        );
    }
}

/// The outcomes keep the newest 64 sends of the last day: a long session does not grow them.
#[tokio::test(start_paused = true)]
async fn outcomes_are_bounded() {
    let t = online(gmail_account()).await;
    let mut ids = Vec::new();
    for _ in 0..70 {
        let id = t.engine.send(t.account, draft(), None, None).await.unwrap();
        t.engine.undo(id).await.unwrap();
        ids.push(id);
    }
    let listed = |outcomes: Vec<OutboxOutcome>| outcomes.iter().map(|o| o.id).collect::<Vec<_>>();
    let (_, outcomes) = t.engine.outbox_snapshot().await.unwrap();
    assert_eq!(listed(outcomes), ids[6..]);

    t.engine.advance_clock(Duration::from_secs(24 * 3600 - 60));
    let (_, outcomes) = t.engine.outbox_snapshot().await.unwrap();
    assert_eq!(outcomes.len(), 64, "less than a day");
    t.engine.advance_clock(Duration::from_secs(120));
    let (_, outcomes) = t.engine.outbox_snapshot().await.unwrap();
    assert!(outcomes.is_empty(), "a day old");

    let id = t.engine.send(t.account, draft(), None, None).await.unwrap();
    t.engine.undo(id).await.unwrap();
    let (_, outcomes) = t.engine.outbox_snapshot().await.unwrap();
    assert_eq!(listed(outcomes), [id]);
}

/// An answer to message 1, without files.
fn answer() -> Draft {
    Draft {
        in_reply_to: Some("msg-1@mail.example.com".into()),
        references: vec!["msg-1@mail.example.com".into()],
        attachments: Vec::new(),
        ..draft()
    }
}

/// The server's copy of `raw` as a whole Message in `folder`, as an IMAP sync brings it.
fn copy_whole(remote: &str, raw: &[u8], folder: &str, flags: Flags) -> Change {
    Change::New(RemoteMessage {
        remote_id: remote.into(),
        provider_thread: None,
        folders: vec![folder.into()],
        flags,
        received: None,
        raw: raw.to_vec(),
    })
}

fn seen() -> Flags {
    Flags {
        seen: true,
        ..Flags::default()
    }
}

/// The copies that `events` tell of: (Outbox row, Message, Thread).
fn copies_told(events: &[Event]) -> Vec<(OutboxId, MessageId, ThreadId)> {
    (events.iter())
        .filter_map(|e| match e {
            Event::SentCopy {
                outbox,
                message,
                thread,
                ..
            } => Some((*outbox, *message, *thread)),
            _ => None,
        })
        .collect()
}

/// The copy that the outcome of the one send names.
async fn copy_of_send(t: &Setup) -> Option<SyncedCopy> {
    let (_, outcomes) = t.engine.outbox_snapshot().await.unwrap();
    assert_eq!(outcomes.len(), 1, "{outcomes:?}");
    outcomes[0].copy
}

/// The sync names the server's copy of a sent Message by its Message-ID: the Message and its
/// thread, in the outcome and in one event. A copy with files comes without its body; its outcome
/// says so until the body is in. Gmail keeps its own copy, in the answered Message's thread; with
/// SMTP the engine appends the bytes that left to Sent, and the sync brings them like any Message.
#[tokio::test(start_paused = true)]
async fn the_sent_copy_names_its_thread() {
    let mut t = online(gmail_account()).await;
    reader_only(&t.fake);
    let reply = t.message_id(1).await;
    let with_files = Draft {
        attachments: draft().attachments,
        ..answer()
    };
    let id = (t.engine)
        .send(t.account, with_files, Some(reply), None)
        .await
        .unwrap();
    run_for(11).await;
    assert_eq!(copy_of_send(&t).await, None, "before the sync brings it");
    let raw = t.fake.script().sent[0].0.clone();
    let mut copy = copy_without_body(&t.fake, "copy", &raw, "SENT");
    if let Change::Summary(m) = &mut copy {
        m.provider_thread = Some("t-1".into());
    }
    t.events();
    t.fake.page(vec![copy], "c2", false);
    run_for(120).await;
    let (thread, stored) = t.find_remote("copy").await;
    assert_eq!(thread, t.find(1).await.0, "the answered Message's thread");
    let named = SyncedCopy {
        message: stored.id,
        thread,
        body_missing: true,
    };
    assert_eq!(copy_of_send(&t).await, Some(named));
    assert_eq!(copies_told(&t.events()), [(id, stored.id, thread)]);
    t.engine.fetch_bodies(thread).await.unwrap();
    let body_in = SyncedCopy {
        body_missing: false,
        ..named
    };
    assert_eq!(copy_of_send(&t).await, Some(body_in), "its body came");
    t.engine.shutdown().await;

    let mut t = online(imap_account()).await;
    let reply = t.message_id(1).await;
    let id = (t.engine)
        .send(t.account, answer(), Some(reply), None)
        .await
        .unwrap();
    run_for(11).await;
    let (folder, appended, flags) = t.fake.script().appended[0].clone();
    t.events();
    let copy = copy_whole("sent-1", &appended, &folder, flags);
    t.fake.page(vec![copy], "c2", false);
    run_for(120).await;
    let (thread, stored) = t.find_remote("sent-1").await;
    assert_eq!(thread, t.find(1).await.0);
    let named = SyncedCopy {
        message: stored.id,
        thread,
        body_missing: false,
    };
    assert_eq!(copy_of_send(&t).await, Some(named), "the appended copy");
    assert_eq!(copies_told(&t.events()), [(id, stored.id, thread)]);
}

/// A server that gives the copy a new Message-ID (a relay rewrites it): the sync takes your
/// answer to the same Message in Sent, with the same subject, dated near the Date that left.
/// Your other answer to it, with another subject, is not the copy.
#[tokio::test(start_paused = true)]
async fn a_rewritten_message_id_matches_by_reply() {
    let mut t = online(imap_account()).await;
    let reply = t.message_id(1).await;
    let id = (t.engine)
        .send(t.account, answer(), Some(reply), None)
        .await
        .unwrap();
    run_for(11).await;
    let raw = String::from_utf8(t.fake.script().sent[0].0.clone()).unwrap();
    let ours = left(&t.fake, 0);
    let header = ours.message_id.clone().unwrap();
    let rewritten = |remote: &str, message_id: &str, subject: &str| {
        let text = raw.replace(&header, message_id).replace(
            &format!("Subject: {}", ours.subject),
            &format!("Subject: {subject}"),
        );
        copy_whole(remote, text.as_bytes(), "Sent", seen())
    };
    t.events();
    let other = rewritten("other", "other-1@relay.example", "Re: something else");
    t.fake.page(vec![other], "c2", false);
    run_for(120).await;
    assert_eq!(copy_of_send(&t).await, None, "another subject");

    let copy = rewritten("copy", "AM6PR01MB1234@relay.example", &ours.subject);
    t.fake.page(vec![copy], "c3", false);
    run_for(120).await;
    let (thread, stored) = t.find_remote("copy").await;
    let named = SyncedCopy {
        message: stored.id,
        thread,
        body_missing: false,
    };
    assert_eq!(copy_of_send(&t).await, Some(named));
    assert_eq!(copies_told(&t.events()), [(id, stored.id, thread)]);
}

/// A large Graph send goes through a hidden draft with the Message-ID of the Message, which the
/// server deletes after the send. A draft, or a Message in Drafts, is never the copy: the copy is
/// the Message in Sent.
#[tokio::test(start_paused = true)]
async fn a_hidden_send_draft_is_not_the_copy() {
    let mut t = online(imap_account()).await;
    t.fake
        .script()
        .folders
        .push(folder("Drafts", "Drafts", Some(FolderRole::Drafts)));
    let reply = t.message_id(1).await;
    let id = (t.engine)
        .send(t.account, answer(), Some(reply), None)
        .await
        .unwrap();
    run_for(11).await;
    let raw = t.fake.script().sent[0].0.clone();
    let draft_flag = Flags {
        draft: true,
        ..seen()
    };
    t.events();
    let hidden = vec![
        copy_whole("hidden-1", &raw, "Drafts", seen()),
        copy_whole("hidden-2", &raw, "INBOX", draft_flag),
    ];
    t.fake.page(hidden, "c2", false);
    run_for(120).await;
    t.find_remote("hidden-1").await;
    assert_eq!(copy_of_send(&t).await, None, "a hidden draft");
    assert!(copies_told(&t.events()).is_empty());

    t.fake
        .page(vec![copy_whole("copy", &raw, "Sent", seen())], "c3", false);
    run_for(120).await;
    let (thread, stored) = t.find_remote("copy").await;
    assert_eq!(
        copy_of_send(&t).await.map(|c| (c.message, c.thread)),
        Some((stored.id, thread))
    );
    assert_eq!(copies_told(&t.events()), [(id, stored.id, thread)]);
}

/// The copy hook only reads, and names a copy only from a page that the sync saved whole. A page
/// that stops after it saved the copy (a later change in it does not save) names nothing and
/// tells nothing: the sync reads the page again, and that read names the copy once. The copy is
/// stored as the sync alone stores it.
#[tokio::test(start_paused = true)]
async fn a_page_cut_off_mid_way_names_no_copy() {
    let store = FailingStore::new();
    let fail = store.folders_fail_for.clone();
    let fake = Fake::new(gmail_folders());
    fake.script().send_keeps_copy = true;
    fake.page(
        vec![new(1, &["INBOX"], Flags::default(), Some("t-1"))],
        "c1",
        false,
    );
    let mut t = setup_on(gmail_account(), fake.clone(), Box::new(store)).await;
    t.start();
    run_for(1).await;
    reader_only(&fake);
    let reply = t.message_id(1).await;
    let id = (t.engine)
        .send(t.account, answer(), Some(reply), None)
        .await
        .unwrap();
    run_for(11).await;
    let raw = fake.script().sent[0].0.clone();
    let page = || {
        vec![
            copy_without_body(&fake, "copy", &raw, "SENT"),
            Change::Folders {
                remote_id: "m1".into(),
                folders: Vec::new(),
            },
        ]
    };
    *fail.lock().unwrap() = Some("m1".into());
    t.events();
    fake.page(page(), "c2", false);
    run_for(120).await;
    assert_eq!(
        t.cursor().await,
        Some(SyncCursor("c1".into())),
        "read again"
    );
    let (_, cut) = t.find_remote("copy").await;
    assert_eq!(copy_of_send(&t).await, None, "a page that did not save");
    assert!(copies_told(&t.events()).is_empty());

    *fail.lock().unwrap() = None;
    fake.page(page(), "c2", false);
    run_for(120).await;
    assert_eq!(t.cursor().await, Some(SyncCursor("c2".into())));
    let (thread, stored) = t.find_remote("copy").await;
    assert_eq!(stored, cut, "the hook changed nothing of the copy");
    assert_eq!(
        copy_of_send(&t).await.map(|c| (c.message, c.thread)),
        Some((stored.id, thread))
    );
    assert_eq!(copies_told(&t.events()), [(id, stored.id, thread)]);
}
