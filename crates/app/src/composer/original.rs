//! The Message a composition answers or forwards: its original. It is a stored Message, or the
//! person's own Message while it leaves, which the reader shows under a pending id
//! (`outbox::pending_id`). A pending Message is the server's copy once the sync named it, else
//! its Outbox preview: the bytes its send built. A Message the person took back is no original.

use hyperbox_core::contract::model::{MessageBody, MessageId, MessageMeta};
use hyperbox_core::contract::{Error, Result};
use hyperbox_sync::{Engine, OutboxEnd, OutboxId, OutboxOutcome, OutboxPreview};

use crate::compose::Kind;
use crate::outbox::{pending_id, pending_meta, pending_outbox};

/// What a message id from QML names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Named {
    Stored(MessageId),
    /// The Outbox Message that a pending id names.
    Pending(OutboxId),
}

impl Named {
    /// 0 and up name a stored Message, -2 and down a pending one; -1, and a number that is no id,
    /// name none.
    pub fn of(id: f64) -> Option<Self> {
        if id >= 0.0 {
            Some(Self::Stored(MessageId(id as i64)))
        } else {
            pending_outbox(id as i64).map(Self::Pending)
        }
    }
}

/// An original, ready for a reply, a quote or a forward.
pub struct Original {
    /// Its headers. `meta.id` is the id it was named by: a pending Message keeps its pending id,
    /// also when its copy stands in, so the answers to QML carry the id QML asked with.
    pub meta: MessageMeta,
    pub body: MessageBody,
    /// The stored Message that a reply to it marks answered and whose provider thread the reply
    /// joins: itself, its copy, or for a pending Message not synced yet, the Message it answers
    /// while that is stored. With none, a reply threads by its headers alone.
    pub answers: Option<MessageId>,
    /// The Outbox Message whose preview stands in while its copy is not known: its files are in
    /// the Outbox while its row is there, and on the server only once the sync names the copy.
    /// `None`: they are on the server, at `meta.remote_id`.
    pub preview: Option<OutboxId>,
}

/// The original that `named` names. `Error::NotFound` when it is gone: a stored Message the sync
/// removed, a pending Message the person took back, or one whose preview is gone and whose copy
/// is not known.
pub async fn original(engine: &Engine, named: Named) -> Result<Original> {
    match named {
        Named::Stored(id) => stored(engine, id).await,
        Named::Pending(outbox) => pending(engine, outbox).await,
    }
}

/// The original that a composition of `kind` takes when it is saved or sent. A reply whose
/// pending original is gone answers `fallback` instead, the Message that one answered: a draft
/// can outlive the previews (a restart forgets them). A forward never falls back, as it would send
/// that other Message. `None` when there is no original. A stored original that is gone stays an
/// error, as before.
pub async fn for_send(
    engine: &Engine,
    kind: Kind,
    named: Option<Named>,
    fallback: Option<MessageId>,
) -> Result<Option<Original>> {
    match named {
        None => Ok(None),
        Some(Named::Stored(id)) => stored(engine, id).await.map(Some),
        Some(Named::Pending(outbox)) => match pending(engine, outbox).await {
            Err(Error::NotFound(_)) => match fallback.filter(|_| kind.is_reply()) {
                Some(id) => found(stored(engine, id).await),
                None => Ok(None),
            },
            original => original.map(Some),
        },
    }
}

/// What a send takes of its original.
#[derive(Debug, Clone, Copy)]
pub struct Taken {
    pub kind: Kind,
    /// The original's files are in the draft, or the person took them out: the composer had them.
    pub files_added: bool,
    /// The original's text is in the person's text already (`Request::quote_in_text`).
    pub quote_in_text: bool,
}

/// The original that `named` names, with its body on this computer: a body that is still on the
/// server downloads first (an IMAP sync brings the headers alone, and the body names the files).
/// The error of the download when it did not come.
pub async fn downloaded(engine: &Engine, named: Named) -> Result<Original> {
    let known = original(engine, named).await?;
    let Some(id) = known.answers.filter(|_| known.body.missing) else {
        return Ok(known);
    };
    let (thread, _, _) = engine.read(move |store| store.message(id)).await?;
    engine.fetch_expanded_bodies(thread, &[id]).await?;
    let known = original(engine, named).await?;
    if known.body.missing {
        return Err(Error::Server {
            message: "Hyperbox could not download the original message.".into(),
            retry_after: None,
        });
    }
    Ok(known)
}

