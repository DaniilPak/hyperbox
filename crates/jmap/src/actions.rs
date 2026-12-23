//! Changes to one message: read, flag, answered, move, archive and trash, each one `Email/set`
//! update (RFC 8621 §4.6); and a copy stored in a mailbox (`Email/import`).
//!
//! - A flag change patches only the keywords that changed (`keywords/$seen`), so a change made
//!   in another client stays. A keyword is removed with `null`, never `false`: some servers
//!   refuse `false` as an invalid property.
//! - A move patches only the mailboxes added and removed (`mailboxIds/<id>`). An Email can be
//!   in several mailboxes, so labels work too. Archive is such a move.
//! - Trash sets the Email's mailboxes to the Trash mailbox alone, found by its role. Nothing is
//!   destroyed: the server decides when trashed mail goes.
//! - Every change is safe to send again after a lost answer: the same patch gives the same
//!   Email. JMAP ids survive a move, so the id never changes (`Applied::Unchanged`).
//! - An Email that the server has no more (`notFound`) is a success: the change has nothing
//!   left to do, and the next sync removes it.

use hyperbox_core::contract::model::{FlagChanges, Flags};
use hyperbox_core::contract::source::{Action, Applied};
use hyperbox_core::contract::{Error, Result};
use hyperbox_net::Lane;
use jiff::Timestamp;
use serde_json::{Map, Value, json};

use crate::api::{Api, Body, Call};
use crate::error;
use crate::session::is_id;

pub(crate) async fn apply(api: &Api, action: &Action) -> Result<Applied> {
    let (remote_id, patch) = match action {
        Action::SetFlags { remote_id, changes } => (remote_id, flags(changes)),
        Action::Move {
            remote_id,
            add,
            remove,
        } => (remote_id, moved(add, remove)?),
        Action::Trash { remote_id } => {
            let trash = trash(api).await?;
            (remote_id, json!({ "mailboxIds": { trash: true } }))
        }
    };
    if !is_id(remote_id) {
        return Err(Error::Invalid("not a JMAP message id".into()));
    }
    if patch.as_object().is_some_and(Map::is_empty) {
        return Ok(Applied::Unchanged);
    }
    let session = api.session_in(Lane::Now).await?;
    let call = Call {
        name: "Email/set",
        args: json!({ "accountId": session.account, "update": { remote_id: patch } }),
    };
    let answer = api.call_in(&[call], Lane::Now).await?.remove(0);
    if answer["updated"].get(remote_id).is_some() {
        return Ok(Applied::Unchanged);
    }
    match answer["notUpdated"].get(remote_id) {
        Some(refusal) if refusal["type"] == "notFound" => Ok(Applied::Unchanged),
        Some(refusal) => Err(set_error(refusal)),
        None => Err(error::unreadable()),
    }
}

/// Stores `raw` in the mailbox `folder` with `flags` (`Email/import`).
pub(crate) async fn append(api: &Api, folder: &str, raw: &[u8], flags: Flags) -> Result<()> {
    if !is_id(folder) {
        return Err(Error::Invalid("not a JMAP mailbox id".into()));
    }
    let blob = api
        .upload(Body {
            bytes: raw.to_vec(),
            kind: "message/rfc822",
        })
        .await?;
    let mut keywords = Map::new();
    for (keyword, on) in [
        ("$seen", flags.seen),
        ("$flagged", flags.starred),
        ("$answered", flags.answered),
        ("$draft", flags.draft),
    ] {
        if on {
            keywords.insert(keyword.into(), Value::Bool(true));
        }
    }
    let mut email =
        json!({ "blobId": blob, "mailboxIds": { folder: true }, "keywords": keywords });
    // Without it the server takes the time of the import, and old mail looks new.
    let date = hyperbox_mime::headers::date(raw).and_then(|at| Timestamp::from_second(at).ok());
    if let Some(date) = date {
        email["receivedAt"] = json!(date.min(Timestamp::now()).to_string());
    }
    let session = api.session_in(Lane::Now).await?;
    let call = Call {
        name: "Email/import",
        args: json!({ "accountId": session.account, "emails": { "m": email } }),
    };
    let answer = api.call_in(&[call], Lane::Now).await?.remove(0);
    if answer["created"].get("m").is_some() {
        return Ok(());
    }
    Err(set_error(&answer["notCreated"]["m"]))
}

