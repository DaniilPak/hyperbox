//! The GUI enqueues writes in edit order. Closing the application waits for a local write
//! barrier; no save or quit waits for a provider.
use std::collections::HashSet;
use std::sync::mpsc::SyncSender;
use std::time::{SystemTime, UNIX_EPOCH};

use super::*;
use crate::compose::{Field, references, sender, usable_id, valid_address};
use crate::outbox::DraftView;
use hyperbox_core::contract::Result;
use hyperbox_core::contract::model::{Address, Draft, FolderRole, MessageBody, MessageMeta};
use hyperbox_core::contract::source::DraftMirror;
use hyperbox_sync::EditorDraft;
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

pub(super) enum Action {
    Save(String, String, i32),
    Discard(String, i32),
    Open(String),
    /// A server draft read for the editor: it, its MIME draft, its remote id, and the message id
    /// that openServerDraft asked for.
    Imported(Box<(EditorDraft, Draft, String, String)>),
    Barrier(SyncSender<bool>),
}

#[derive(Default)]
pub(super) struct Worker {
    pub(super) failures: HashSet<String>,
    discarded: Option<(String, hyperbox_sync::DiscardedEditor)>,
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// The editor state as a saved draft. Its content is the body that a send builds, with the
/// `original` it answers or forwards quoted, so the server draft is the sent MIME.
fn snapshot(
    key: String,
    revision: i32,
    mut state: Value,
    from: Address,
    original: Option<(&MessageMeta, &MessageBody)>,
) -> Result<EditorDraft> {
    if Uuid::parse_str(&key).is_err() || revision < 1 || !state.is_object() {
        return Err(Error::Invalid("Could not read the draft.".into()));
    }
    let request: Request = Request::deserialize(&state)
        .map_err(|_| Error::Invalid("Could not read the draft.".into()))?;
    let list = |field| {
        request
            .recipients
            .iter()
            .filter(|r| r.field == field && valid_address(&r.email))
            .map(Recipient::address)
            .collect()
    };
    let updated = now();
    state["draftId"] = json!(&key);
    state["revision"] = json!(revision);
    let snippet: String = request
        .text
        .chars()
        .take(160)
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect();
    let to: Vec<_> = request.recipients.iter().map(|r| &r.name).collect();
    let summary = json!({"id":key,"account":request.account,"revision":revision,"updated":updated,"subject":request.subject,"kind":request.kind,"message":request.message,"thread":state["thread"].as_i64().unwrap_or(-1),"snippet":snippet,"to":to});
    let offset = original.map_or(0, |(meta, _)| local_offset(meta.date));
    let body = request.body(original, offset);
    // The ids that `Request::draft` threads a sent reply with: a malformed one in the original
    // would make the MIME builder refuse the server copy.
    let (in_reply_to, references) = match (request.kind, original) {
        (kind, Some((meta, _))) if kind.is_reply() => (
            meta.message_id.clone().filter(|id| usable_id(id)),
            references(meta),
        ),
        _ => (None, Vec::new()),
    };
    let content = Draft {
        from: Some(from),
        to: list(Field::To),
        cc: list(Field::Cc),
        bcc: list(Field::Bcc),
        subject: request.subject.trim().to_string(),
        text: body.text,
        html: body.html,
        in_reply_to,
        references,
        ..Default::default()
    };
    Ok(EditorDraft {
        key,
        account: AccountId(request.account),
        revision: revision.into(),
        updated,
        editor: state.to_string(),
        summary: summary.to_string(),
        content,
    })
}

/// The editor state `state` (the composer's JSON) as a saved draft of its Account, with the
/// Message it answers or forwards quoted: what the composer and an agent's draft both save.
pub(crate) async fn prepare(
    s: &Service,
    key: String,
    revision: i32,
    state: Value,
) -> Result<EditorDraft> {
    let account = s
        .account(AccountId(state["account"].as_i64().unwrap_or(-1)))
        .ok_or_else(|| Error::Invalid("Choose an account for the draft.".into()))?;
    let from = sender::from(&account, state["from"].as_str());
    editor_draft(&s.engine, key, revision, state, from).await
}

/// The saved draft of `state` from `from` (`prepare`). The original is the one the send takes
/// (`original::for_send`): a reply to the person's own Message while it leaves is saved as it is
/// sent, so its server draft threads and quotes as the sent reply will.
pub async fn editor_draft(
    engine: &Engine,
    key: String,
    revision: i32,
    state: Value,
    from: Address,
) -> Result<EditorDraft> {
    let original = match Kind::parse(state["kind"].as_str().unwrap_or_default()) {
        Some(kind) if kind != Kind::New => original::for_send(
            engine,
            kind,
            Named::of(state["message"].as_f64().unwrap_or(-1.0)),
            state["fallbackMessage"]
                .as_i64()
                .filter(|&id| id >= 0)
                .map(MessageId),
        )
        .await
        .ok()
        .flatten(),
        _ => None,
    };
    snapshot(
        key,
        revision,
        state,
        from,
        original.as_ref().map(|o| (&o.meta, &o.body)),
    )
}

pub(super) fn from_mime(account: AccountId, draft: &Draft) -> Result<EditorDraft> {
    let mut state = serde_json::to_value(DraftView::new(account, draft))
        .map_err(|_| Error::Invalid("Could not read the draft.".into()))?;
    state["kind"] = json!("new");
    state["message"] = json!(-1);
    state["thread"] = json!(-1);
    state["replies"] = json!({"reply":[],"replyAll":[],"replyList":[]});
    state["attachments"] = json!(
        draft
            .attachments
            .iter()
            .enumerate()
            .map(|(pos,a)| json!({"fileId":format!("stored:{pos}"),"name":a.name,"size":a.data.len(),"mimeType":a.mime_type}))
            .collect::<Vec<_>>()
    );
    snapshot(
        Uuid::new_v4().to_string(),
        1,
        state,
        draft.from.clone().unwrap_or_else(|| Address {
            name: None,
            email: String::new(),
        }),
        None,
    )
}

pub(super) async fn refresh(s: &Service, qt: &CxxQtThread<qobject::Composer>) {
    match s.engine.editor_summaries().await {
        Ok(rows) => {
            let json = format!("[{}]", rows.join(","));
            let _ = qt.queue(move |mut c| {
                let value = QString::from(json.as_str());
                if c.drafts_json != value {
                    c.as_mut().rust_mut().drafts_json = value;
                    c.drafts_json_changed();
                }
            });
        }
        Err(e) => log::warn!("drafts list: {e}"),
    }
}

pub(super) async fn refresh_owned(s: &Service, qt: &CxxQtThread<qobject::Composer>) {
    if let Ok(locations) = s.engine.owned_draft_locations().await {
        // An imported copy (no key) has no Message-ID of a local draft.
        let owned: Vec<_> = locations
            .iter()
            .map(|l| {
                let id = (!l.key.is_empty()).then(|| DraftMirror::message_id_of(&l.key));
                serde_json::json!({"account": l.account, "messageId": id, "location": l.location})
            })
            .collect();
        let json = to_json(&owned);
        let _ = qt.queue(move |mut c| {
            let value = QString::from(json.as_str());
            if c.owned_drafts_json != value {
                c.as_mut().rust_mut().owned_drafts_json = value;
                c.owned_drafts_json_changed();
            }
        });
    }
}

impl Worker {
    pub(super) async fn run(
        &mut self,
        action: Action,
        s: &Service,
        qt: &CxxQtThread<qobject::Composer>,
    ) {
        let (key, revision, result) = match action {
            Action::Barrier(reply) => {
                let _ = reply.send(self.failures.is_empty());
                return;
            }
            Action::Open(key) => {
                let result = s.engine.editor(key.clone(), None).await.and_then(|v| {
                    v.ok_or_else(|| Error::NotFound("This draft is no longer available.".into()))
                });
                opened(qt, key, result);
                return;
            }
            Action::Imported(import) => {
                let (snapshot, original, remote, asked) = *import;
                let result = s.engine.import_editor(snapshot, original, remote).await;
                refresh(s, qt).await;
                opened(qt, asked, result);
                return;
            }
            Action::Discard(key, revision) => {
                let result = s
                    .engine
                    .discard_editor(key.clone(), revision.into())
                    .await
                    .map(|base| {
                        self.discarded = base.map(|d| (key.clone(), d));
                    });
                (key, revision, result)
            }
            Action::Save(key, json, revision) => {
                let result = async {
                    let mut state: Value = serde_json::from_str(&json)
                        .map_err(|_| Error::Invalid("Could not read the draft.".into()))?;
                    if s
                        .account(AccountId(state["account"].as_i64().unwrap_or(-1)))
                        .is_none()
                    {
                        return Err(Error::Invalid("Choose an account for the draft.".into()));
                    }
                    let original = self
                        .discarded
                        .as_ref()
                        .filter(|(id, _)| id == &key)
                        .map(|(_, d)| d.clone());
                    let files =
                        draft_files::selection(s, &key, &mut state, original.as_ref(), qt).await?;
                    let draft = prepare(s, key.clone(), revision, state).await?;
                    if let Some(files) = files {
                        s.engine
                            .save_editor_files(draft, original, files.positions, files.additions)
                            .await?;
                        let id = key.clone();
                        let _ = qt.queue(move |c| {
                            c.draft_files_saved(
                                QString::from(id),
                                revision,
                                QString::from(
                                    json!({"attachments": files.metadata, "inlineFiles": files.inline, "warning": files.warnings.join(". ")})
                                        .to_string(),
                                ),
                                QString::from(files.notices.join(". ")),
                            )
                        });
                    } else {
                        s.engine.save_editor(draft, original).await?;
                    }
                    if self.discarded.as_ref().is_some_and(|(id, _)| id == &key) {
                        self.discarded = None;
                    }
                    Ok(())
                }
                .await;
                (key, revision, result)
            }
        };
        match result {
            Ok(()) => {
                self.failures.remove(&key);
                refresh(s, qt).await;
                let _ = qt.queue(move |c| c.draft_saved(QString::from(key.as_str()), revision));
            }
            Err(e) => {
                self.failures.insert(key.clone());
                let text = if e.to_string().to_ascii_lowercase().contains("disk is full") {
                    "Draft not saved: the disk is full.".to_string()
                } else {
                    format!("Draft not saved: {e}")
                };
                let _ = qt.queue(move |c| {
                    c.draft_failed(
                        QString::from(key.as_str()),
                        revision,
                        QString::from(text.as_str()),
                    )
                });
            }
        }
    }
}

/// How long the GUI thread waits for the writes queued before a flush (quit, close).
const FLUSH_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Why a flush did not save every draft.
#[derive(Debug, PartialEq, Eq)]
enum Unsaved {
    /// A write is still running after the wait (a large file from a slow disk).
    Saving,
    /// A write failed, or the writer stopped.
    Failed,
}

/// Queues a barrier with `queue` and waits for it, at most `wait`: `Ok` when every write before
/// it is saved. A write that takes longer gives `Saving`, so the window refuses to close and
/// keeps the editor, instead of freezing; the write goes on.
fn barrier(
    queue: impl FnOnce(SyncSender<bool>),
    wait: std::time::Duration,
) -> std::result::Result<(), Unsaved> {
    use std::sync::mpsc::RecvTimeoutError;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    queue(tx);
    match rx.recv_timeout(wait) {
        Ok(true) => Ok(()),
        Ok(false) | Err(RecvTimeoutError::Disconnected) => Err(Unsaved::Failed),
        Err(RecvTimeoutError::Timeout) => Err(Unsaved::Saving),
    }
}

/// Answers `openDraft` or `openServerDraft`, which asked for `asked`.
fn opened(qt: &CxxQtThread<qobject::Composer>, asked: String, result: Result<String>) {
    let _ = qt.queue(move |c| {
        let asked = QString::from(asked.as_str());
        match result {
            Ok(json) => c.draft_opened(QString::from(json.as_str()), asked),
            Err(e) => c.draft_open_failed(
                QString::from(format!("Hyperbox could not open the draft: {e}").as_str()),
                asked,
            ),
        }
    });
}

impl qobject::Composer {
    pub(super) fn new_draft_id(&self) -> QString {
        QString::from(Uuid::new_v4().to_string().as_str())
    }
    pub(super) fn save_draft(&self, id: &QString, json: &QString, revision: i32) {
        self.queue_outbox(OutboxAction::Editor(Action::Save(
            id.to_string(),
            json.to_string(),
            revision,
        )));
    }
    pub(super) fn discard_draft(&self, id: &QString, revision: i32) {
        self.queue_outbox(OutboxAction::Editor(Action::Discard(
            id.to_string(),
            revision,
        )));
    }
    pub(super) fn open_draft(&self, id: &QString) {
        self.queue_outbox(OutboxAction::Editor(Action::Open(id.to_string())));
    }
    pub(super) fn flush_drafts(&self) -> QString {
        let problem = match barrier(
            |reply| self.queue_outbox(OutboxAction::Editor(Action::Barrier(reply))),
            FLUSH_WAIT,
        ) {
            Ok(()) => "",
            Err(Unsaved::Saving) => {
                "Hyperbox is still saving your draft. Wait a moment, then try again."
            }
            Err(Unsaved::Failed) => {
                "Hyperbox could not save a draft. Open it to see why, then try again."
            }
        };
        QString::from(problem)
    }

