//! Import desktop files on the ordered draft writer. The editor holds metadata only;
//! the same SQLite transaction saves the selected bytes for autosave, mirror and send.
use super::*;
use base64::Engine;
use cxx_qt::{CxxQtThread, Threading};
use cxx_qt_lib::QUrl;
use hyperbox_core::contract::{Result, model::DraftAttachment};
use serde_json::Value;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub(super) fn position(id: &str) -> Result<i64> {
    id.strip_prefix("stored:")
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|p| *p >= 0)
        .ok_or_else(|| Error::Invalid("Unknown draft attachment.".into()))
}

pub(super) struct Selection {
    pub positions: Vec<i64>,
    pub additions: Vec<(i64, DraftAttachment)>,
    pub metadata: Vec<Value>,
    /// The images the HTML shows, with their stored size.
    pub inline: Vec<Value>,
    pub notices: Vec<String>,
    /// Files that could not go in, for an error toast.
    pub warnings: Vec<String>,
}

enum Import {
    File(DraftAttachment, Option<String>),
    /// A folder, as one .zip of its files.
    Folder(DraftAttachment),
    /// A folder over the zip limits: nothing is attached.
    FolderTooLarge,
}

/// What a folder may hold to go as a zip. Every provider's send limit (70 MB at most) is far
/// below it; it only stops a dropped home folder from filling the memory.
const ZIP_MAX_BYTES: u64 = 256 * 1024 * 1024;
/// Files and folders: each is an entry in the zip's directory.
const ZIP_MAX_ENTRIES: usize = 10_000;

/// The folder's files and subfolders, under the folder's own name, as a deflated zip, with no
/// links and no special files. `None` when the folder holds more than the limits, even when a
/// file grows while it is read. `progress` gets the share written, 0 to 100, as it grows.
fn zip_folder(dir: &Path, name: &str, progress: &dyn Fn(i32)) -> std::io::Result<Option<Vec<u8>>> {
    use crate::platform::folder::{Part, walk};
    use zip::write::SimpleFileOptions;
    let (mut entries, mut total) = (0usize, 0u64);
    let fits = walk(dir, name, &mut |part| {
        entries += 1;
        if let Part::File(file, _) = part {
            total += file.metadata()?.len();
        }
        Ok(entries <= ZIP_MAX_ENTRIES && total <= ZIP_MAX_BYTES)
    })?;
    if !fits {
        return Ok(None);
    }
    progress(0);
    let options = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .large_file(true);
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    // Both limits hold again here: the folder may have grown since it was counted.
    let (mut done, mut shown, mut entries) = (0u64, 0, 0usize);
    let fits = walk(dir, name, &mut |part| {
        entries += 1;
        if entries > ZIP_MAX_ENTRIES {
            return Ok(false);
        }
        match part {
            Part::Folder(path) => writer
                .add_directory(path, options)
                .map_err(std::io::Error::other)?,
            Part::File(file, path) => {
                writer
                    .start_file(path, options)
                    .map_err(std::io::Error::other)?;
                // One byte over the limit is enough to know the folder grew past it.
                let room = ZIP_MAX_BYTES - done;
                done += std::io::copy(&mut file.take(room + 1), &mut writer)?;
                if done > ZIP_MAX_BYTES {
                    return Ok(false);
                }
                let share = (done * 100 / total.max(1)).min(100) as i32;
                if share != shown {
                    shown = share;
                    progress(share);
                }
            }
        }
        Ok(true)
    })?;
    if !fits {
        return Ok(None);
    }
    Ok(Some(
        writer.finish().map_err(std::io::Error::other)?.into_inner(),
    ))
}

fn import(url: &str, progress: &dyn Fn(&str, i32)) -> std::io::Result<Import> {
    let path = QUrl::from(url)
        .to_local_file()
        .ok_or_else(|| std::io::Error::other("Choose a local file."))?;
    let local = PathBuf::from(path.to_string());
    let metadata = std::fs::metadata(&local)?;
    if metadata.is_dir() {
        let folder = local
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Folder".into());
        let zip_name = format!("{folder}.zip");
        return Ok(
            match zip_folder(&local, &folder, &|share| progress(&zip_name, share))? {
                Some(data) => Import::Folder(DraftAttachment {
                    name: zip_name.clone(),
                    mime_type: "application/zip".into(),
                    content_id: None,
                    data,
                }),
                None => Import::FolderTooLarge,
            },
        );
    }
    if !metadata.is_file() {
        return Err(std::io::Error::other("Choose a regular file."));
    }
    let mut input = File::open(&local)?;
    let mut data = Vec::new();
    input.read_to_end(&mut data)?;
    let mime_type = qobject::hyperbox_app_file_mime(&path).to_string();
    let name = local
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let thumb = match crate::attachment_kind::declared(&name, &mime_type) {
        kind @ (crate::attachment_kind::Kind::Image | crate::attachment_kind::Kind::Pdf) => {
            let bytes = crate::attachment_files::qobject::hyperbox_app_thumbnail(
                &path,
                kind == crate::attachment_kind::Kind::Pdf,
            );
            (!bytes.is_empty()).then(|| {
                format!(
                    "data:image/png;base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(bytes)
                )
            })
        }
        _ => None,
    };
    Ok(Import::File(
        DraftAttachment {
            name,
            mime_type,
            content_id: None,
            data,
        },
        thumb,
    ))
}