/// The keywords that change, as patch paths; `null` removes one.
fn flags(changes: &FlagChanges) -> Value {
    let mut patch = Map::new();
    for (keyword, change) in [
        ("$seen", changes.seen),
        ("$flagged", changes.starred),
        ("$answered", changes.answered),
    ] {
        if let Some(on) = change {
            let value = if on { Value::Bool(true) } else { Value::Null };
            patch.insert(format!("keywords/{keyword}"), value);
        }
    }
    Value::Object(patch)
}

/// The mailboxes added and removed, as patch paths. A mailbox both added and removed is added.
fn moved(add: &[String], remove: &[String]) -> Result<Value> {
    let mut patch = Map::new();
    for id in remove.iter().chain(add) {
        if !is_id(id) {
            return Err(Error::Invalid("not a JMAP mailbox id".into()));
        }
    }
    for id in remove {
        patch.insert(format!("mailboxIds/{id}"), Value::Null);
    }
    for id in add {
        patch.insert(format!("mailboxIds/{id}"), Value::Bool(true));
    }
    Ok(Value::Object(patch))
}

/// The id of the mailbox with the `trash` role.
async fn trash(api: &Api) -> Result<String> {
    let session = api.session_in(Lane::Now).await?;
    let call = Call {
        name: "Mailbox/query",
        args: json!({ "accountId": session.account, "filter": { "role": "trash" } }),
    };
    let answer = api.call_in(&[call], Lane::Now).await?.remove(0);
    let id = answer["ids"]
        .as_array()
        .and_then(|ids| ids.first())
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Rejected("this account has no Trash folder".into()))?;
    if !is_id(id) {
        return Err(error::unreadable());
    }
    Ok(id.to_owned())
}

/// A refused update (a SetError, RFC 8620 §5.3). Only `rateLimit` (RFC 8621 §7.5) can work
/// later; every other refusal fails again the same way.
fn set_error(refusal: &Value) -> Error {
    let kind = refusal["type"].as_str().unwrap_or("");
    if kind == "rateLimit" {
        return Error::Server {
            message: "the JMAP server asked Hyperbox to wait".into(),
            retry_after: None,
        };
    }
    error::from_method(&json!({ "type": kind }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_patch_only_what_changed_and_remove_with_null() {
        let patch = flags(&FlagChanges {
            seen: Some(true),
            starred: Some(false),
            answered: None,
        });
        assert_eq!(
            patch,
            json!({ "keywords/$seen": true, "keywords/$flagged": null })
        );
        assert_eq!(flags(&FlagChanges::default()), json!({}));
    }

    #[test]
    fn a_move_patches_the_mailboxes_and_refuses_a_bad_id() {
        let patch = moved(&["mb-archive".into()], &["mb-inbox".into()]).unwrap();
        assert_eq!(
            patch,
            json!({ "mailboxIds/mb-inbox": null, "mailboxIds/mb-archive": true })
        );
        assert!(matches!(
            moved(&["a/b".into()], &[]),
            Err(Error::Invalid(_))
        ));
    }

    #[test]
    fn set_errors_map_to_what_the_app_does() {
        assert!(matches!(
            set_error(&json!({ "type": "rateLimit" })),
            Error::Server { .. }
        ));
        for kind in [
            "invalidProperties",
            "tooManyMailboxes",
            "forbidden",
            "",
            "x",
        ] {
            assert!(
                matches!(set_error(&json!({ "type": kind })), Error::Rejected(_)),
                "{kind}"
            );
        }
    }
}
