//! Aliases that hide the Account's address: what leaves from one, and what comes in.

use std::sync::Arc;

use hyperbox_conformance::engine::*;
use hyperbox_conformance::mail::*;
use hyperbox_core::contract::BoxFuture;
use hyperbox_core::contract::model::{
    Account, AccountId, Address, Draft, Flags, HostedAlias, Identity, MessageMeta,
};
use hyperbox_core::contract::query::Query;
use hyperbox_sync::{Event, MailNames, OutboxState};

const ALIAS: &str = "city.flats@alias.example";

fn alias(address: &str, service_id: Option<i64>, former: &[&str]) -> Identity {
    Identity {
        address: Address {
            name: None,
            email: address.into(),
        },
        hosted: Some(HostedAlias {
            service_id,
            enabled: true,
            former: former.iter().map(|f| (*f).to_owned()).collect(),
            ..HostedAlias::default()
        }),
    }
}

fn from(address: &str) -> Draft {
    Draft {
        from: Some(Address {
            name: Some("Omar Nasser".into()),
            email: address.into(),
        }),
        to: vec![Address {
            name: None,
            email: "lina@example.com".into(),
        }],
        subject: "The flat".into(),
        text: "Is it free?".into(),
        ..Draft::default()
    }
}

async fn with(identities: Vec<Identity>, fake: Arc<Fake>) -> Setup {
    fake.script().send_keeps_copy = true;
    let account = Account {
        identities,
        ..gmail_account()
    };
    setup(account, fake).await
}

async fn change(t: &Setup, identities: Vec<Identity>) {
    let account = Account {
        id: t.account,
        identities,
        ..gmail_account()
    };
    t.engine.update_account(account).await.unwrap();
}

fn left(t: &Setup) -> Vec<String> {
    let sent = t.fake.script().sent.clone();
    sent.iter()
        .map(|(raw, _)| String::from_utf8_lossy(raw).into_owned())
        .collect()
}

#[tokio::test(start_paused = true)]
async fn mail_waits_for_its_alias_and_blocks_no_other_mail() {
    let fake = Fake::new(gmail_folders());
    fake.page(vec![], "c1", false);
    let t = with(vec![alias(ALIAS, None, &[])], fake).await;
    t.start();
    t.engine
        .send(t.account, from("City.Flats@alias.example"), None, None)
        .await
        .unwrap();
    t.engine
        .send(t.account, from("omar@example.org"), None, None)
        .await
        .unwrap();
    run_for(600).await;
    assert_eq!(left(&t).len(), 1);
    assert!(left(&t)[0].contains("omar@example.org"));

    // Someone else got the planned name: the Message leaves from the name it has now.
    change(
        &t,
        vec![alias("town.house@alias.example", Some(7), &[ALIAS])],
    )
    .await;
    run_for(1).await;
    let mail = &left(&t)[1];
    assert!(
        mail.starts_with("From: town.house@alias.example\r\n"),
        "{mail}"
    );
    // Neither the name nor the domain of the person shows.
    assert!(
        !mail.contains("Omar") && !mail.contains("example.org"),
        "{mail}"
    );
}

#[tokio::test(start_paused = true)]
async fn mail_from_an_alias_that_is_gone_fails_and_never_shows_the_address() {
    let fake = Fake::new(gmail_folders());
    fake.page(vec![], "c1", false);
    let mut t = with(vec![alias(ALIAS, None, &[])], fake).await;
    t.start();
    let id = t
        .engine
        .send(t.account, from(ALIAS), None, None)
        .await
        .unwrap();
    change(&t, vec![]).await;
    run_for(600).await;
    assert_eq!(left(&t).len(), 0);
    let rows = t.engine.outbox().await.unwrap();
    assert!(matches!(&rows[0].state, OutboxState::Failed(text) if text.contains(ALIAS)));
    assert!(t.events().iter().any(
        |e| matches!(e, Event::Outbox { id: i, state: OutboxState::Failed(_), .. } if *i == id)
    ));
}

/// Knows one reply address, once `ready`.
struct Names(std::sync::atomic::AtomicBool);

impl MailNames for Names {
    fn translate<'a>(&'a self, _: AccountId, mails: Vec<&'a mut MessageMeta>) -> BoxFuture<'a, ()> {
        if self.0.load(std::sync::atomic::Ordering::SeqCst) {
            for meta in mails {
                if meta.from.email == "reply1@alias.example" {
                    meta.from.email = "lina@example.com".into();
                }
            }
        }
        Box::pin(std::future::ready(()))
    }
}

#[tokio::test(start_paused = true)]
async fn new_mail_and_stored_mail_show_the_person() {
    let raw = |n: u32| {
        let mut change = new(n, &["INBOX"], Flags::default(), None);
        if let hyperbox_core::contract::source::Change::New(m) = &mut change {
            m.raw = format!(
                "From: reply1@alias.example\r\nTo: {ALIAS}\r\nMessage-ID: <{n}@example.com>\r\n\
                 Subject: {n}\r\n\r\nHello {n}"
            )
            .into_bytes();
        }
        change
    };
    let fake = Fake::new(gmail_folders());
    fake.page(vec![raw(1)], "c1", false);
    let t = with(vec![alias(ALIAS, Some(1), &[])], fake).await;
    let names = Arc::new(Names(Default::default()));
    t.engine.set_mail_names(names.clone());
    t.start();
    run_for(1).await;
    let senders = async || {
        let rows = t.threads(Query::unified_inbox()).await;
        rows.into_iter()
            .map(|r| r.senders[0].email.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(senders().await, ["reply1@alias.example"]);

    names.0.store(true, std::sync::atomic::Ordering::SeqCst);
    t.engine
        .translate_stored(t.account, "alias.example")
        .await
        .unwrap();
    assert_eq!(senders().await, ["lina@example.com"]);
    let (_, meta) = t.find(1).await;
    assert_eq!(meta.snippet, "Hello 1", "the body stays");

    t.fake.page(vec![raw(2)], "c2", false);
    t.engine.wake(t.account);
    run_for(1).await;
    assert_eq!(senders().await, ["lina@example.com"; 2]);
}
