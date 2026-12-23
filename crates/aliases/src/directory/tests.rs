use hyperbox_core::contract::model::{
    Address, CredentialRef, HostedAlias, Identity, MailBackend, MailSemantics, ProfileId,
    ServiceConfig, SubmitBackend,
};
use hyperbox_mime::headers;

use super::*;
use crate::DemoService;

const A: AccountId = AccountId(1);

/// Keeps what left.
#[derive(Default)]
struct Sent(Mutex<Vec<Vec<u8>>>);

impl MailSubmission for Sent {
    fn send<'a>(&'a self, raw: &'a [u8], _: Option<&'a str>) -> BoxFuture<'a, Result<SentCopy>> {
        self.0.lock().unwrap().push(raw.to_vec());
        Box::pin(std::future::ready(Ok(SentCopy::AppendNeeded)))
    }
}

struct World {
    service: Arc<DemoService>,
    directory: Arc<Directory>,
    sent: Arc<Sent>,
    submission: Arc<dyn MailSubmission>,
    account: Account,
}

fn identity(address: &str, id: Option<i64>) -> Identity {
    Identity {
        address: Address {
            name: None,
            email: address.into(),
        },
        hosted: Some(HostedAlias {
            service_id: id,
            enabled: true,
            ..HostedAlias::default()
        }),
    }
}

/// An Account with the alias `city.flats@alias.example`, whose service knows it too.
async fn world() -> World {
    let service = Arc::new(DemoService::default());
    let directory = Arc::new(Directory::new(Client::new(service.clone())));
    let made = directory
        .client()
        .with_key(crate::demo::KEY)
        .make(Some("city.flats"), "")
        .await
        .unwrap();
    let account = Account {
        id: A,
        address: "sam@example.com".into(),
        name: "Sam".into(),
        tone: 1,
        profile: ProfileId::Generic,
        identities: vec![identity(&made.address, Some(made.id))],
        mail: ServiceConfig::new(MailBackend::GmailRest, CredentialRef::Password),
        submit: ServiceConfig::new(SubmitBackend::GmailRest, CredentialRef::Password),
        calendar: None,
        semantics: MailSemantics::folders(),
        settings: serde_json::Value::Null,
    };
    let sent = Arc::new(Sent::default());
    let submission = directory.submission(&account, sent.clone());
    directory.set_key(A, Some(crate::demo::KEY.into()));
    World {
        service,
        directory,
        sent,
        submission,
        account,
    }
}

impl World {
    async fn send(&self, from: &str, to: &str) -> Result<SentCopy> {
        let raw = format!("From: Sam <{from}>\r\nTo: {to}\r\nSubject: Hi\r\n\r\nHello");
        self.submission.send(raw.as_bytes(), None).await
    }

    fn left(&self) -> Vec<(Option<String>, Vec<String>)> {
        let sent = self.sent.0.lock().unwrap();
        sent.iter().map(|raw| headers::envelope(raw)).collect()
    }

    async fn read(&self, raw: &str) -> MessageMeta {
        let (mut meta, _) = hyperbox_mime::parse(raw.as_bytes(), A, "r", None).unwrap();
        self.directory.translate(A, vec![&mut meta]).await;
        meta
    }
}

#[tokio::test]
async fn mail_from_an_alias_goes_through_the_service_and_other_mail_does_not() {
    let w = world().await;
    w.send(
        "City.Flats@alias.example",
        "Lina <Lina@example.com>, b@example.org",
    )
    .await
    .unwrap();
    w.send("sam@example.com", "lina@example.com").await.unwrap();
    w.send("other@example.net", "lina@example.com")
        .await
        .unwrap();
    let left = w.left();
    assert_eq!(left[0].0.as_deref(), Some("sam@example.com"));
    assert!(left[0].1.iter().all(|a| a.ends_with("@alias.example")) && left[0].1.len() == 2);
    assert_eq!(left[1].1, ["lina@example.com"]);
    assert_eq!(left[2].0.as_deref(), Some("other@example.net"));
}

