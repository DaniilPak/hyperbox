//! `hyperbox-jmap` against the fake JMAP server (`hyperbox_conformance::jmap`). Nothing here
//! contacts a real server.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use hyperbox_conformance::gmail::FakeToken;
use hyperbox_conformance::jmap::{
    self, ACCOUNT, FakeJmap, Fault, HOST, PASSWORD, SESSION, TOKEN, USER, mailbox,
};
use hyperbox_core::contract::model::FolderRole;
use hyperbox_core::contract::source::PasswordSource;
use hyperbox_core::contract::{BoxFuture, Error, Result};
use hyperbox_jmap::{Jmap, Limits, SignIn};
use serde_json::{Value, json};

mod actions;
mod folder_page;
mod push;
mod submit;
mod sync;

fn client(fake: &FakeJmap) -> Jmap {
    Jmap::routed(
        SignIn::Bearer(FakeToken::new(TOKEN)),
        SESSION,
        &[],
        &fake.uri(),
    )
    .unwrap()
}

#[tokio::test]
async fn connect_reads_the_account_the_urls_and_the_limits() {
    let fake = FakeJmap::start().await;
    let session = client(&fake).connect().await.unwrap();
    assert_eq!(session.account, ACCOUNT);
    assert!(session.submission);
    assert_eq!(session.api.as_str(), format!("https://{HOST}/jmap/api/"));
    assert!(session.download.contains("{blobId}"));
    assert_eq!(session.state, "s1");
    // Fastmail's limits, under this crate's own maximum.
    assert_eq!(
        session.limits,
        Limits {
            calls: 16,
            objects: 500,
            request_bytes: 10_000_000,
            concurrent: 4,
        }
    );
}

#[tokio::test]
async fn limits_without_a_bound_are_clamped() {
    let fake = FakeJmap::start().await;
    fake.set_limit("maxCallsInRequest", json!(u64::MAX));
    fake.set_limit("maxObjectsInGet", json!(1e300));
    fake.set_limit("maxSizeRequest", json!(9_007_199_254_740_993_u64));
    fake.set_limit("maxConcurrentRequests", json!(2));
    let limits = client(&fake).connect().await.unwrap().limits;
    assert_eq!(
        limits,
        Limits {
            calls: 16,
            objects: 500,
            request_bytes: 10 << 20,
            concurrent: 2,
        }
    );
    for bad in [json!(0), json!(-1), json!("50"), json!(null), json!(0.5)] {
        fake.set_limit("maxCallsInRequest", bad.clone());
        let err = client(&fake).connect().await.unwrap_err();
        assert!(matches!(err, Error::Server { .. }), "{bad}: {err:?}");
    }
}

/// A self-hosted server on another port: its own origin is allowed, the default port of the
/// same host is not.
#[tokio::test]
async fn a_session_on_another_port_keeps_its_requests_on_that_port() {
    let fake = FakeJmap::start().await;
    let session = format!("https://{HOST}:8443/jmap/session");
    for field in ["apiUrl", "downloadUrl", "uploadUrl", "eventSourceUrl"] {
        let url = fake.state().session[field].as_str().unwrap().to_owned();
        let moved = url.replace(
            &format!("https://{HOST}/"),
            &format!("https://{HOST}:8443/"),
        );
        fake.state().session[field] = json!(moved);
    }
    let jmap = Jmap::routed(
        SignIn::Bearer(FakeToken::new(TOKEN)),
        &session,
        &[],
        &fake.uri(),
    )
    .unwrap();
    let got = jmap.connect().await.unwrap();
    assert_eq!(got.api.as_str(), format!("https://{HOST}:8443/jmap/api/"));
    fake.state().session["apiUrl"] = json!(format!("https://{HOST}/jmap/api/"));
    assert!(matches!(jmap.connect().await, Err(Error::Server { .. })));
}