pub(super) async fn selection(
    s: &Service,
    key: &str,
    state: &mut Value,
    discarded: Option<&hyperbox_sync::DiscardedEditor>,
    qt: &CxxQtThread<qobject::Composer>,
) -> Result<Option<Selection>> {
    // The chips, then the inline images of a quoted HTML original: those keep their
    // Content-ID and have no chip.
    let chips = state["attachments"].as_array().cloned();
    let inline = state["inlineFiles"].as_array().cloned();
    if chips.is_none() && inline.is_none() {
        return Ok(None);
    }
    let entries = chips.into_iter().flatten().map(|e| (e, false));
    let entries: Vec<_> = entries
        .chain(inline.into_iter().flatten().map(|e| (e, true)))
        .collect();
    let mut stored = s.engine.editor_file_metadata(key.to_owned()).await?;
    if let Some(undo) = discarded {
        stored.extend(undo.file_metadata());
    }
    let mut selection = Selection {
        positions: Vec::new(),
        additions: Vec::new(),
        metadata: Vec::new(),
        inline: Vec::new(),
        notices: Vec::new(),
        warnings: Vec::new(),
    };
    for (index, (mut entry, inline)) in entries.into_iter().enumerate() {
        let added = entry["state"] == "adding";
        let pos = match entry["fileId"].as_str() {
            Some(id) => position(id)?,
            None => index as i64, // Draft imported before file chips had stable IDs.
        };
        entry["fileId"] = json!(format!("stored:{pos}"));
        entry["state"] = json!("ready");
        // The zip's progress and a folder's last refusal belong to the chip of one save only.
        if let Some(fields) = entry.as_object_mut() {
            for field in ["progress", "zipping", "reason"] {
                fields.remove(field);
            }
        }
        let (name, mime, size) =
            if let Some((_, name, mime, size)) = stored.iter().find(|f| f.0 == pos) {
                (name.clone(), mime.clone(), *size)
            } else if let Some(url) = entry["sourceUrl"].as_str() {
                let url = url.to_owned();
                let (qt, draft, id) = (qt.clone(), key.to_owned(), format!("stored:{pos}"));
                // A folder tells its chip its zip's name at once, then how far the zip is.
                let progress = move |name: &str, share: i32| {
                    let (draft, id, name) = (draft.clone(), id.clone(), name.to_owned());
                    let _ = qt.queue(move |c| {
                        c.draft_file_progress(
                            QString::from(&draft),
                            QString::from(&id),
                            QString::from(&name),
                            share,
                        )
                    });
                };
                let result = tokio::task::spawn_blocking(move || import(&url, &progress))
                    .await
                    .map_err(|_| Error::Storage("Could not read the attachment.".into()))?;
                match result {
                    // The chip stays, marked, so the draft cannot go without the person's choice.
                    Ok(Import::FolderTooLarge) => {
                        if added {
                            selection.warnings.push(format!(
                                "{} is too large to zip. Zip it yourself or share a link to it",
                                entry["name"].as_str().unwrap_or_default()
                            ));
                        }
                        entry["state"] = json!("unreadable");
                        entry["reason"] = json!("Too large to zip");
                        selection.metadata.push(entry);
                        continue;
                    }
                    Ok(Import::Folder(file)) => {
                        selection.notices.push(format!(
                            "Hyperbox attached {} as {}",
                            entry["name"].as_str().unwrap_or_default(),
                            file.name
                        ));
                        let meta = (
                            file.name.clone(),
                            file.mime_type.clone(),
                            file.data.len() as u64,
                        );
                        selection.additions.push((pos, file));
                        meta
                    }
                    Ok(Import::File(mut file, thumb)) => {
                        if let Some(url) = thumb {
                            entry["thumbnailUrl"] = json!(url);
                        }
                        if inline {
                            file.content_id = entry["contentId"].as_str().map(str::to_owned);
                        }
                        let meta = (
                            file.name.clone(),
                            file.mime_type.clone(),
                            file.data.len() as u64,
                        );
                        selection.additions.push((pos, file));
                        meta
                    }
                    // A missing inline image leaves a broken image, not a draft that cannot send.
                    Err(_) if inline => continue,
                    Err(_) => {
                        entry["state"] = json!("unreadable");
                        selection.metadata.push(entry);
                        continue;
                    }
                }
            } else {
                return Err(Error::Storage(
                    "The saved attachment could not be found.".into(),
                ));
            };
        entry["name"] = json!(name);
        entry["mimeType"] = json!(mime);
        entry["size"] = json!(size);
        selection.positions.push(pos);
        if inline {
            selection.inline.push(entry);
        } else {
            selection.metadata.push(entry);
        }
    }
    state["attachments"] = json!(&selection.metadata);
    state["inlineFiles"] = json!(&selection.inline);
    Ok(Some(selection))
}