#[tokio::test]
async fn nothing_leaves_when_the_alias_cannot_hide_the_address() {
    let mut w = world().await;
    let alias = "city.flats@alias.example";
    w.service.set_reachable(false);
    let failed = w.send(alias, "lina@example.com").await.unwrap_err();
    assert!(failed.is_transient(), "{failed:?}");
    w.service.set_reachable(true);

    // An alias that is not in the Account (any more).
    let failed = w.send("gone@alias.example", "lina@example.com").await;
    assert!(matches!(failed, Err(Error::Rejected(_))));

    // Hyperbox still makes it.
    w.account.identities = vec![identity(alias, None)];
    w.directory.set_account(&w.account);
    assert!(
        w.send(alias, "lina@example.com")
            .await
            .unwrap_err()
            .is_transient()
    );

    // Off.
    let mut off = identity(alias, Some(1));
    off.hosted.as_mut().unwrap().enabled = false;
    w.account.identities = vec![off];
    w.directory.set_account(&w.account);
    assert!(matches!(
        w.send(alias, "lina@example.com").await,
        Err(Error::Rejected(_))
    ));

    // No key.
    w.account.identities = vec![identity(alias, Some(1))];
    w.directory.set_account(&w.account);
    w.directory.set_key(A, None);
    assert!(w.send(alias, "lina@example.com").await.is_err());
    assert_eq!(w.left(), []);
}

#[tokio::test]
async fn mail_that_waited_for_a_new_name_still_leaves_from_the_alias() {
    let mut w = world().await;
    let mut renamed = identity("town.house@alias.example", Some(1));
    renamed.hosted.as_mut().unwrap().former = vec!["city.flats@alias.example".into()];
    w.account.identities = vec![renamed];
    w.directory.set_account(&w.account);
    w.send("city.flats@alias.example", "lina@example.com")
        .await
        .unwrap();
    assert_eq!(w.left()[0].0.as_deref(), Some("sam@example.com"));
}

#[tokio::test]
async fn new_mail_shows_the_person_and_asks_the_service_only_once() {
    let w = world().await;
    let reply = w.service.mail_from(1, "lina@example.com");
    let raw = format!(
        "From: \"Lina - lina at example.com\" <{reply}>\r\nTo: city.flats@alias.example\r\n\r\nHi"
    );
    let meta = w.read(&raw).await;
    assert_eq!(meta.from.email, "lina@example.com");
    assert_eq!(meta.from.name.as_deref(), Some("Lina"));
    let asked = w.service.log().len();
    w.read(&raw).await;
    assert_eq!(w.service.log().len(), asked);

    // An answer to it goes to the same person.
    w.send("city.flats@alias.example", "lina@example.com")
        .await
        .unwrap();
    assert_eq!(w.left()[0].1, [reply]);
}

#[tokio::test]
async fn mail_still_comes_in_when_the_service_does_not_answer() {
    let w = world().await;
    let reply = w.service.mail_from(1, "lina@example.com");
    w.service.set_reachable(false);
    let raw = format!("From: Lina <{reply}>\r\nTo: city.flats@alias.example\r\n\r\nHi");
    assert_eq!(w.read(&raw).await.from.email, reply);
    // It does not ask again for each mail.
    let asked = w.service.log().len();
    w.read(&raw).await;
    assert_eq!(w.service.log().len(), asked);
    w.service.set_reachable(true);
    // The answer to it goes to the address it shows.
    w.send("city.flats@alias.example", &reply).await.unwrap();
    assert_eq!(w.left()[0].1, [reply]);
}

#[tokio::test]
async fn only_the_code_of_a_check_that_runs_here_is_read() {
    let w = world().await;
    let check = w
        .directory
        .client()
        .start_check("sam@example.com")
        .await
        .unwrap();
    let mut code = w.directory.expect(A, &check);
    let mail = |id: &str| format!("From: x@alias.example\r\nMessage-ID: <{id}>\r\n\r\nHi");
    for strange in [
        "other.code@alias.example",
        "check2@alias.example",
        "check2.@alias.example",
        "x",
    ] {
        assert!(!w.read(&mail(strange)).await.flags.seen, "{strange}");
    }
    assert!(code.try_recv().is_err());
    let id = w.service.code_mail(&check.id).unwrap();
    assert!(w.read(&mail(&id)).await.flags.seen);
    let finished = w
        .directory
        .client()
        .finish_check(&check, &code.await.unwrap())
        .await;
    assert_eq!(finished.unwrap().key, crate::demo::KEY);
}

#[tokio::test]
async fn a_stranger_with_an_alias_of_their_own_is_asked_about_once() {
    let w = world().await;
    let raw = "From: Omar <omar.shop@alias.example>\r\nTo: sam@example.com\r\n\r\nHi";
    assert_eq!(w.read(raw).await.from.email, "omar.shop@alias.example");
    let asked = w.service.log().len();
    w.read(raw).await;
    assert_eq!(w.service.log().len(), asked);
}