#[tokio::test]
async fn a_session_url_on_another_host_is_refused_before_any_request() {
    for (field, url) in [
        ("apiUrl", "https://evil.example/jmap/api/".to_owned()),
        ("apiUrl", format!("http://{HOST}/jmap/api/")),
        ("apiUrl", format!("https://{HOST}:8443/jmap/api/")),
        ("apiUrl", format!("https://user@{HOST}/jmap/api/")),
        ("apiUrl", format!("https://{HOST}.evil.example/jmap/api/")),
        ("apiUrl", format!("https://{HOST}./jmap/api/")),
        ("apiUrl", "/jmap/api/".to_owned()),
        (
            "downloadUrl",
            "https://evil.example/{accountId}/{blobId}/{name}".to_owned(),
        ),
        (
            "downloadUrl",
            "https://{accountId}.example.com/{blobId}".to_owned(),
        ),
        (
            "uploadUrl",
            "https://evil.example/upload/{accountId}/".to_owned(),
        ),
        (
            "eventSourceUrl",
            "https://evil.example/es/?types={types}".to_owned(),
        ),
        // The same site on another port, or a name that only ends like the site.
        (
            "apiUrl",
            "https://api.example.com:8443/jmap/api/".to_owned(),
        ),
        (
            "apiUrl",
            "https://example.com.evil.example/jmap/api/".to_owned(),
        ),
        ("apiUrl", "https://evilexample.com/jmap/api/".to_owned()),
    ] {
        let fake = FakeJmap::start().await;
        fake.state().session[field] = json!(url);
        let jmap = client(&fake);
        let err = jmap.connect().await.unwrap_err();
        assert!(
            matches!(err, Error::Server { .. }),
            "{field} {url}: {err:?}"
        );
        assert!(!err.to_string().contains("evil"), "{err}");
        // `folders` reads the session again and still sends nothing to the API.
        assert!(jmap.folders().await.is_err());
        assert!(fake.state().requests.is_empty(), "{field} {url}");
    }
}

/// A self-hosted server can name its API on another host of its own domain (Stalwart: the
/// session on `mail.example.com`, the API on its public URL `api.example.com`).
#[tokio::test]
async fn a_session_may_name_other_hosts_of_its_own_site() {
    let fake = FakeJmap::start().await;
    for field in ["apiUrl", "downloadUrl", "uploadUrl", "eventSourceUrl"] {
        let url = fake.state().session[field].as_str().unwrap().to_owned();
        let moved = url.replace(&format!("https://{HOST}/"), "https://api.example.com/");
        fake.state().session[field] = json!(moved);
    }
    let jmap = client(&fake);
    let session = jmap.connect().await.unwrap();
    assert_eq!(session.api.as_str(), "https://api.example.com/jmap/api/");
    assert!(session.download.starts_with("https://api.example.com/"));
    assert!(!jmap.folders().await.unwrap().is_empty());
}

/// Two hosts under a public suffix are two sites: `github.io` gives each name its own.
#[tokio::test]
async fn hosts_under_a_public_suffix_are_not_one_site() {
    let fake = FakeJmap::start().await;
    for field in ["apiUrl", "downloadUrl", "uploadUrl", "eventSourceUrl"] {
        let url = fake.state().session[field].as_str().unwrap().to_owned();
        let moved = url.replace(&format!("https://{HOST}/"), "https://b.github.io/");
        fake.state().session[field] = json!(moved);
    }
    let jmap = Jmap::routed(
        SignIn::Bearer(FakeToken::new(TOKEN)),
        "https://a.github.io/jmap/session",
        &[],
        &fake.uri(),
    )
    .unwrap();
    assert!(matches!(jmap.connect().await, Err(Error::Server { .. })));
    assert!(fake.state().requests.is_empty());
}

#[tokio::test]
async fn pinned_hosts_allow_the_providers_other_hosts_and_nothing_else() {
    let fake = FakeJmap::start().await;
    let download = "https://www.usercontent.example/jmap/download/{accountId}/{blobId}/{name}";
    fake.state().session["downloadUrl"] = json!(download);
    let pins = [HOST, "www.usercontent.example"];
    let jmap = Jmap::routed(
        SignIn::Bearer(FakeToken::new(TOKEN)),
        SESSION,
        &pins,
        &fake.uri(),
    )
    .unwrap();
    assert_eq!(jmap.connect().await.unwrap().download, download);
    // Without the pin, the session's own site only.
    assert!(matches!(
        client(&fake).connect().await,
        Err(Error::Server { .. })
    ));
    // A session URL off the pins is never asked.
    let off = Jmap::routed(
        SignIn::Bearer(FakeToken::new(TOKEN)),
        SESSION,
        &["api.example.com"],
        &fake.uri(),
    );
    assert!(matches!(off, Err(Error::Invalid(_))));
    for bad in ["http://jmap.example.com/jmap/session", "not a url"] {
        assert!(matches!(
            Jmap::new(SignIn::Bearer(FakeToken::new(TOKEN)), bad, &[]),
            Err(Error::Invalid(_))
        ));
    }
}

