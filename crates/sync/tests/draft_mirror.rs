//! Hold a real account worker mid-upload while the editor changes its durable record.
use hyperbox_conformance::engine::{imap_account, setup};
use hyperbox_conformance::mail::{Fake, imap_folders};
use hyperbox_core::contract::model::{Address, Draft};
use hyperbox_sync::EditorDraft;
use std::sync::Arc;
use std::time::Duration;

async fn until(mut ready: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(6), async {
        while !ready() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the draft worker made progress");
}

#[tokio::test]
async fn a_newer_edit_and_discard_survive_a_previous_upload_in_flight() {
    const KEY: &str = "01234567-89ab-4cde-8fab-0123456789ab";
    let source = Fake::new(imap_folders());
    let app = setup(imap_account(), source.clone()).await;
    let hold = Arc::new(tokio::sync::Notify::new());
    source.script().mirror_hold = Some(hold.clone());
    let addr = |email: &str| Address {
        name: None,
        email: email.into(),
    };
    let edit = |rev| EditorDraft {
        key: KEY.into(),
        account: app.account,
        revision: rev,
        updated: 100,
        editor: format!("editor-{rev}"),
        summary: format!("summary-{rev}"),
        content: Draft {
            from: Some(addr("from@example.com")),
            bcc: vec![addr("private@example.com")],
            subject: format!("Revision {rev}"),
            text: format!("body {rev}"),
            ..Default::default()
        },
    };
    app.engine.save_editor(edit(1), None).await.unwrap();
    app.start();
    until(|| source.calls("mirror").len() == 1).await;
    app.engine.save_editor(edit(2), None).await.unwrap();
    hold.notify_one();
    until(|| source.calls("mirror").len() == 2).await;
    assert_eq!(
        app.engine
            .editor(KEY.into(), None)
            .await
            .unwrap()
            .as_deref(),
        Some("editor-2")
    );
    app.engine.discard_editor(KEY.into(), 3).await.unwrap();
    hold.notify_one();
    until(|| source.calls("mirror").len() == 3).await;
    hold.notify_one();
    until(|| source.script().mirrored.len() == 3).await;
    let sent = source.script().mirrored.clone();
    assert_eq!(sent[0].0, 1);
    assert_eq!(sent[1].0, 2);
    let bytes = String::from_utf8_lossy(sent[1].1.as_ref().unwrap());
    assert!(bytes.contains("Bcc: private@example.com") && bytes.contains("body 2"));
    assert_eq!(sent[2], (3, None));
}

#[tokio::test]
async fn an_offline_save_mirrors_the_latest_local_revision_after_the_quiet_period() {
    use std::time::{SystemTime, UNIX_EPOCH};
    let source = Fake::new(imap_folders());
    let app = setup(imap_account(), source.clone()).await;
    source.script().down = Some(hyperbox_core::contract::Error::Offline("fixture".into()));
    app.start();
    // The offline sync try has started: it begins with `connect` (contract v14b).
    until(|| !source.calls("connect").is_empty()).await;
    let edited = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let key = "11111111-1234-4123-8123-111111111111";
    for revision in 1..=10 {
        let edit = EditorDraft {
            key: key.into(),
            account: app.account,
            revision,
            updated: edited,
            editor: revision.to_string(),
            summary: String::new(),
            content: Draft {
                from: Some(Address {
                    name: None,
                    email: "author@example.com".into(),
                }),
                text: revision.to_string(),
                ..Default::default()
            },
        };
        app.engine.save_editor(edit, None).await.unwrap();
    }
    assert_eq!(
        app.engine
            .editor(key.into(), None)
            .await
            .unwrap()
            .as_deref(),
        Some("10")
    );
    assert!(source.script().mirrored.is_empty());
    source.script().down = None;
    app.engine.wake(app.account);
    until(|| !source.script().mirrored.is_empty()).await;
    assert_eq!(
        source
            .script()
            .mirrored
            .iter()
            .map(|r| r.0)
            .collect::<Vec<_>>(),
        [10]
    );
}

/// The server has the first text and refuses the next one (a file that is too large): removing
/// the account would lose that edit, so the draft counts.
#[tokio::test]
async fn an_edit_that_the_server_refused_is_only_on_this_computer() {
    let source = Fake::new(imap_folders());
    let app = setup(imap_account(), source.clone()).await;
    let edit = |revision| EditorDraft {
        key: "44444444-1234-4123-8123-444444444444".into(),
        account: app.account,
        revision,
        updated: 100,
        editor: revision.to_string(),
        summary: String::new(),
        content: Draft {
            // A draft with no sender never goes up.
            from: Some(Address {
                name: None,
                email: "author@example.com".into(),
            }),
            text: revision.to_string(),
            ..Default::default()
        },
    };
    let local_only = async |count: u32| {
        tokio::time::timeout(Duration::from_secs(6), async {
            while app.engine.local_only_drafts(app.account).await.unwrap() != count {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{count} drafts are only here"));
    };
    app.engine.save_editor(edit(1), None).await.unwrap();
    app.start();
    local_only(0).await;

    source.script().no_draft_mirror = true;
    app.engine.save_editor(edit(2), None).await.unwrap();
    until(|| source.calls("mirror").len() == 2).await;
    // The refusal is saved after the call: a new edit of another draft goes up only after it.
    source.script().no_draft_mirror = false;
    let other = EditorDraft {
        key: "55555555-1234-4123-8123-555555555555".into(),
        ..edit(1)
    };
    app.engine.save_editor(other, None).await.unwrap();
    until(|| source.script().mirrored.len() == 2).await;
    local_only(1).await;
    assert_eq!(
        source.calls("mirror").len(),
        3,
        "the refused edit is not sent again"
    );
}

#[tokio::test]
async fn sparse_draft_files_follow_the_committed_revision_and_survive_discard_undo() {
    use hyperbox_core::contract::model::DraftAttachment;
    let source = Fake::new(imap_folders());
    let app = setup(imap_account(), source.clone()).await;
    let engine = &app.engine;
    let key = "sparse-files";
    let edit = |revision| EditorDraft {
        key: key.into(),
        account: app.account,
        revision,
        updated: revision,
        editor: revision.to_string(),
        summary: String::new(),
        content: Draft::default(),
    };
    let file = |name: &str, bytes: &[u8]| DraftAttachment {
        name: name.into(),
        mime_type: "application/pdf".into(),
        content_id: None,
        data: bytes.to_vec(),
    };
    let old = file("receipt.pdf", &[10, 20]);
    let keep = file("invoice.pdf", &[3, 2, 1]);
    let last = file("ticket.pdf", &[0]);
    engine
        .save_editor_files(edit(1), None, vec![2, 7], vec![(2, old), (7, keep.clone())])
        .await
        .unwrap();
    engine
        .save_editor_files(
            edit(2),
            None,
            vec![18, 7],
            vec![(18, last.clone()), (7, file("overwrite.pdf", &[99]))],
        )
        .await
        .unwrap();
    engine
        .save_editor_files(edit(1), None, vec![], vec![])
        .await
        .unwrap();
    engine
        .save_editor_files(edit(2), None, vec![], vec![])
        .await
        .unwrap();
    assert!(engine.editor_file(key.into(), 2).await.is_err());
    assert_eq!(engine.editor_file(key.into(), 7).await.unwrap(), keep);

    assert!(
        engine
            .save_editor_files(edit(3), None, vec![9, 20], vec![(20, last.clone())])
            .await
            .is_err()
    );
    assert_eq!(
        engine.editor(key.into(), None).await.unwrap().as_deref(),
        Some("2")
    );
    let metadata = engine.editor_file_metadata(key.into()).await.unwrap();
    assert_eq!(
        metadata,
        vec![
            (7, keep.name.clone(), keep.mime_type.clone(), 3),
            (18, last.name.clone(), last.mime_type.clone(), 1)
        ]
    );
    let undo = engine.discard_editor(key.into(), 3).await.unwrap().unwrap();
    assert_eq!(undo.file_metadata(), metadata);
    assert!(
        engine
            .editor_file_metadata(key.into())
            .await
            .unwrap()
            .is_empty()
    );
    engine
        .save_editor_files(edit(2), None, vec![20], vec![(20, last.clone())])
        .await
        .unwrap();
    assert!(engine.editor(key.into(), None).await.unwrap().is_none());
    engine
        .save_editor_files(edit(4), Some(undo.clone()), vec![18, 7], vec![])
        .await
        .unwrap();
    engine
        .save_editor_files(edit(4), Some(undo), vec![], vec![])
        .await
        .unwrap();
    engine.save_editor(edit(5), None).await.unwrap();
    assert_eq!(
        engine.editor_file_metadata(key.into()).await.unwrap(),
        metadata
    );
    assert_eq!(engine.editor_file(key.into(), 18).await.unwrap(), last);
    assert_eq!(engine.editor_file(key.into(), 7).await.unwrap(), keep);

    let draft = Draft {
        to: vec![Address {
            name: None,
            email: "recipient@example.com".into(),
        }],
        text: "Here are the files.".into(),
        ..Default::default()
    };
    let id = engine
        .send_editor(
            key.into(),
            app.account,
            draft,
            None,
            None,
            Default::default(),
            None,
        )
        .await
        .unwrap();
    engine.send_now(id).await.unwrap();
    app.start();
    until(|| !source.script().sent.is_empty()).await;
    let sent = hyperbox_mime::parse_draft(&source.script().sent[0].0).unwrap();
    assert_eq!(sent.attachments, vec![keep, last]);
}

#[tokio::test]
async fn imported_file_positions_survive_edits_and_discard_undo() {
    use hyperbox_core::contract::model::DraftAttachment;
    let app = setup(imap_account(), Fake::new(imap_folders())).await;
    let key = "import-with-files";
    let edit = |revision| EditorDraft {
        key: key.into(),
        account: app.account,
        revision,
        updated: revision,
        editor: revision.to_string(),
        summary: String::new(),
        content: Draft::default(),
    };
    let part = |i: u8| DraftAttachment {
        name: format!("{i}.txt"),
        mime_type: "text/plain".into(),
        data: vec![i],
        content_id: None,
    };
    let source = "Drafts/42:7".to_string();
    app.engine
        .import_editor(
            edit(1),
            Draft {
                attachments: vec![part(0), part(1)],
                ..Default::default()
            },
            source.clone(),
        )
        .await
        .unwrap();
    assert_eq!(
        app.engine.editor_file(key.into(), 0).await.unwrap(),
        part(0)
    );
    let undo = app
        .engine
        .discard_editor(key.into(), 2)
        .await
        .unwrap()
        .unwrap();
    app.engine.save_editor(edit(1), None).await.unwrap();
    assert!(app.engine.editor(key.into(), None).await.unwrap().is_none());
    app.engine.save_editor(edit(3), Some(undo)).await.unwrap();
    assert_eq!(
        app.engine
            .imported_editor(app.account, source.clone())
            .await
            .unwrap()
            .as_deref(),
        Some("3")
    );
    app.engine
        .save_editor_files(edit(4), None, vec![1, 22], vec![(22, part(22))])
        .await
        .unwrap();
    let undo = app
        .engine
        .discard_editor(key.into(), 5)
        .await
        .unwrap()
        .unwrap();
    app.engine
        .save_editor_files(edit(6), Some(undo), vec![1, 22], vec![])
        .await
        .unwrap();
    assert!(app.engine.editor_file(key.into(), 0).await.is_err());
    assert_eq!(
        app.engine.editor_file(key.into(), 1).await.unwrap(),
        part(1)
    );
    assert_eq!(
        app.engine.editor_file(key.into(), 22).await.unwrap(),
        part(22)
    );
    assert_eq!(
        app.engine
            .imported_editor(app.account, source)
            .await
            .unwrap()
            .as_deref(),
        Some("6")
    );
}

/// JMAP keeps no server copies of drafts (`draft_mirror: false`): a save never tries
/// one, so no error reaches the person, and no copy stays due.
#[tokio::test]
async fn a_source_without_draft_copies_is_never_asked_for_one() {
    let source = Fake::new(imap_folders());
    source.script().no_draft_mirror = true;
    let mut app = setup(imap_account(), source.clone()).await;
    let edit = |revision| EditorDraft {
        key: "22222222-1234-4123-8123-222222222222".into(),
        account: app.account,
        revision,
        updated: 100,
        editor: revision.to_string(),
        summary: String::new(),
        content: Draft {
            from: Some(Address {
                name: None,
                email: "author@example.com".into(),
            }),
            text: revision.to_string(),
            ..Default::default()
        },
    };
    app.engine.save_editor(edit(1), None).await.unwrap();
    app.start();
    until(|| !source.calls("sync").is_empty()).await;
    app.engine.save_editor(edit(2), None).await.unwrap();
    let queue = rusqlite::Connection::open(app.dir.path().join("queue.sqlite3")).unwrap();
    let pending = || -> i64 {
        queue
            .query_row(
                "SELECT count(*) FROM draft_mirrors WHERE pending",
                [],
                |r| r.get(0),
            )
            .unwrap()
    };
    until(|| pending() == 0).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(source.calls("mirror").is_empty());
    let failed = app
        .events()
        .into_iter()
        .any(|e| matches!(e, hyperbox_sync::Event::ActionFailed { .. }));
    assert!(!failed, "a draft save showed an error");
    assert_eq!(pending(), 0);
}

/// A large draft is not sent again in full a few seconds after its last server copy.
#[tokio::test]
async fn a_large_draft_waits_before_its_next_server_copy() {
    use hyperbox_core::contract::model::DraftAttachment;
    let source = Fake::new(imap_folders());
    let app = setup(imap_account(), source.clone()).await;
    let edit = |revision| EditorDraft {
        key: "33333333-1234-4123-8123-333333333333".into(),
        account: app.account,
        revision,
        // Long ago: a small draft would be due at once.
        updated: 100,
        editor: revision.to_string(),
        summary: String::new(),
        content: Draft {
            from: Some(Address {
                name: None,
                email: "author@example.com".into(),
            }),
            text: revision.to_string(),
            ..Default::default()
        },
    };
    let video = DraftAttachment {
        name: "video.mp4".into(),
        mime_type: "video/mp4".into(),
        content_id: None,
        data: vec![7; 1_500_000],
    };
    app.engine
        .save_editor_files(edit(1), None, vec![0], vec![(0, video)])
        .await
        .unwrap();
    app.start();
    until(|| source.script().mirrored.len() == 1).await;
    app.engine
        .save_editor_files(edit(2), None, vec![0], vec![])
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(source.script().mirrored.len(), 1);
    let queue = rusqlite::Connection::open(app.dir.path().join("queue.sqlite3")).unwrap();
    let (pending, wait): (bool, i64) = queue
        .query_row(
            "SELECT pending, due - uploaded_at FROM draft_mirrors",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert!(pending);
    assert_eq!(wait, 60);
}
