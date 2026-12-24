//! The files a reply or forward carries from its original: the attachments, which a
//! forward offers as file chips, and the images its HTML shows by `cid:`, which go with the
//! quoted HTML. The bytes come from the server once (from the Outbox while a pending original is
//! still there) and wait in private files until the draft writer imports them like any added
//! file.
use super::original::{self, Named, Original};
use super::*;
use hyperbox_core::contract::model::{DraftAttachment, MessageMeta};
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Why the original or its files are not there.
#[derive(Debug)]
pub(super) enum Missing {
    /// The body did not come.
    Body(Error),
    /// A pending original left the Outbox before the sync named its copy: its files are only on
    /// the server now. `shown`: its HTML shows some of them.
    NotInSent { shown: bool },
    /// The files did not come. `shown`: as above.
    Files { error: Error, shown: bool },
}

impl Missing {
    /// Whether a later try can bring it: the network or the server comes back, or the sync names
    /// the copy.
    pub(super) fn passes(&self) -> bool {
        matches!(
            self,
            Self::NotInSent { .. }
                | Self::Body(Error::Offline(_) | Error::Server { .. })
                | Self::Files {
                    error: Error::Offline(_) | Error::Server { .. },
                    ..
                }
        )
    }

    /// The words for the person. A reply carries no files and can leave without its quote, or
    /// without the images that its quote shows.
    pub(super) fn text(&self, kind: Kind) -> &'static str {
        let error = match self {
            Self::NotInSent { shown: false } | Self::Files { shown: false, .. }
                if kind.is_reply() =>
            {
                return "";
            }
            Self::NotInSent { .. } => {
                return "Hyperbox can add its files once the message is in Sent.";
            }
            Self::Files { .. } if kind.is_reply() => {
                return "Hyperbox could not download the images of the original message. The reply is sent without them.";
            }
            Self::Body(error) | Self::Files { error, .. } => error,
        };
        match (error, kind.is_reply()) {
            (_, true) => {
                "Hyperbox could not download the original message. The reply is sent without it."
            }
            (Error::Offline(_), false) => {
                "Hyperbox could not download the original message. Connect to the internet to forward it."
            }
            (Error::Auth(_), false) => {
                "Hyperbox could not download the original message. Sign in to its account to forward it."
            }
            (Error::Server { .. }, false) => {
                "Hyperbox could not download the original message. It tries again."
            }
            (_, false) => "Hyperbox could not find the original message.",
        }
    }
}

/// The files of the original that `named` names, once its body is on this computer. `text_here`
/// runs when the body is and the files, which take as long as the whole mail, are not.
pub(super) async fn load(
    s: &Service,
    named: Option<Named>,
    text_here: impl FnOnce(),
) -> std::result::Result<Vec<Value>, Missing> {
    let missing = |missing: Missing| {
        log::warn!("the original did not load: {missing:?}");
        missing
    };
    let named = named.ok_or_else(|| Missing::Body(Error::NotFound("no original".into())))?;
    let original = original::downloaded(&s.engine, named)
        .await
        .map_err(|e| missing(Missing::Body(e)))?;
    if original.meta.attachments.is_empty() {
        return Ok(Vec::new());
    }
    text_here();
    let shown = original.meta.attachments.iter().any(|a| a.inline);
    read(s, &original).await.map_err(|e| {
        missing(match e {
            Error::NotFound(_) if original.preview.is_some() => Missing::NotInSent { shown },
            error => Missing::Files { error, shown },
        })
    })
}

/// `Error::NotFound` for a pending original that left the Outbox before its copy is known.
async fn read(s: &Service, original: &Original) -> Result<Vec<Value>> {
    let draft = match original.preview {
        Some(outbox) => s.engine.outbox_draft(outbox).await?,
        None => {
            let meta = &original.meta;
            s.engine
                .server_draft(meta.account, meta.remote_id.clone())
                .await?
        }
    };
    let html = original.body.html.clone().unwrap_or_default();
    tokio::task::spawn_blocking(move || {
        draft
            .attachments
            .into_iter()
            .map(|file| entry(file, &html))
            .collect::<std::io::Result<Vec<_>>>()
    })
    .await
    .map_err(|_| Error::Storage("Could not read the files.".into()))?
    .map_err(|e| Error::Storage(e.to_string()))
}