#[tokio::test]
async fn a_session_without_jmap_mail_is_rejected() {
    let fake = FakeJmap::start().await;
    fake.state().session["capabilities"]
        .as_object_mut()
        .unwrap()
        .remove("urn:ietf:params:jmap:mail");
    assert!(matches!(
        client(&fake).connect().await,
        Err(Error::Rejected(_))
    ));
    let fake = FakeJmap::start().await;
    fake.state().session["accounts"][ACCOUNT]["accountCapabilities"]
        .as_object_mut()
        .unwrap()
        .remove("urn:ietf:params:jmap:mail");
    assert!(matches!(
        client(&fake).connect().await,
        Err(Error::Rejected(_))
    ));
    let fake = FakeJmap::start().await;
    fake.state().session["primaryAccounts"]["urn:ietf:params:jmap:mail"] = json!("../evil");
    assert!(matches!(
        client(&fake).connect().await,
        Err(Error::Rejected(_))
    ));
}

#[tokio::test]
async fn folders_come_with_their_roles() {
    let fake = FakeJmap::start().await;
    let folders = client(&fake).folders().await.unwrap();
    let got: Vec<(&str, &str, Option<FolderRole>)> = folders
        .iter()
        .map(|f| (f.remote_id.as_str(), f.name.as_str(), f.role))
        .collect();
    assert_eq!(
        got,
        [
            ("mb-inbox", "Inbox", Some(FolderRole::Inbox)),
            ("mb-sent", "Sent", Some(FolderRole::Sent)),
            ("mb-drafts", "Drafts", Some(FolderRole::Drafts)),
            ("mb-trash", "Trash", Some(FolderRole::Trash)),
            ("mb-junk", "Spam", Some(FolderRole::Spam)),
            ("mb-archive", "Archive", Some(FolderRole::Archive)),
            ("mb-travel", "Travel", None),
        ]
    );
}

#[tokio::test]
async fn a_second_folder_with_a_role_does_not_take_it() {
    let fake = FakeJmap::start().await;
    fake.state()
        .mailboxes
        .push(mailbox("mb-inbox2", "Also inbox", Some("inbox")));
    let folders = client(&fake).folders().await.unwrap();
    let inboxes: Vec<&str> = folders
        .iter()
        .filter(|f| f.role == Some(FolderRole::Inbox))
        .map(|f| f.remote_id.as_str())
        .collect();
    assert_eq!(inboxes, ["mb-inbox"]);
}

#[tokio::test]
async fn folders_follow_the_session_limits() {
    let fake = FakeJmap::start().await;
    fake.set_limit("maxObjectsInGet", json!(2));
    fake.set_limit("maxCallsInRequest", json!(2));
    let folders = client(&fake).folders().await.unwrap();
    assert_eq!(folders.len(), 7);
    let requests = fake.calls();
    // 4 query pages of 2 ids (the last one has 1), then 4 gets in 2 requests.
    let names: Vec<Vec<&str>> = requests
        .iter()
        .map(|calls| calls.iter().map(|c| c[0].as_str().unwrap()).collect())
        .collect();
    assert_eq!(
        names,
        [
            vec!["Mailbox/query"],
            vec!["Mailbox/query"],
            vec!["Mailbox/query"],
            vec!["Mailbox/query"],
            vec!["Mailbox/get", "Mailbox/get"],
            vec!["Mailbox/get", "Mailbox/get"],
        ]
    );
    for calls in &requests {
        for call in calls {
            assert!(call[1]["ids"].as_array().is_none_or(|ids| ids.len() <= 2));
        }
    }
}

#[tokio::test]
async fn a_request_is_split_to_the_servers_size_limit() {
    let fake = FakeJmap::start().await;
    fake.set_limit("maxObjectsInGet", json!(1));
    // About two of the gets fit in one request body.
    fake.set_limit("maxSizeRequest", json!(400));
    let folders = client(&fake).folders().await.unwrap();
    assert_eq!(folders.len(), 7);
    let gets: usize = fake
        .state()
        .requests
        .iter()
        .filter(|r| r.to_string().contains("Mailbox/get"))
        .count();
    assert!(gets > 1 && gets < 7, "{gets} requests");
    // One call larger than the limit cannot be split.
    fake.set_limit("maxSizeRequest", json!(10));
    assert!(matches!(
        client(&fake).folders().await,
        Err(Error::Rejected(_))
    ));
}

#[tokio::test]
async fn a_folder_list_that_changed_between_pages_is_read_again_later() {
    let fake = FakeJmap::start().await;
    fake.set_limit("maxObjectsInGet", json!(3));
    fake.state().query_state_after = Some(1);
    assert!(matches!(
        client(&fake).folders().await,
        Err(Error::Server { .. })
    ));
}

