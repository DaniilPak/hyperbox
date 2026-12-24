//! Makes a Hyperbox file. The mail comes from the servers, because the store here holds a part
//! of it only: first the list of every account (it gives the exact size), then the messages.
//! What did not download is told, and a second [`Export::run`] tries only that again.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use hyperbox_core::contract::Error;
use hyperbox_core::contract::model::{AccountId, Flags, Timestamp};
use hyperbox_core::contract::source::MailSource;
use hyperbox_core::contract::store::ObjectCopy;
use hyperbox_migrate::file::{
    self, About, EventRow, FolderRow, MAX_MESSAGE, MessageRow, Part, Writer, message_key,
};
use serde_json::{Value, json};
use tokio::task::JoinSet;

use super::listing::{Listed, folders_to_read, has_labels, patient, read_folder};
use super::{Failed, Progress, Stop, Tell, accounts, blocking, settings};
use crate::platform::disk;
use crate::service::Service;
use crate::themes;

/// What the person chose.
#[derive(Debug, Clone)]
pub struct Wanted {
    pub parts: Vec<Part>,
    /// The accounts whose mail goes in.
    pub mail: Vec<AccountId>,
    /// Locks the file.
    pub password: Option<String>,
    pub target: PathBuf,
}

/// Mail of one account that is not in the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Missing {
    pub name: String,
    /// `None`: the account did not give its list, so the number is not known.
    pub count: Option<usize>,
    /// `offline`, `auth` or `server`.
    pub reason: &'static str,
}

/// A file that is ready.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    pub size: u64,
    pub missing: Vec<Missing>,
    /// Events that no file can hold (only their server knows the rule of the series).
    pub events_left_out: usize,
}

/// Requests at once for one account.
const AT_ONCE: usize = 4;
/// So many messages in a row that do not come mean that the account is in trouble.
const TROUBLE: usize = 10;
/// Events read from the store in one go.
const EVENTS: usize = 200;

struct Item {
    remote: String,
    folders: Vec<i64>,
    flags: Flags,
    date: Timestamp,
    size: u64,
}

/// The mail of one account on its way into the file.
struct Mailbox {
    account: AccountId,
    name: String,
    labels: bool,
    /// The list of the account is whole.
    listed: bool,
    waiting: VecDeque<Item>,
    /// Why messages wait still, after a run.
    trouble: Option<&'static str>,
}

pub struct Export {
    writer: Arc<Mutex<Writer>>,
    target: PathBuf,
    working: PathBuf,
    mail: Vec<Mailbox>,
    /// The accounts whose events are not in the file yet.
    events: Vec<AccountId>,
    events_left_out: usize,
    next_folder: i64,
    /// Message bytes in the file.
    written: u64,
}

impl Export {
    /// Starts the file with everything that is on this computer: the settings (`values` by
    /// "category/key", from QML), themes, accounts and sign-ins.
    pub async fn start(
        service: &Service,
        wanted: Wanted,
        values: Vec<(String, Value)>,
        working: PathBuf,
        now: Timestamp,
    ) -> Result<Self, Failed> {
        let has = |part| wanted.parts.contains(&part);
        let all = service.accounts();
        let ids: Vec<AccountId> = all.iter().map(|a| a.id).collect();
        let with_sign_ins = has(Part::SignIns);
        let sign_ins = if with_sign_ins {
            service.sign_ins(&ids).await?
        } else {
            Vec::new()
        };
        // Mail and events name their account, so its row goes in with them too.
        let named =
            |id: AccountId| has(Part::Accounts) || has(Part::Events) || wanted.mail.contains(&id);
        let rows: Vec<_> = (all.iter().filter(|a| named(a.id)))
            .map(|a| accounts::row(a, with_sign_ins))
            .collect();
        let about = About {
            exported_at: now,
            app_version: hyperbox_core::version().to_owned(),
            parts: wanted.parts.clone(),
        };
        let with_settings = has(Part::Settings);
        let (path, password) = (working.clone(), wanted.password.clone());
        let writer = blocking(move || {
            let writer = Writer::create(&path, &about, password.as_deref())?;
            if with_settings {
                write_settings(&writer, &values)?;
            }
            for row in &rows {
                writer.account(row)?;
            }
            if with_sign_ins {
                writer.sign_ins(&sign_ins)?;
            }
            Ok::<_, file::Error>(writer)
        })
        .await?;
        let mail = (all.iter())
            .filter(|a| has(Part::Mail) && wanted.mail.contains(&a.id))
            .map(|a| Mailbox {
                account: a.id,
                name: a.name.clone(),
                labels: has_labels(a),
                listed: false,
                waiting: VecDeque::new(),
                trouble: None,
            })
            .collect();
        Ok(Self {
            writer: Arc::new(Mutex::new(writer)),
            target: wanted.target,
            working,
            mail,
            events: if has(Part::Events) { ids } else { Vec::new() },
            events_left_out: 0,
            next_folder: 1,
            written: 0,
        })
    }