/// The original that a send takes (`for_send`). A forward is its original: without the body or
/// the files it does not leave. It waits for no download, as the sends go one after the other: the
/// composer holds Send until it has them (`downloaded`), and this check is the last one. A reply
/// can leave without its quote.
pub async fn to_send(
    engine: &Engine,
    taken: Taken,
    named: Option<Named>,
    fallback: Option<MessageId>,
) -> Result<Option<Original>> {
    let original = for_send(engine, taken.kind, named, fallback).await?;
    let Some(forwarded) = original.as_ref().filter(|_| taken.kind == Kind::Forward) else {
        return Ok(original);
    };
    if forwarded.body.missing && !(taken.quote_in_text && taken.files_added) {
        return Err(Error::Invalid(
            "The original message is not downloaded yet. Wait, then send again.".into(),
        ));
    }
    if !forwarded.meta.attachments.is_empty() && !taken.files_added {
        return Err(Error::Invalid(
            "The original’s attachments are not added yet. Wait, then send again.".into(),
        ));
    }
    Ok(original)
}

/// `Ok(None)` for a Message that is gone.
fn found<T>(result: Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(Error::NotFound(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

async fn stored(engine: &Engine, id: MessageId) -> Result<Original> {
    let (_, meta, body) = engine.read(move |store| store.message(id)).await?;
    Ok(Original {
        answers: Some(meta.id),
        preview: None,
        meta,
        body,
    })
}

/// The reads that find a pending Message. Each is a call of its own, and the person can take the
/// Message back between two of them: a test plays that.
trait Reads {
    /// How it left the Outbox (`Engine::outbox_outcome`).
    fn outcome(
        &self,
        outbox: OutboxId,
    ) -> impl Future<Output = Result<Option<OutboxOutcome>>> + Send;
    /// Its preview (`Engine::outbox_preview`), which can wait for its parse.
    fn preview(&self, outbox: OutboxId) -> impl Future<Output = Result<OutboxPreview>> + Send;
    /// The stored Message that is its server's copy.
    fn copy(&self, id: MessageId) -> impl Future<Output = Result<Original>> + Send;
}

impl Reads for Engine {
    async fn outcome(&self, outbox: OutboxId) -> Result<Option<OutboxOutcome>> {
        self.outbox_outcome(outbox).await
    }

    async fn preview(&self, outbox: OutboxId) -> Result<OutboxPreview> {
        self.outbox_preview(outbox).await
    }

    async fn copy(&self, id: MessageId) -> Result<Original> {
        stored(self, id).await
    }
}

async fn pending(reads: &impl Reads, outbox: OutboxId) -> Result<Original> {
    // The preview first: its read can wait for its parse, and the person can take the Message
    // back meanwhile. An outcome never goes back from undone, so the read of the outcome after
    // it sees every Undo that came before.
    let preview = found(reads.preview(outbox).await)?;
    let copy = match reads.outcome(outbox).await? {
        Some(outcome) => match outcome.how {
            // The person chose not to send it: its preview may still be kept, for a day at most.
            OutboxEnd::Undone { .. } => {
                return Err(Error::NotFound(format!(
                    "outbox message {} was taken back",
                    outbox.0
                )));
            }
            // A copy that went since (moved, deleted) is no copy.
            OutboxEnd::Sent { .. } => match outcome.copy {
                Some(copy) => found(reads.copy(copy.message).await)?,
                None => None,
            },
        },
        None => None,
    };
    of_pending(outbox, copy, preview)
        .ok_or_else(|| Error::NotFound(format!("the original of outbox message {}", outbox.0)))
}

/// The pending Message `outbox` from what is known of it: the server's copy (`stored`), once the
/// sync named one that is still in the store, and its preview. The copy stands in once it is
/// known, as it is what the server has. While its body is not downloaded, the copy knows neither
/// its body nor its files (`MessageBody::missing`), and the preview gives them: what left is
/// what the person sees and answers. `None` when neither is there.
fn of_pending(
    outbox: OutboxId,
    copy: Option<Original>,
    preview: Option<OutboxPreview>,
) -> Option<Original> {
    let Some(mut copy) = copy else {
        let preview = preview?;
        return Some(Original {
            // `thread` is `None` once the answered Message is gone from the store.
            answers: preview.reply.filter(|_| preview.thread.is_some()),
            meta: pending_meta(outbox, preview.meta),
            body: preview.body,
            preview: Some(outbox),
        });
    };
    copy.meta.id = MessageId(pending_id(outbox));
    if copy.body.missing
        && let Some(preview) = preview
    {
        copy.meta.attachments = preview.meta.attachments;
        copy.body = preview.body;
    }
    Some(copy)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;
    use crate::compose::{Recipient, Request};
    use hyperbox_core::contract::model::{
        AccountId, Address, AttachmentInfo, Flags, MessageBody, ThreadId,
    };

    #[test]
    fn qml_ids_name_a_stored_or_a_pending_message() {
        assert_eq!(Named::of(0.0), Some(Named::Stored(MessageId(0))));
        assert_eq!(Named::of(42.0), Some(Named::Stored(MessageId(42))));
        assert_eq!(Named::of(-2.0), Some(Named::Pending(OutboxId(1))));
        assert_eq!(Named::of(-8.0), Some(Named::Pending(OutboxId(7))));
        for none in [-1.0, -1.5, -0.5, f64::NAN] {
            assert_eq!(Named::of(none), None, "{none}");
        }
    }

    const SENT: &str = "Push it to 10:30, please.";

    fn me() -> Address {
        Address {
            name: None,
            email: "omar@example.org".into(),
        }
    }

    fn plan() -> AttachmentInfo {
        AttachmentInfo {
            name: "plan.pdf".into(),
            mime_type: "application/pdf".into(),
            size: 17,
            part: "2".into(),
            inline: false,
        }
    }

    /// The person's own Message with Lina's address, as a parse of its bytes gives it.
    fn mine(id: i64, remote: &str, date: i64, attachments: Vec<AttachmentInfo>) -> MessageMeta {
        MessageMeta {
            id: MessageId(id),
            account: AccountId(1),
            remote_id: remote.into(),
            message_id: Some("a1@example.org".into()),
            in_reply_to: Some("m1@example.com".into()),
            references: vec!["m1@example.com".into()],
            provider_thread: None,
            subject: "Re: Flight change".into(),
            from: me(),
            reply_to: vec![],
            to: vec![Address {
                name: Some("Lina Haddad".into()),
                email: "lina@example.com".into(),
            }],
            cc: vec![],
            bcc: vec![],
            date,
            snippet: String::new(),
            flags: Flags::default(),
            folders: vec![],
            attachments,
            automated: false,
            list_post: None,
            size: 0,
        }
    }

    fn text(text: &str) -> MessageBody {
        MessageBody {
            text: Some(text.into()),
            html: None,
            missing: false,
        }
    }

    const MISSING: MessageBody = MessageBody {
        text: None,
        html: None,
        missing: true,
    };

    fn preview(thread: Option<i64>) -> OutboxPreview {
        OutboxPreview {
            reply: Some(MessageId(40)),
            thread: thread.map(ThreadId),
            meta: mine(0, "", 1_800_000_000, vec![plan()]),
            body: text(SENT),
        }
    }

    /// The server's copy as the store has it: a Summary of the sent headers, its body (and so its
    /// files) still on the server when `body` is missing.
    fn copy(body: MessageBody) -> Original {
        let meta = mine(70, "sent-copy", 1_800_000_009, vec![]);
        Original {
            answers: Some(meta.id),
            preview: None,
            meta,
            body,
        }
    }

    /// A pending Message is its copy once the sync named one; while the copy's body is not
    /// downloaded, what the person sent stands in for the body and the files, so a reply quotes
    /// it and a forward carries it.
    #[test]
    fn a_pending_message_is_its_copy_with_what_left_until_its_body_is_in() {
        let outbox = OutboxId(7);
        let pending = MessageId(-8);

        let synced = of_pending(outbox, Some(copy(text("As the server has it."))), None).unwrap();
        assert_eq!(
            (synced.meta.id, synced.answers, synced.preview),
            (pending, Some(MessageId(70)), None)
        );
        assert_eq!(synced.meta.remote_id, "sent-copy");
        assert_eq!(synced.body, text("As the server has it."));

        let loading = of_pending(outbox, Some(copy(MISSING)), Some(preview(Some(5)))).unwrap();
        assert_eq!(
            (loading.meta.id, loading.answers, loading.preview),
            (pending, Some(MessageId(70)), None),
            "the copy's: its reply joins the copy, and its files come from the server"
        );
        assert_eq!(
            (loading.meta.remote_id.as_str(), loading.meta.date),
            ("sent-copy", 1_800_000_009),
            "the copy's headers"
        );
        assert_eq!(loading.meta.attachments, [plan()], "the files that left");
        assert_eq!(loading.body, text(SENT));
        let quote =
            crate::compose::quote(Kind::Reply, &loading.meta, &loading.body, 0).expect("a quote");
        assert!(quote.text().contains(SENT), "{}", quote.text());
        let forward = Request {
            kind: Kind::Forward,
            account: 1,
            recipients: vec![Recipient::typed("sara@example.com")],
            subject: "Fwd: Flight change".into(),
            text: "FYI".into(),
            html: None,
            plain: false,
            message: pending.0,
            at: None,
            from: None,
            signature: None,
            quote_in_text: false,
            inline_files: vec![],
        };
        let sent = forward.body(Some((&loading.meta, &loading.body)), 0);
        assert!(sent.text.contains(SENT), "{}", sent.text);

        let alone = of_pending(outbox, Some(copy(MISSING)), None).unwrap();
        assert!(
            alone.body.missing && alone.meta.attachments.is_empty(),
            "with no preview, the copy as it is"
        );
    }

    /// Before its copy is known, a pending Message is its preview, and a reply joins the Message it
    /// answered while that is stored.
    #[test]
    fn a_pending_message_is_its_preview_until_its_copy_is_known() {
        let outbox = OutboxId(7);
        let left = of_pending(outbox, None, Some(preview(Some(5)))).unwrap();
        assert_eq!(
            (left.meta.id, left.answers, left.preview),
            (MessageId(-8), Some(MessageId(40)), Some(outbox))
        );
        assert!(left.meta.flags.seen, "the person's own Message is read");
        assert_eq!(left.meta.attachments, [plan()]);
        assert_eq!(left.body, text(SENT));

        let orphan = of_pending(outbox, None, Some(preview(None))).unwrap();
        assert_eq!(
            orphan.answers, None,
            "the answered Message is gone: the reply threads by its headers"
        );
        assert!(of_pending(outbox, None, None).is_none());
    }

    /// A Message in the Outbox that the person takes back while its preview is read, as when
    /// the read waits for the parse.
    struct TakenBackWhileRead {
        undone: AtomicBool,
    }

    impl Reads for TakenBackWhileRead {
        async fn outcome(&self, outbox: OutboxId) -> Result<Option<OutboxOutcome>> {
            Ok(self.undone.load(Ordering::SeqCst).then(|| OutboxOutcome {
                id: outbox,
                account: AccountId(1),
                message_id: "a1@example.org".into(),
                replied_message_id: Some("m1@example.com".into()),
                how: OutboxEnd::Undone {
                    at_ms: 1_800_000_000_500,
                },
                copy: None,
            }))
        }

        async fn preview(&self, _: OutboxId) -> Result<OutboxPreview> {
            self.undone.store(true, Ordering::SeqCst);
            Ok(preview(Some(5)))
        }

        async fn copy(&self, id: MessageId) -> Result<Original> {
            Err(Error::NotFound(format!("message {}", id.0)))
        }
    }

    /// An Undo that comes while the original is read wins: a reply or a quote never takes the
    /// text of a Message that did not leave.
    #[tokio::test]
    async fn a_message_taken_back_while_it_is_read_is_no_original() {
        let reads = TakenBackWhileRead {
            undone: AtomicBool::new(false),
        };
        assert!(matches!(
            pending(&reads, OutboxId(7)).await,
            Err(Error::NotFound(_))
        ));
    }
}