#[tokio::test]
async fn http_failures_map_to_the_contract_kinds() {
    let fault = |status, retry_after| Fault {
        status,
        retry_after,
        body: json!({}),
    };
    /// A fault, and a test of the error it must give.
    type Case = (Fault, fn(&Error) -> bool);
    let cases: Vec<Case> = vec![
        (fault(503, None), |e| {
            matches!(
                e,
                Error::Server {
                    retry_after: None,
                    ..
                }
            )
        }),
        (fault(429, Some(1)), |e| {
            matches!(
                e,
                Error::Server {
                    retry_after: Some(1),
                    ..
                }
            )
        }),
        (fault(403, None), |e| matches!(e, Error::Auth(_))),
        (fault(404, None), |e| matches!(e, Error::NotFound(_))),
        (
            Fault {
                status: 400,
                retry_after: None,
                body: json!({"type": "urn:ietf:params:jmap:error:unknownCapability"}),
            },
            |e| matches!(e, Error::Rejected(_)),
        ),
    ];
    for (fault, want) in cases {
        let fake = FakeJmap::start().await;
        let status = fault.status;
        fake.state().faults.push_back(fault);
        let err = client(&fake).connect().await.unwrap_err();
        assert!(want(&err), "{status}: {err:?}");
    }
}

/// Stalwart's answer past `maxConcurrentRequests`: other clients of the account (another
/// computer, a phone) count too, so it is a wait, never a request that fails for good.
fn in_flight() -> Fault {
    Fault {
        status: 400,
        retry_after: None,
        body: json!({
            "type": "urn:ietf:params:jmap:error:limit",
            "status": 400,
            "detail": "The request exceeds the maximum number of concurrent requests.",
            "limit": "maxConcurrentRequests",
        }),
    }
}

#[tokio::test]
async fn a_limit_on_requests_in_flight_waits_and_tries_again() {
    let fake = FakeJmap::start().await;
    fake.state().faults.extend([in_flight(), in_flight()]);
    let jmap = client(&fake);
    assert_eq!(jmap.connect().await.unwrap().account, ACCOUNT);
    fake.state().faults.push_back(in_flight());
    assert!(!jmap.folders().await.unwrap().is_empty());
    // A limit that stays is `Server`: the sync tries later, a change is not dropped.
    let fake = FakeJmap::start().await;
    fake.state().faults.extend((0..4).map(|_| in_flight()));
    assert!(matches!(
        client(&fake).connect().await,
        Err(Error::Server {
            retry_after: Some(1),
            ..
        })
    ));
}

/// Counts its reads: a password sign-in reads the password for each request.
struct Reads(&'static str, AtomicUsize);

impl PasswordSource for Reads {
    fn password(&self) -> BoxFuture<'_, Result<String>> {
        self.1.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move { Ok(self.0.to_owned()) })
    }
}

fn password(fake: &FakeJmap, secret: &'static str) -> (Jmap, Arc<Reads>) {
    let reads = Arc::new(Reads(secret, AtomicUsize::new(0)));
    let sign_in = SignIn::Password {
        user: USER.into(),
        password: reads.clone(),
    };
    (
        Jmap::routed(sign_in, SESSION, &[], &fake.uri()).unwrap(),
        reads,
    )
}

#[tokio::test]
async fn a_password_signs_in_with_basic_and_is_read_for_each_request() {
    let fake = FakeJmap::start().await;
    let (jmap, reads) = password(&fake, PASSWORD);
    jmap.connect().await.unwrap();
    jmap.folders().await.unwrap();
    let requests = {
        let state = fake.state();
        state.session_reads + state.requests.len()
    };
    assert_eq!(reads.1.load(Ordering::SeqCst), requests);
}