    /// Fills the file with what it does not have yet, and makes the person's file from it.
    /// `source` gives the running mail source of an account.
    pub async fn run(
        &mut self,
        service: &Service,
        source: &(dyn Fn(AccountId) -> hyperbox_core::contract::Result<Arc<dyn MailSource>> + Sync),
        tell: &Tell,
        stop: &Stop,
    ) -> Result<Made, Failed> {
        self.list(source, tell).await?;
        self.check_room()?;
        self.download(source, tell).await?;
        self.write_events(service, tell).await?;
        tell(Progress::new("write", "", 0, 0));
        let (writer, target, stop) = (self.writer.clone(), self.target.clone(), stop.clone());
        let size = blocking(move || {
            let writer = writer.lock().unwrap();
            writer.finish(&target, &|| !stop.is_stopped())
        })
        .await?;
        let missing = (self.mail.iter())
            .filter_map(|m| {
                Some(Missing {
                    name: m.name.clone(),
                    count: m.listed.then_some(m.waiting.len()),
                    reason: m.trouble?,
                })
            })
            .collect();
        Ok(Made {
            size,
            missing,
            events_left_out: self.events_left_out,
        })
    }

    async fn list(
        &mut self,
        source: &(dyn Fn(AccountId) -> hyperbox_core::contract::Result<Arc<dyn MailSource>> + Sync),
        tell: &Tell,
    ) -> Result<(), Failed> {
        for at in 0..self.mail.len() {
            let mailbox = &self.mail[at];
            if mailbox.listed {
                continue;
            }
            let (name, labels) = (mailbox.name.clone(), mailbox.labels);
            let account = mailbox.account;
            let read = async {
                let source = source(account)?;
                let folders = patient(|| source.folders()).await?;
                let mut seen: HashMap<String, Listed> = HashMap::new();
                for folder in folders_to_read(&folders, labels) {
                    read_folder(&*source, &folder, &mut |page| {
                        page.into_iter().for_each(|m| add(&mut seen, m));
                        tell(Progress::new("list", &name, seen.len() as u64, 0));
                        true
                    })
                    .await?;
                }
                Ok::<_, Error>((folders, seen))
            };
            let (folders, seen) = match read.await {
                Ok(read) => read,
                Err(e) => {
                    log::warn!("export: the mail list of an account did not come: {e}");
                    self.mail[at].trouble = Some(reason(&e));
                    continue;
                }
            };
            let mut keys = HashMap::new();
            let mut rows = Vec::new();
            for folder in &folders {
                // A star and "important" are marks of a message, not places.
                use hyperbox_core::contract::model::FolderRole::{Important, Starred};
                if matches!(folder.role, Some(Starred | Important)) {
                    continue;
                }
                keys.insert(folder.remote_id.clone(), self.next_folder);
                rows.push(FolderRow {
                    key: self.next_folder,
                    account: account.0,
                    name: folder.name.clone(),
                    role: folder.role,
                });
                self.next_folder += 1;
            }
            self.write(move |w| rows.iter().try_for_each(|f| w.folder(f)))
                .await?;
            let mut items: Vec<Item> = (seen.into_values())
                .map(|m| Item {
                    folders: m
                        .folders
                        .iter()
                        .filter_map(|f| keys.get(f).copied())
                        .collect(),
                    remote: m.remote,
                    flags: m.flags,
                    date: m.date,
                    size: m.size,
                })
                .collect();
            // The newest mail first: a file that stays partial has what matters most.
            items.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| a.remote.cmp(&b.remote)));
            let mailbox = &mut self.mail[at];
            mailbox.waiting = items.into();
            mailbox.listed = true;
        }
        Ok(())
    }

    /// Refuses before the download when a disk has no room: mail takes about three quarters of
    /// its size in the file.
    fn check_room(&self) -> Result<(), Failed> {
        let waiting = |m: &Mailbox| m.waiting.iter().map(|i| i.size).sum::<u64>();
        let more: u64 = self.mail.iter().map(waiting).sum();
        let file = packed(self.written + more);
        room(&self.working, &self.target, packed(more), file)
    }

    async fn download(
        &mut self,
        source: &(dyn Fn(AccountId) -> hyperbox_core::contract::Result<Arc<dyn MailSource>> + Sync),
        tell: &Tell,
    ) -> Result<(), Failed> {
        for at in 0..self.mail.len() {
            if !self.mail[at].listed {
                continue;
            }
            self.mail[at].trouble = None;
            let source = match source(self.mail[at].account) {
                Ok(source) => source,
                Err(e) => {
                    if !self.mail[at].waiting.is_empty() {
                        self.mail[at].trouble = Some(reason(&e));
                    }
                    continue;
                }
            };
            self.download_mailbox(at, source, tell).await?;
        }
        Ok(())
    }

    async fn download_mailbox(
        &mut self,
        at: usize,
        source: Arc<dyn MailSource>,
        tell: &Tell,
    ) -> Result<(), Failed> {
        let account = self.mail[at].account;
        let name = self.mail[at].name.clone();
        let mut waiting = std::mem::take(&mut self.mail[at].waiting);
        let total = waiting.len() as u64;
        let bytes: u64 = waiting.iter().map(|i| i.size).sum();
        let (mut done, mut done_bytes, mut in_a_row) = (0, 0, 0);
        let mut missed = VecDeque::new();
        let mut trouble = None;
        let mut requests = JoinSet::new();
        let progress = |done, done_bytes| {
            let mut p = Progress::new("mail", &name, done, total);
            p.bytes = (done_bytes, bytes);
            tell(p);
        };
        progress(0, 0);
        loop {
            while requests.len() < AT_ONCE
                && trouble.is_none()
                && let Some(item) = waiting.pop_front()
            {
                let source = source.clone();
                requests.spawn(async move {
                    let raw = patient(|| source.prefetch_body(&item.remote)).await;
                    (item, raw)
                });
            }
            let Some(answer) = requests.join_next().await else {
                break;
            };
            let (item, raw) = answer.map_err(|_| Failed::Error("A download stopped.".into()))?;
            let size = item.size;
            match raw {
                Ok(raw) if raw.len() as u64 <= MAX_MESSAGE => {
                    in_a_row = 0;
                    self.written += raw.len() as u64;
                    let row = MessageRow {
                        id: 0,
                        account: account.0,
                        key: message_key(&raw),
                        date: item.date,
                        size: 0,
                        seen: item.flags.seen,
                        starred: item.flags.starred,
                        answered: item.flags.answered,
                        folders: item.folders,
                    };
                    self.write(move |w| w.message(&row, &raw)).await?;
                }
                // Deleted since the list was read.
                Err(Error::NotFound(_)) => in_a_row = 0,
                Ok(_) => missed.push_back(item),
                Err(e) => {
                    in_a_row += 1;
                    let ends = !matches!(e, Error::Rejected(_) | Error::Server { .. });
                    if ends || in_a_row >= TROUBLE {
                        trouble = Some(reason(&e));
                    }
                    missed.push_back(item);
                    continue;
                }
            }
            done += 1;
            done_bytes += size;
            progress(done, done_bytes);
        }
        missed.append(&mut waiting);
        let mailbox = &mut self.mail[at];
        if !missed.is_empty() {
            mailbox.trouble = Some(trouble.unwrap_or("server"));
        }
        mailbox.waiting = missed;
        Ok(())
    }

    async fn write_events(&mut self, service: &Service, tell: &Tell) -> Result<(), Failed> {
        let mut done = 0;
        while let Some(&account) = self.events.last() {
            let mut left_out = 0;
            let calendars = service
                .calendar_read(move |store| {
                    use hyperbox_core::contract::store::Store;
                    (store.account_calendars(account)?.into_iter())
                        // Holidays and other people's calendars: theirs to give, not the
                        // person's. Elsewhere their events would land in the main calendar.
                        .filter(|(_, info)| info.writable)
                        .map(|(id, info)| Ok((id, info, store.calendar_uids(id)?)))
                        .collect::<hyperbox_core::contract::Result<Vec<_>>>()
                })
                .await?;
            for (calendar, info, uids) in calendars {
                let (mut written, mut missed) = (HashSet::new(), Vec::new());
                for some in uids.chunks(EVENTS) {
                    let (some, info) = (some.to_vec(), info.clone());
                    let asked = some.clone();
                    let rows = service
                        .calendar_read(move |store| {
                            Ok((some.into_iter())
                                .filter_map(|uid| {
                                    let copy = ObjectCopy::Local;
                                    // An event that does not read stays out alone.
                                    let object = hyperbox_sync::calendar::object(
                                        store, calendar, &uid, copy,
                                    )
                                    .ok()?;
                                    let ics = hyperbox_sync::calendar::to_ics(&object).ok()??;
                                    Some(EventRow {
                                        account: account.0,
                                        calendar: info.name.clone(),
                                        main: info.primary,
                                        uid,
                                        ics,
                                    })
                                })
                                .collect::<Vec<_>>())
                        })
                        .await?;
                    done += asked.len() as u64;
                    written.extend(rows.iter().map(|e| e.uid.clone()));
                    missed.extend(asked.into_iter().filter(|uid| !written.contains(uid)));
                    self.write(move |w| rows.iter().try_for_each(|e| w.event(e)))
                        .await?;
                    tell(Progress::new("events", "", done, 0));
                }
                left_out += missed.iter().filter(|m| !in_series(m, &written)).count();
            }
            self.events.pop();
            self.events_left_out += left_out;
        }
        Ok(())
    }

    async fn write(
        &self,
        f: impl FnOnce(&Writer) -> file::Result<()> + Send + 'static,
    ) -> Result<(), Failed> {
        let writer = self.writer.clone();
        blocking(move || f(&writer.lock().unwrap())).await
    }
}

