//! Sending and stored copies against the fake.

use hyperbox_conformance::jmap::{ACCOUNT, FakeJmap};
use hyperbox_core::contract::Error;
use hyperbox_core::contract::model::Flags;
use hyperbox_core::contract::source::{MailSource, MailSubmission, SentCopy};
use serde_json::json;

use super::{client, in_flight};

const RAW: &[u8] = b"From: Lina <lina@example.com>\r\n\
To: Omar <omar@example.com>\r\n\
Cc: sam@example.com\r\n\
Bcc: hidden@example.com\r\n\
Subject: Plans\r\n\
Message-ID: <plans@example.com>\r\n\
\r\n\
See you at noon.\r\n";

fn raw_from(from: &str) -> Vec<u8> {
    String::from_utf8_lossy(RAW)
        .replace("Lina <lina@example.com>", from)
        .into_bytes()
}

#[tokio::test]
async fn a_message_is_sent_and_the_server_keeps_it_in_sent() {
    let fake = FakeJmap::start().await;
    let sent = client(&fake).send(RAW, None).await.unwrap();
    let state = fake.state();
    let email = &state.emails[0];
    assert_eq!(
        sent,
        SentCopy::ServerKept(Some(email["id"].as_str().unwrap().into()))
    );
    // Moved from Drafts to Sent, `$draft` off, by the server on success.
    assert_eq!(email["mailboxIds"], json!({ "mb-sent": true }));
    assert_eq!(email["keywords"], json!({ "$seen": true }));
    let submission = &state.submissions[0];
    assert_eq!(submission["identityId"], "id-lina");
    assert_eq!(
        submission["envelope"],
        json!({
            "mailFrom": { "email": "lina@example.com" },
            "rcptTo": [
                { "email": "omar@example.com" },
                { "email": "sam@example.com" },
                { "email": "hidden@example.com" },
            ],
        })
    );
    // The stored copy has no Bcc.
    let stored =
        String::from_utf8_lossy(&state.blobs[email["blobId"].as_str().unwrap()]).into_owned();
    assert!(!stored.contains("hidden@example.com"), "{stored}");
    assert!(stored.contains("See you at noon."));
}

/// A request refused for the limit on requests in flight did nothing on the server: it goes
/// again, and the message goes out once.
#[tokio::test]
async fn a_send_that_meets_the_in_flight_limit_goes_once() {
    let fake = FakeJmap::start().await;
    let jmap = client(&fake);
    jmap.connect().await.unwrap();
    fake.state().faults.push_back(in_flight());
    jmap.send(RAW, None).await.unwrap();
    fake.state().faults.push_back(in_flight());
    jmap.send(&raw_from("Lina <lina@example.com>"), None)
        .await
        .unwrap();
    assert_eq!(fake.state().submissions.len(), 2);
}

#[tokio::test]
async fn a_wildcard_identity_sends_for_its_domain() {
    let fake = FakeJmap::start().await;
    fake.state().identities = vec![
        json!({ "id": "id-other", "email": "other@example.org" }),
        json!({ "id": "id-any", "email": "*@example.com" }),
    ];
    client(&fake)
        .send(&raw_from("team@example.com"), None)
        .await
        .unwrap();
    assert_eq!(fake.state().submissions[0]["identityId"], "id-any");
}

#[tokio::test]
async fn a_from_address_without_an_identity_is_rejected_before_any_upload() {
    let fake = FakeJmap::start().await;
    let err = client(&fake).send(&raw_from("eve@example.net"), None).await;
    assert!(matches!(err, Err(Error::Rejected(_))), "{err:?}");
    let state = fake.state();
    assert!(state.blobs.is_empty() && state.emails.is_empty());
}

#[tokio::test]
async fn a_refused_submission_sends_nothing_and_leaves_no_copy() {
    let fake = FakeJmap::start().await;
    fake.state().refuse_submission = Some("forbiddenToSend".into());
    let err = client(&fake).send(RAW, None).await;
    assert!(matches!(err, Err(Error::Rejected(_))), "{err:?}");
    let state = fake.state();
    assert!(state.submissions.is_empty());
    assert!(state.emails.is_empty(), "the imported copy is destroyed");
}

#[tokio::test]
async fn a_server_error_after_the_send_is_unconfirmed() {
    for status in [500, 503] {
        let fake = FakeJmap::start().await;
        fake.state().submit_status = Some(status);
        let err = client(&fake).send(RAW, None).await;
        assert_eq!(err, Err(Error::SendUnconfirmed), "{status}");
        // The server did send: only the person may send it again.
        assert_eq!(fake.state().submissions.len(), 1);
    }
}

#[tokio::test]
async fn a_server_failure_of_the_submission_is_unconfirmed() {
    for kind in ["serverFail", "serverPartialFail", "serverUnavailable"] {
        let fake = FakeJmap::start().await;
        fake.state()
            .method_errors
            .insert("EmailSubmission/set".into(), kind.into());
        let err = client(&fake).send(RAW, None).await;
        // The server may have sent it: a retry could send it twice.
        assert_eq!(err, Err(Error::SendUnconfirmed), "{kind}");
    }
}

#[tokio::test]
async fn a_message_without_recipients_or_sender_is_rejected() {
    let fake = FakeJmap::start().await;
    let jmap = client(&fake);
    let alone = b"From: lina@example.com\r\nSubject: x\r\n\r\nx\r\n";
    assert!(matches!(
        jmap.send(alone, None).await,
        Err(Error::Rejected(_))
    ));
    let nobody = b"To: omar@example.com\r\nSubject: x\r\n\r\nx\r\n";
    assert!(matches!(
        jmap.send(nobody, None).await,
        Err(Error::Rejected(_))
    ));
    assert!(fake.calls().is_empty());
}

#[tokio::test]
async fn an_account_that_cannot_send_is_rejected() {
    let fake = FakeJmap::start().await;
    {
        let mut state = fake.state();
        let submission = "urn:ietf:params:jmap:submission";
        let session = &mut state.session;
        session["capabilities"]
            .as_object_mut()
            .unwrap()
            .remove(submission);
        session["accounts"][ACCOUNT]["accountCapabilities"]
            .as_object_mut()
            .unwrap()
            .remove(submission);
    }
    let err = client(&fake).send(RAW, None).await;
    assert!(matches!(err, Err(Error::Rejected(_))), "{err:?}");
}

#[tokio::test]
async fn a_copy_is_stored_in_a_folder_with_its_flags() {
    let fake = FakeJmap::start().await;
    let flags = Flags {
        seen: true,
        ..Flags::default()
    };
    client(&fake).append("mb-travel", RAW, flags).await.unwrap();
    let email = &fake.state().emails[0];
    assert_eq!(email["mailboxIds"], json!({ "mb-travel": true }));
    assert_eq!(email["keywords"], json!({ "$seen": true }));
}