#[tokio::test]
async fn a_refused_password_is_auth_at_once() {
    let fake = FakeJmap::start().await;
    let (jmap, reads) = password(&fake, "wrong-password");
    assert!(matches!(jmap.connect().await, Err(Error::Auth(_))));
    // No second try: a new read gives the same password.
    assert_eq!(reads.1.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_refused_token_is_refreshed_once() {
    let fake = FakeJmap::start().await;
    // The first token is refused; the refresh gives the good one.
    let token = FakeToken::rotating(&["old-token", TOKEN]);
    let jmap = Jmap::routed(SignIn::Bearer(token.clone()), SESSION, &[], &fake.uri()).unwrap();
    jmap.connect().await.unwrap();
    assert_eq!(token.invalidated(), ["old-token"]);

    // A second 401 is `Auth`, and nothing more is asked.
    let token = FakeToken::new("bad-token");
    let jmap = Jmap::routed(SignIn::Bearer(token.clone()), SESSION, &[], &fake.uri()).unwrap();
    assert!(matches!(jmap.folders().await, Err(Error::Auth(_))));
    assert_eq!(fake.state().session_reads, 1);
}

#[tokio::test]
async fn method_errors_map_and_stop_the_batch() {
    for (kind, want) in [
        ("cannotCalculateChanges", "cursor"),
        ("serverUnavailable", "server"),
        ("forbidden", "rejected"),
        ("accountNotFound", "server"),
    ] {
        let fake = FakeJmap::start().await;
        fake.state()
            .method_errors
            .insert("Mailbox/query".into(), kind.into());
        let err = client(&fake).folders().await.unwrap_err();
        let got = match err {
            Error::CursorExpired(_) => "cursor",
            Error::Server { .. } => "server",
            Error::Rejected(_) => "rejected",
            other => panic!("{kind}: {other:?}"),
        };
        assert_eq!(got, want, "{kind}");
        // The first error stops the list: no `Mailbox/get` went out.
        assert_eq!(fake.calls().len(), 1, "{kind}");
    }
}

#[tokio::test]
async fn a_server_that_cannot_be_reached_is_offline() {
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let jmap = Jmap::routed(
        SignIn::Bearer(FakeToken::new(TOKEN)),
        SESSION,
        &[],
        &format!("http://127.0.0.1:{port}"),
    )
    .unwrap();
    assert!(matches!(jmap.connect().await, Err(Error::Offline(_))));
}

/// A small xorshift generator: the same inputs on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// `seed` changed in a few places: bytes flipped, cut, a value replaced by another JSON type.
fn mutated(rng: &mut Rng, seed: &Value) -> Vec<u8> {
    let odd = [
        json!(null),
        json!(-1),
        json!(1e308),
        json!(u64::MAX),
        json!(""),
        json!("\u{0}\u{202e}"),
        json!([]),
        json!({}),
        json!(true),
        json!("x".repeat(300)),
    ];
    let mut value = seed.clone();
    for _ in 0..1 + rng.below(4) {
        let with = odd[rng.below(odd.len())].clone();
        replace_one(rng, &mut value, &with);
    }
    let mut bytes = serde_json::to_vec(&value).unwrap();
    match rng.below(4) {
        0 => {
            let at = rng.below(bytes.len());
            bytes[at] = rng.next() as u8;
        }
        1 => bytes.truncate(rng.below(bytes.len())),
        _ => {}
    }
    bytes
}

fn replace_one(rng: &mut Rng, value: &mut Value, with: &Value) {
    let children: Vec<&mut Value> = match value {
        Value::Object(map) => map.values_mut().collect(),
        Value::Array(list) => list.iter_mut().collect(),
        _ => Vec::new(),
    };
    if children.is_empty() || rng.below(4) == 0 {
        *value = with.clone();
        return;
    }
    let n = children.len();
    let child = children.into_iter().nth(rng.below(n)).unwrap();
    replace_one(rng, child, with);
}

#[tokio::test]
async fn hostile_json_never_panics_and_never_lists_a_foreign_folder() {
    let fake = FakeJmap::start().await;
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let session = jmap::session();
    for _ in 0..300 {
        fake.state().raw_session = Some(mutated(&mut rng, &session));
        if let Ok(session) = client(&fake).connect().await {
            assert!(session.api.host_str() == Some(HOST));
            assert!(session.limits.calls >= 1 && session.limits.objects >= 1);
        }
    }
    fake.state().raw_session = None;
    let query = json!({
        "methodResponses": [["Mailbox/query", {
            "accountId": ACCOUNT, "queryState": "q1", "position": 0, "ids": ["mb-inbox"]
        }, "c0"]],
        "sessionState": "s1"
    });
    let get = json!({
        "methodResponses": [["Mailbox/get", {
            "accountId": ACCOUNT, "state": "m1", "notFound": [],
            "list": [{"id": "mb-inbox", "name": "Inbox", "role": "inbox"}]
        }, "c0"]],
        "sessionState": "s1"
    });
    for seed in [&query, &get] {
        for _ in 0..300 {
            fake.state().raw_api = Some(mutated(&mut rng, seed));
            if let Ok(folders) = client(&fake).folders().await {
                for folder in folders {
                    assert!(
                        folder
                            .remote_id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
                        "{folder:?}"
                    );
                }
            }
        }
    }
}