/// Whether an event is a date of a series that is written: Google also sends dates far ahead as
/// events of their own, named `<series>_<time>`.
fn in_series(uid: &str, written: &HashSet<String>) -> bool {
    (uid.rsplit_once('_')).is_some_and(|(series, _)| written.contains(series))
}

/// One message is one entry: the copy in another folder adds its folder.
fn add(seen: &mut HashMap<String, Listed>, m: Listed) {
    use std::collections::hash_map::Entry;
    // Mail without anything to know it by is told apart by its place on the server.
    let key = if m.key.starts_with("raw:") {
        format!("remote:{}", m.remote)
    } else {
        m.key.clone()
    };
    match seen.entry(key) {
        Entry::Vacant(e) => {
            e.insert(m);
        }
        Entry::Occupied(mut e) => {
            for folder in m.folders {
                if !e.get().folders.contains(&folder) {
                    e.get_mut().folders.push(folder);
                }
            }
        }
    }
}

fn write_settings(writer: &Writer, values: &[(String, Value)]) -> file::Result<()> {
    for (name, value) in settings::taken(values.iter().map(|(n, v)| (n.as_str(), v))) {
        writer.setting(&name, &value)?;
    }
    let words = crate::spelling::personal_words().load();
    if !words.is_empty() {
        writer.setting(settings::WORDS, &json!(words))?;
    }
    for theme in themes::summaries() {
        if let Some(id) = theme["id"].as_str().filter(|id| id.starts_with("custom:"))
            && let Ok(text) = themes::custom_text(id)
        {
            writer.theme(id, &text)?;
        }
    }
    Ok(())
}

pub fn reason(e: &Error) -> &'static str {
    match e {
        Error::Offline(_) => "offline",
        Error::Auth(_) | Error::Blocked { .. } => "auth",
        _ => "server",
    }
}

fn packed(bytes: u64) -> u64 {
    bytes / 4 * 3
}

/// The disk of the working file has room for `working` more bytes, and the disk of the person's
/// file for `file`.
fn room(working: &Path, target: &Path, more: u64, file: u64) -> Result<(), Failed> {
    let check = |path: &Path, needs: u64| match disk::free_space(path) {
        Some(free) if free < needs => Err(Failed::NoRoom { needs, free }),
        _ => Ok(()),
    };
    if disk::same_disk(working, target) {
        return check(target, more + file);
    }
    check(working, more)?;
    check(target, file)
}