impl qobject::Composer {
    pub(super) fn clipboard_attachments(&self) -> QString {
        qobject::hyperbox_app_clipboard_attachments()
    }

    pub(super) fn prepare_draft_file(&self, draft: &QString, file: &QString, _name: &QString) {
        let key = draft.to_string();
        let id = file.to_string();
        let qt = self.qt_thread();
        let s = service();
        s.spawn(async move {
            let result = async {
                let attachment = s.engine.editor_file(key.clone(), position(&id)?).await?;
                tokio::task::spawn_blocking(move || {
                    let dir = crate::attachment_files::open_dir(&Uuid::new_v4().to_string())?;
                    let path = dir.join(hyperbox_sync::safe_name(&attachment.name));
                    let mut output = hyperbox_core::private_fs::file_options()
                        .write(true)
                        .create_new(true)
                        .open(&path)?;
                    output.write_all(&attachment.data)?;
                    Ok::<_, std::io::Error>(path)
                })
                .await
                .map_err(|_| Error::Storage("Could not open the attachment.".into()))?
                .map_err(|e| Error::Storage(e.to_string()))
            }
            .await;
            let (path, error) = match result {
                Ok(path) => (path.to_string_lossy().into_owned(), String::new()),
                Err(e) => (String::new(), e.to_string()),
            };
            let _ = qt.queue(move |c| {
                c.draft_file_prepared(
                    QString::from(&key),
                    QString::from(&id),
                    QString::from(&path),
                    QString::from(&error),
                )
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_folder_zips_its_files_and_subfolders_but_no_links() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("Trip photos");
        std::fs::create_dir_all(dir.join("day 2")).unwrap();
        std::fs::create_dir(dir.join("empty")).unwrap();
        std::fs::write(dir.join("notes.txt"), "one").unwrap();
        std::fs::write(dir.join("day 2/plan.txt"), "two").unwrap();
        std::fs::write(home.path().join("secret.txt"), "no").unwrap();
        std::os::unix::fs::symlink(home.path().join("secret.txt"), dir.join("link.txt")).unwrap();
        std::os::unix::fs::symlink(home.path(), dir.join("home")).unwrap();
        // A pipe opens without waiting for a writer, and is left out.
        let pipe = std::ffi::CString::new(dir.join("pipe").as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);

        // The folder the person chose may be a link to it.
        std::os::unix::fs::symlink(&dir, home.path().join("Trip link")).unwrap();
        let data = zip_folder(&home.path().join("Trip link"), "Trip photos", &|_| {})
            .unwrap()
            .unwrap();
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(data)).unwrap();
        let mut names: Vec<String> = (0..zip.len())
            .map(|i| zip.by_index(i).unwrap().name().unwrap().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "Trip photos/",
                "Trip photos/day 2/",
                "Trip photos/day 2/plan.txt",
                "Trip photos/empty/",
                "Trip photos/notes.txt",
            ]
        );
        let mut plan = String::new();
        zip.by_name("Trip photos/day 2/plan.txt")
            .unwrap()
            .read_to_string(&mut plan)
            .unwrap();
        assert_eq!(plan, "two");
    }

    #[test]
    fn a_wide_folder_is_walked_with_few_open_files() {
        // More subfolders than the usual limit of 1024 open files; the walk keeps only the
        // folders on its path open. Other tests open files at the same time: the margin is wide.
        let home = tempfile::tempdir().unwrap();
        for i in 0..2000 {
            std::fs::create_dir(home.path().join(format!("{i:04}"))).unwrap();
        }
        let open = || std::fs::read_dir("/dev/fd").unwrap().count();
        let (before, mut most, mut parts) = (open(), 0, 0);
        crate::platform::folder::walk(home.path(), "Wide", &mut |_| {
            most = most.max(open());
            parts += 1;
            Ok(true)
        })
        .unwrap();
        assert_eq!(parts, 2001);
        assert!(
            most < before + 200,
            "{most} files open during the walk, {before} before"
        );
    }

    #[test]
    fn a_folder_nested_too_deep_is_not_zipped() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all((0..70).fold(home.path().to_path_buf(), |p, _| p.join("d")))
            .unwrap();
        assert!(zip_folder(home.path(), "Deep", &|_| {}).unwrap().is_none());
    }

    #[test]
    fn a_folder_over_the_file_limit_is_not_zipped() {
        let home = tempfile::tempdir().unwrap();
        for i in 0..=ZIP_MAX_ENTRIES {
            File::create(home.path().join(i.to_string())).unwrap();
        }
        assert!(zip_folder(home.path(), "Many", &|_| {}).unwrap().is_none());
    }
}