/// `meta` as a file to attach (Forward as attachment): its bytes from the server, in a private
/// `.eml` file named after its subject. The file entry is as `read` gives them.
pub(super) async fn message_file(s: &Service, meta: &MessageMeta) -> Result<Value> {
    let raw = s.engine.raw_message(meta.account, &meta.remote_id).await?;
    let name = eml_name(&meta.subject);
    tokio::task::spawn_blocking(move || {
        let path = private_file(&name, &raw)?;
        Ok::<_, std::io::Error>(json!({
            "name": name,
            "mimeType": "message/rfc822",
            "size": raw.len(),
            "sourceUrl": file_url(&path),
        }))
    })
    .await
    .map_err(|_| Error::Storage("Could not read the message.".into()))?
    .map_err(|e| Error::Storage(e.to_string()))
}

/// The file name of a message: its subject, else "message", with `.eml`.
pub(crate) fn eml_name(subject: &str) -> String {
    let subject = subject.replace(['/', '\\'], "-");
    let name = match subject.trim() {
        "" => "message".to_string(),
        text => hyperbox_sync::safe_name(text),
    };
    format!("{name}.eml")
}

/// Writes `data` to a new file only this user can read, in a new private folder.
pub(crate) fn private_file(name: &str, data: &[u8]) -> std::io::Result<PathBuf> {
    let dir = crate::attachment_files::open_dir(&Uuid::new_v4().to_string())?;
    let path = dir.join(hyperbox_sync::safe_name(name));
    hyperbox_core::private_fs::file_options()
        .write(true)
        .create_new(true)
        .open(&path)?
        .write_all(data)?;
    Ok(path)
}

fn entry(file: DraftAttachment, html: &str) -> std::io::Result<Value> {
    let path = private_file(&file.name, &file.data)?;
    let mut entry = json!({
        "name": file.name,
        "mimeType": file.mime_type,
        "size": file.data.len(),
        "sourceUrl": file_url(&path),
    });
    if let Some(id) = file.content_id.filter(|id| shown_inline(id, html)) {
        entry["contentId"] = json!(id);
    }
    Ok(entry)
}

/// Whether the HTML shows the part as `cid:<id>`, and the id can go in a Content-ID header.
fn shown_inline(id: &str, html: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_graphic() && c != '<' && c != '>')
        && html.contains(&format!("cid:{id}"))
}

/// A `file:` URL of a local path, as QML's file dialogs give (`file:///C:/…` on Windows).
fn file_url(path: &Path) -> String {
    url::Url::from_file_path(path)
        .map(String::from)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_means_shown_by_the_html_with_a_header_safe_id() {
        let html = "<img src=\"cid:logo@example.com\">";
        assert!(shown_inline("logo@example.com", html));
        assert!(!shown_inline("other@example.com", html));
        assert!(!shown_inline("bad id", "cid:bad id"));
        assert_eq!(
            file_url(Path::new("/run/a b/é.png")),
            "file:///run/a%20b/%C3%A9.png"
        );
    }

    /// A forward always says why it waits. A reply says it only when it loses something.
    #[test]
    fn a_missing_original_says_what_it_means_for_the_composition() {
        let body = Missing::Body;
        let files = |error, shown| Missing::Files { error, shown };
        let offline = || Error::Offline("secret".into());
        let busy = || Error::Server {
            message: "secret".into(),
            retry_after: None,
        };
        let gone = || Error::NotFound("secret".into());
        let cases = [
            (body(offline()), true),
            (body(busy()), true),
            (body(gone()), false),
            (body(Error::Auth("secret".into())), false),
            (files(busy(), false), true),
            (files(gone(), false), false),
            (Missing::NotInSent { shown: false }, true),
        ];
        for (missing, passes) in cases {
            let text = missing.text(Kind::Forward);
            assert!(text.starts_with("Hyperbox "), "{missing:?}: {text}");
            assert!(!text.contains("secret") && text.ends_with('.'), "{text}");
            assert_eq!(missing.passes(), passes, "{missing:?}");
        }
        assert_eq!(Missing::NotInSent { shown: false }.text(Kind::Reply), "");
        assert_eq!(files(busy(), false).text(Kind::Reply), "");
        for lost in [body(offline()), body(busy()), body(gone())] {
            assert!(lost.text(Kind::ReplyAll).ends_with("sent without it."));
        }
        // The quote is there: only its images are not.
        for lost in [files(offline(), true), files(busy(), true)] {
            assert!(lost.text(Kind::Reply).ends_with("sent without them."));
        }
    }

    #[test]
    fn an_attached_message_is_named_after_its_subject() {
        assert_eq!(eml_name("Flight change"), "Flight change.eml");
        assert_eq!(eml_name("Q3/Q4 plan"), "Q3-Q4 plan.eml");
        assert_eq!(eml_name("  "), "message.eml");
        assert_eq!(eml_name("..\\x\u{0}"), "-x.eml");
        assert!(eml_name(&"a".repeat(500)).len() <= 204);
    }
}