    pub(super) fn open_server_draft(&self, message: f64) {
        let qt = self.qt_thread();
        let actions = self.outbox_actions.clone();
        let s = service();
        let asked = (message as i64).to_string();
        s.spawn(async move {
            let result = async {
                let meta = s
                    .engine
                    .read(move |db| {
                        let (_, meta, _) = db.message(MessageId(message as i64))?;
                        let folders = db.folders(meta.account)?;
                        if !folders.iter().any(|f| {
                            f.role == Some(FolderRole::Drafts) && meta.folders.contains(&f.id)
                        }) {
                            return Err(Error::Invalid("Open a message in Drafts.".into()));
                        }
                        Ok(meta)
                    })
                    .await?;
                if let Some(key) = meta.message_id.as_deref().and_then(DraftMirror::key_in)
                    && s.engine
                        .owned_draft(meta.account, key.into(), meta.remote_id.clone())
                        .await?
                {
                    return s
                        .engine
                        .editor(key.into(), Some(meta.account))
                        .await?
                        .map(Some)
                        .ok_or_else(|| {
                            Error::NotFound(
                                "The draft is in the Outbox or has already been removed.".into(),
                            )
                        });
                }
                if let Some(editor) = s
                    .engine
                    .imported_editor(meta.account, meta.remote_id.clone())
                    .await?
                {
                    return Ok(Some(editor));
                }
                let remote = meta.remote_id;
                let mut draft = s.engine.server_draft(meta.account, remote.clone()).await?;
                let account = s
                    .account(meta.account)
                    .ok_or_else(|| Error::Invalid("Connect this account and try again.".into()))?;
                // The server copy's From when it is one of the account's addresses.
                draft.from = Some(sender::from(
                    &account,
                    draft.from.as_ref().map(|f| f.email.as_str()),
                ));
                let editor = from_mime(meta.account, &draft)?;
                actions
                    .as_ref()
                    .ok_or_else(|| Error::Invalid("The composer closed.".into()))?
                    .send(OutboxAction::Editor(Action::Imported(Box::new((
                        editor,
                        draft,
                        remote,
                        asked.clone(),
                    )))))
                    .map_err(|_| Error::Invalid("The composer closed.".into()))?;
                Ok(None)
            }
            .await;
            match result {
                Ok(None) => {}
                Ok(Some(json)) => opened(&qt, asked, Ok(json)),
                Err(e) => opened(&qt, asked, Err(e)),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyperbox_core::contract::model::Flags;

    fn answered(message_id: &str, references: &[&str]) -> MessageMeta {
        MessageMeta {
            id: MessageId(7),
            account: AccountId(1),
            remote_id: "r".into(),
            message_id: Some(message_id.into()),
            in_reply_to: None,
            references: references.iter().map(|r| r.to_string()).collect(),
            provider_thread: None,
            subject: "Plans".into(),
            from: Address {
                name: None,
                email: "lina@example.com".into(),
            },
            reply_to: vec![],
            to: vec![],
            cc: vec![],
            bcc: vec![],
            date: 1_794_303_660,
            snippet: String::new(),
            flags: Flags::default(),
            folders: vec![],
            attachments: vec![],
            automated: false,
            list_post: None,
            size: 0,
        }
    }

    fn reply_snapshot(meta: &MessageMeta) -> EditorDraft {
        let state = json!({"kind":"reply","account":1,"subject":"Re: Plans","text":"Yes.",
            "message":7,"recipients":[{"name":"Lina","email":"lina@example.com","field":"to"}]});
        snapshot(
            Uuid::new_v4().to_string(),
            1,
            state,
            Address {
                name: None,
                email: "me@example.com".into(),
            },
            Some((meta, &MessageBody::default())),
        )
        .unwrap()
    }

    #[test]
    fn a_flush_waits_for_the_writes_before_it_and_no_longer() {
        use std::time::{Duration, Instant};
        let wait = Duration::from_millis(200);
        assert_eq!(barrier(|reply| reply.send(true).unwrap(), wait), Ok(()));
        assert_eq!(
            barrier(|reply| reply.send(false).unwrap(), wait),
            Err(Unsaved::Failed)
        );
        // A writer still busy with an earlier write (a large file): the GUI thread gets free,
        // and the person reads that the draft is still saving, not that it failed.
        let (stuck, held) = std::sync::mpsc::channel();
        let start = Instant::now();
        assert_eq!(
            barrier(|reply| stuck.send(reply).unwrap(), wait),
            Err(Unsaved::Saving)
        );
        assert!(start.elapsed() < Duration::from_secs(2));
        drop(held);
        // A writer that stopped answers no.
        assert_eq!(barrier(drop, wait), Err(Unsaved::Failed));
    }

    #[test]
    fn a_saved_reply_threads_with_the_original() {
        let meta = answered("m2@example.com", &["m1@example.com"]);
        let draft = reply_snapshot(&meta).content;
        assert_eq!(draft.in_reply_to.as_deref(), Some("m2@example.com"));
        assert_eq!(draft.references, ["m1@example.com", "m2@example.com"]);
    }

    /// The server copy of a draft is built from this snapshot: a malformed id in the original
    /// must not make the build fail.
    #[test]
    fn a_saved_reply_leaves_out_malformed_ids_and_its_server_copy_builds() {
        let meta = answered("<not an id>", &["m1@example.com", "bad<id"]);
        let draft = reply_snapshot(&meta).content;
        assert_eq!(draft.in_reply_to, None);
        assert_eq!(draft.references, ["m1@example.com"]);
        hyperbox_mime::build(&draft, 0, "draft@example.com").expect("the server copy builds");
    }
}
