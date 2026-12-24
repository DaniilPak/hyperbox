//! The whole way: a server's mail into a file, and a file into servers, with everything that can
//! stop on the way. The rule: what is there is never doubled, changed or removed.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use hyperbox_auth::MemorySecrets;
use hyperbox_core::contract::calendar::*;
use hyperbox_core::contract::model::{
    Account, AccountId, CalendarBackend, Flags, FolderRole, MailBackend,
};
use hyperbox_core::contract::source::{Change, *};
use hyperbox_core::contract::{BoxFuture, Error, Result};
use hyperbox_migrate::file::{About, Archive, EventRow, Part, Writer};
use serde_json::{Map, json};

use super::export::{Export, Missing, Wanted};
use super::import::{Opened, Take, apply};
use super::restore::{Pass, Place, Restore, Store, target};
use super::*;
use crate::service::Service;
use crate::service::tests::{imap_account, real_service};

#[derive(Clone)]
struct Kept {
    remote: String,
    folder: String,
    raw: Vec<u8>,
    flags: Flags,
}

/// A mail server in memory: each folder keeps its own copies, as IMAP does.
#[derive(Default)]
struct Server {
    folders: Vec<RemoteFolder>,
    mail: Mutex<Vec<Kept>>,
    /// Requests of this kind that still work before the server goes away; `None`: all.
    left: Mutex<Option<(&'static str, usize)>>,
    /// The next append is stored, and its answer is lost.
    lose_answer: Mutex<bool>,
}

impl Server {
    fn new() -> Self {
        let folder = |id: &str, role| RemoteFolder {
            remote_id: id.into(),
            name: id.into(),
            role,
        };
        Self {
            folders: vec![
                folder("INBOX", Some(FolderRole::Inbox)),
                folder("Sent", Some(FolderRole::Sent)),
                folder("Archive", Some(FolderRole::Archive)),
                folder("Projects", None),
            ],
            ..Self::default()
        }
    }

    fn put(&self, folder: &str, raw: &[u8], flags: Flags) {
        let mut mail = self.mail.lock().unwrap();
        let remote = format!("{folder}/{}", mail.len() + 1);
        mail.push(Kept {
            remote,
            folder: folder.into(),
            raw: raw.into(),
            flags,
        });
    }

    fn goes_away_after(&self, kind: &'static str, requests: usize) {
        *self.left.lock().unwrap() = Some((kind, requests));
    }

    fn is_back(&self) {
        *self.left.lock().unwrap() = None;
    }

    fn ask(&self, kind: &str) -> Result<()> {
        match &mut *self.left.lock().unwrap() {
            Some((k, 0)) if *k == kind => Err(Error::Offline("no network".into())),
            Some((k, n)) if *k == kind => {
                *n -= 1;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// (folder, subject) of every copy, in order.
    fn subjects(&self) -> Vec<(String, String)> {
        let mut all: Vec<_> = (self.mail.lock().unwrap().iter())
            .map(|m| {
                let subject = hyperbox_mime::headers::values(&m.raw, "Subject").remove(0);
                (m.folder.clone(), subject.trim().to_owned())
            })
            .collect();
        all.sort();
        all
    }
}

impl MailSource for Server {
    fn connect(&self) -> BoxFuture<'_, Result<MailCapabilities>> {
        unreachable!()
    }
    fn folders(&self) -> BoxFuture<'_, Result<Vec<RemoteFolder>>> {
        let answer = self.ask("folders").map(|()| self.folders.clone());
        Box::pin(async { answer })
    }
    fn sync<'a>(&'a self, _: Option<&'a SyncCursor>, _: usize) -> BoxFuture<'a, Result<Changes>> {
        unreachable!()
    }
    fn folder_page<'a>(
        &'a self,
        folder: &'a str,
        from: Option<&'a SyncCursor>,
        _: usize,
    ) -> BoxFuture<'a, Result<Changes>> {
        Box::pin(async move {
            self.ask("list")?;
            // Two messages a page.
            let start: usize = from.map_or(0, |c| c.0.parse().unwrap());
            let mail = self.mail.lock().unwrap();
            let all: Vec<_> = mail.iter().filter(|m| m.folder == folder).collect();
            let changes = (all.iter().skip(start).take(2))
                .map(|m| {
                    let end = m.raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
                    Change::Summary(RemoteSummary {
                        arrived: false,
                        remote_id: m.remote.clone(),
                        provider_thread: None,
                        folders: vec![m.folder.clone()],
                        flags: m.flags,
                        received: None,
                        headers: m.raw[..end].to_vec(),
                        snippet: String::new(),
                        size: m.raw.len() as u64,
                    })
                })
                .collect();
            Ok(Changes {
                changes,
                cursor: SyncCursor((start + 2).to_string()),
                more: start + 2 < all.len(),
            })
        })
    }
    fn attachment<'a>(&'a self, _: &'a str, _: &'a str) -> BoxFuture<'a, Result<Vec<u8>>> {
        unreachable!()
    }
    fn body<'a>(&'a self, remote_id: &'a str) -> BoxFuture<'a, Result<Vec<u8>>> {
        Box::pin(async move {
            self.ask("body")?;
            (self.mail.lock().unwrap().iter())
                .find(|m| m.remote == remote_id)
                .map(|m| m.raw.clone())
                .ok_or_else(|| Error::NotFound("gone".into()))
        })
    }
    fn apply<'a>(&'a self, _: &'a Action) -> BoxFuture<'a, Result<Applied>> {
        unreachable!("an import never changes mail that is there")
    }
    fn append<'a>(
        &'a self,
        folder: &'a str,
        raw: &'a [u8],
        flags: Flags,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            self.ask("append")?;
            assert!(self.folders.iter().any(|f| f.remote_id == folder));
            self.put(folder, raw, flags);
            if std::mem::take(&mut *self.lose_answer.lock().unwrap()) {
                return Err(Error::Offline("the answer was lost".into()));
            }
            Ok(())
        })
    }
}

fn mail(n: u32) -> Vec<u8> {
    format!(
        "From: Sam <sam@example.com>\r\nSubject: Mail {n}\r\nMessage-ID: <m{n}@example.com>\r\n\
         Date: Mon, 9 Nov 2026 10:00:{n:02} +0000\r\n\r\nText {n}\r\n"
    )
    .into_bytes()
}

fn account(id: i64, address: &str) -> Account {
    Account {
        id: AccountId(id),
        address: address.into(),
        name: address.into(),
        ..imap_account()
    }
}

struct Here {
    dir: tempfile::TempDir,
    service: Service,
}

/// A Hyperbox with the account ana@example.com, whose sync does not matter here.
fn here() -> Here {
    let dir = tempfile::tempdir().unwrap();
    let service = real_service(&dir.path().join("data"), Arc::new(MemorySecrets::new()));
    let row = accounts::row(&account(1, "ana@example.com"), false);
    service.block_on(async { service.join_account(&row, &[]).await.unwrap() });
    Here { dir, service }
}

impl Here {
    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn wanted(&self, parts: &[Part]) -> Wanted {
        Wanted {
            parts: parts.to_vec(),
            mail: self.service.accounts().iter().map(|a| a.id).collect(),
            password: None,
            target: self.path("my.hyperbox"),
        }
    }

    async fn export(&self, wanted: Wanted) -> Export {
        Export::start(&self.service, wanted, Vec::new(), self.path("working"), 5)
            .await
            .unwrap()
    }
}

fn source(
    server: &Arc<Server>,
) -> impl Fn(AccountId) -> Result<Arc<dyn MailSource>> + Sync + use<> {
    let server = server.clone();
    move |_| Ok(server.clone() as Arc<dyn MailSource>)
}

fn count(path: &Path) -> u64 {
    let archive = Archive::open(path, None, &path.with_extension("tmp")).unwrap();
    let key = archive.accounts().unwrap()[0].key;
    archive.mail_size(key).unwrap().0
}

const SEEN: Flags = Flags {
    seen: true,
    starred: false,
    answered: false,
    draft: false,
};

/// A server with five messages, one of them in two folders.
fn full_server() -> Arc<Server> {
    let server = Server::new();
    for n in 1..=3 {
        server.put("INBOX", &mail(n), SEEN);
    }
    server.put("Sent", &mail(4), SEEN);
    server.put("Projects", &mail(5), Flags::default());
    server.put("Projects", &mail(1), SEEN);
    Arc::new(server)
}

#[test]
fn an_export_holds_every_message_once_with_its_folders() {
    let here = here();
    let server = full_server();
    here.service.block_on(async {
        let mut export = here
            .export(here.wanted(&[Part::Accounts, Part::Mail]))
            .await;
        let made = export
            .run(&here.service, &source(&server), &|_| {}, &Stop::default())
            .await
            .unwrap();
        assert_eq!((made.missing, made.size > 0), (Vec::new(), true));
    });
    let path = here.path("my.hyperbox");
    assert_eq!(count(&path), 5);
    let archive = Archive::open(&path, None, &here.path("tmp")).unwrap();
    let folders = archive.folders().unwrap();
    let key = archive.accounts().unwrap()[0].key;
    let first = (archive.messages(key, 0, 10).unwrap().into_iter())
        .find(|m| m.key == "id:m1@example.com")
        .unwrap_or_else(|| panic!("{:?}", archive.messages(key, 0, 10)));
    let names: HashSet<_> = (folders.iter())
        .filter(|f| first.folders.contains(&f.key))
        .map(|f| f.name.as_str())
        .collect();
    assert_eq!(names, HashSet::from(["INBOX", "Projects"]));
    assert!(first.seen);
    assert_eq!(archive.message(first.id).unwrap(), mail(1));
}

#[test]
fn a_server_that_goes_away_leaves_a_file_and_the_second_run_adds_the_rest() {
    let here = here();
    let server = full_server();
    let run = async |export: &mut Export| {
        let from = source(&server);
        export
            .run(&here.service, &from, &|_| {}, &Stop::default())
            .await
            .unwrap()
    };
    here.service.block_on(async {
        let mut export = here.export(here.wanted(&[Part::Mail])).await;
        // No list at all: the number is not known.
        server.goes_away_after("list", 1);
        let missing = |count| {
            vec![Missing {
                name: "ana@example.com".into(),
                count,
                reason: "offline",
            }]
        };
        assert_eq!(run(&mut export).await.missing, missing(None));
        assert_eq!(count(&here.path("my.hyperbox")), 0);
        server.goes_away_after("body", 2);
        assert_eq!(run(&mut export).await.missing, missing(Some(3)));
        assert_eq!(count(&here.path("my.hyperbox")), 2);
        server.is_back();
        assert_eq!(run(&mut export).await.missing, []);
        assert_eq!(count(&here.path("my.hyperbox")), 5);
        drop(export);
        assert!(!here.path("working").exists(), "the working file goes");
    });
}

/// A file with the mail of `server`, made by the account ana@example.com with key 9.
fn file_of(dir: &Path, server: &Server) -> PathBuf {
    let path = dir.join("in.hyperbox");
    let about = About {
        exported_at: 1,
        app_version: "1".into(),
        parts: vec![Part::Accounts, Part::Mail],
    };
    let w = Writer::create(&dir.join("w"), &about, None).unwrap();
    w.account(&accounts::row(&account(9, "ana@example.com"), false))
        .unwrap();
    for (at, f) in server.folders.iter().enumerate() {
        w.folder(&hyperbox_migrate::file::FolderRow {
            key: at as i64 + 1,
            account: 9,
            name: f.name.clone(),
            role: f.role,
        })
        .unwrap();
    }
    for m in server.mail.lock().unwrap().iter() {
        let folder = server.folders.iter().position(|f| f.remote_id == m.folder);
        let row = hyperbox_migrate::file::MessageRow {
            id: 0,
            account: 9,
            key: hyperbox_migrate::file::message_key(&m.raw),
            date: 1,
            size: 0,
            seen: m.flags.seen,
            starred: false,
            answered: false,
            folders: vec![folder.unwrap() as i64 + 1],
        };
        w.message(&row, &m.raw).unwrap();
    }
    w.finish(&path, &|| true).unwrap();
    path
}

fn waiting(dir: &Path, server: &Server) -> Arc<Mutex<Store>> {
    let archive = Archive::open(&file_of(dir, server), None, &dir.join("tmp")).unwrap();
    let mut store = Store::open(&dir.join("restore")).unwrap();
    let remap = Remap::from([(9, AccountId(1))]);
    let (mail, none) = (HashSet::from([9]), HashSet::new());
    store
        .take(&archive, &remap, &mail, &none, &|| true)
        .unwrap();
    // The same file twice waits once.
    store
        .take(&archive, &remap, &mail, &none, &|| true)
        .unwrap();
    assert_eq!(store.waiting().unwrap()[&1].0, 5);
    Arc::new(Mutex::new(store))
}

async fn pass(restore: &Restore, store: &Arc<Mutex<Store>>, server: &Arc<Server>) -> bool {
    let ana = account(1, "ana@example.com");
    match restore.mail(store, &ana, Ok(server.clone())).await {
        Ok(()) => true,
        Err(Pass::Later(_)) => false,
        Err(Pass::Failed(e)) => panic!("{e:?}"),
    }
}

#[tokio::test]
async fn mail_that_the_server_has_is_never_put_there_again() {
    let dir = tempfile::tempdir().unwrap();
    let server = full_server();
    let before = server.subjects();
    let store = waiting(dir.path(), &server);
    let restore = Restore::new();
    assert!(pass(&restore, &store, &server).await);
    assert_eq!(server.subjects(), before);
    assert!(store.lock().unwrap().waiting().unwrap().is_empty());
    assert_eq!(restore.status().borrow().mail, 0);
}

#[tokio::test]
async fn an_empty_server_gets_each_message_once_in_its_folder() {
    let dir = tempfile::tempdir().unwrap();
    let store = waiting(dir.path(), &full_server());
    let server = Arc::new(Server::new());
    server.put("Archive", &mail(2), Flags::default());
    assert!(pass(&Restore::new(), &store, &server).await);
    let expect = [
        ("Archive", "Mail 2"),
        ("INBOX", "Mail 1"),
        ("INBOX", "Mail 3"),
        ("Projects", "Mail 5"),
        ("Sent", "Mail 4"),
    ];
    assert_eq!(
        server.subjects(),
        expect.map(|(f, s)| (f.to_owned(), s.to_owned()))
    );
    let mail = server.mail.lock().unwrap();
    assert!(!mail[0].flags.seen, "a message that was there is as it was");
    assert!(mail[1].flags.seen);
}

/// The worst cut: the server stored the message, and its answer never came.
#[tokio::test]
async fn an_append_with_a_lost_answer_and_a_restart_make_no_second_copy() {
    let dir = tempfile::tempdir().unwrap();
    let store = waiting(dir.path(), &full_server());
    let server = Arc::new(Server::new());
    *server.lose_answer.lock().unwrap() = true;
    assert!(!pass(&Restore::new(), &store, &server).await);
    assert_eq!(server.subjects().len(), 1);
    // A list that does not come whole lets nothing go in.
    server.goes_away_after("list", 1);
    assert!(!pass(&Restore::new(), &store, &server).await);
    assert_eq!(server.subjects().len(), 1);
    drop(store);
    server.goes_away_after("append", 2);
    let store = Arc::new(Mutex::new(
        Store::open(&dir.path().join("restore")).unwrap(),
    ));
    assert!(!pass(&Restore::new(), &store, &server).await);
    server.is_back();
    assert!(pass(&Restore::new(), &store, &server).await);
    let all = server.subjects();
    let once: HashSet<_> = all.iter().map(|(_, subject)| subject).collect();
    assert_eq!((all.len(), once.len()), (5, 5), "{all:?}");
}

#[test]
fn a_message_goes_to_one_folder() {
    let server = Server::new();
    let place = |name: &str, role| Place {
        name: name.into(),
        role,
    };
    let to = |places: &[Place], labels| target(&server.folders, places, labels);
    let inbox = place("Eingang", Some(FolderRole::Inbox));
    let own = place("projects", None);
    let some = |f: &str, draft| Some((f.to_owned(), draft));
    assert_eq!(to(&[own.clone(), inbox], false), some("INBOX", false));
    assert_eq!(to(&[own], false), some("Projects", false));
    assert_eq!(to(&[place("Gone", None)], false), some("Archive", false));
    assert_eq!(to(&[], true), some(GMAIL_ARCHIVE_VIEW, false));
    let draft = [place("Drafts", Some(FolderRole::Drafts))];
    assert_eq!(
        to(&draft, true),
        None,
        "the Gmail API takes no copy of a draft"
    );
}

#[test]
fn the_same_file_twice_changes_nothing_the_second_time() {
    let here = here();
    let server = full_server();
    let path = file_of(here.dir.path(), &server);
    let opened = Opened::open(&path, None, &here.path("tmp")).unwrap();
    let take = Take {
        accounts: true,
        mail: true,
        ..Take::default()
    };
    here.service.block_on(async {
        let before = here.service.accounts();
        let plan = opened.plan(&before).unwrap();
        assert_eq!((&plan["accounts"], &plan["known"]), (&json!(1), &json!(1)));
        assert_eq!(plan["mail"], 5);
        for _ in 0..2 {
            let done = apply(
                &here.service,
                &opened,
                take,
                Map::new(),
                here.path("restore"),
                &|_| {},
                &Stop::default(),
            )
            .await
            .unwrap();
            assert_eq!((done.added, done.failed.len()), (0, 0));
            assert!(done.restores);
            assert_eq!(here.service.accounts(), before);
        }
        let store = Store::open(&here.path("restore")).unwrap();
        assert_eq!(store.waiting().unwrap()[&before[0].id.0], (5, 0));
    });
}

#[test]
fn microsoft_mail_is_left_out_and_told() {
    let mut ms = account(1, "ana@example.com");
    ms.mail.backend = MailBackend::Graph;
    assert!(!super::restore::takes_mail(&ms));
}

/// A calendar server in memory that sends invitations itself.
#[derive(Default)]
struct Calendar {
    items: Mutex<Vec<CalendarItem>>,
    offline: Mutex<bool>,
}

impl CalendarSource for Calendar {
    fn capabilities(&self) -> CalendarCapabilities {
        CalendarCapabilities {
            scheduling: Scheduling::Provider,
            conferences: Vec::new(),
            poll: std::time::Duration::from_secs(60),
            writes: true,
        }
    }
    fn calendars(&self) -> BoxFuture<'_, Result<Vec<CalendarInfo>>> {
        let one = |id: &str, primary, writable| CalendarInfo {
            remote_id: id.into(),
            name: id.into(),
            primary,
            writable,
            color: None,
            timezone: None,
        };
        let list = vec![one("Holidays", false, false), one("Main", true, true)];
        Box::pin(async { Ok(list) })
    }
    fn changes<'a>(
        &'a self,
        calendar: &'a str,
        _: &'a CalendarRange,
        _: Option<&'a CalendarCursor>,
    ) -> BoxFuture<'a, Result<CalendarPage>> {
        let items = match calendar {
            "Main" => self.items.lock().unwrap().clone(),
            _ => Vec::new(),
        };
        Box::pin(async {
            Ok(CalendarPage {
                objects: Vec::new(),
                items,
                removed: Vec::new(),
                cursor: CalendarCursor("1".into()),
                more: false,
                coverage: Coverage::Window,
                skipped: 0,
            })
        })
    }
    fn put<'a>(
        &'a self,
        calendar: &'a str,
        object: &'a CalendarObject,
        previous: Option<&'a CalendarObject>,
        _: &'a str,
    ) -> BoxFuture<'a, Result<WriteResult>> {
        Box::pin(async move {
            if *self.offline.lock().unwrap() {
                return Err(Error::Offline("no network".into()));
            }
            assert!(calendar == "Main" && previous.is_none());
            let mut items = self.items.lock().unwrap();
            items.push(object.master.clone().unwrap());
            Ok(WriteResult::Applied(Written::default()))
        })
    }
}

fn event(uid: &str, title: &str, extra: &str) -> EventRow {
    EventRow {
        account: 1,
        calendar: "Main".into(),
        main: true,
        uid: uid.into(),
        ics: format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//T//EN\r\nBEGIN:VEVENT\r\nUID:{uid}\r\n\
             DTSTAMP:20261201T000000Z\r\nDTSTART:20261201T090000Z\r\nDTEND:20261201T100000Z\r\n\
             SUMMARY:{title}\r\n{extra}END:VEVENT\r\nEND:VCALENDAR\r\n"
        ),
    }
}

#[tokio::test]
async fn events_go_back_once_and_never_invite_anyone() {
    use super::events::{Calendars, Outcome, window};
    let server = Arc::new(Calendar::default());
    let guest = "ORGANIZER:mailto:ana@example.com\r\nATTENDEE:mailto:sam@example.com\r\n";
    let rows = [
        event("a@example.com", "Standup", ""),
        event("b@example.com", "Review", guest),
    ];
    let range = window(&rows, 1_796_000_000_000);
    assert!(range.start_date < range.end_date);
    let read = || Calendars::read(server.clone(), &CalendarBackend::GoogleApi, &range);
    *server.offline.lock().unwrap() = true;
    let mut calendars = read().await.unwrap();
    let put = calendars.put(rows[0].clone(), "ana@example.com").await;
    assert!(put.is_err(), "it waits for a later pass");
    *server.offline.lock().unwrap() = false;
    for round in 0..2 {
        let mut calendars = read().await.unwrap();
        let mut outcomes = Vec::new();
        for row in &rows {
            outcomes.push(calendars.put(row.clone(), "ana@example.com").await.unwrap());
        }
        let first = if round == 0 {
            Outcome::Back
        } else {
            Outcome::Present
        };
        assert_eq!(outcomes, [first, Outcome::LeftOut]);
    }
    // The same event that a person copied by hand has another uid.
    let mut calendars = read().await.unwrap();
    let copy = event("c@example.com", "standup", "");
    let put = calendars.put(copy, "ana@example.com").await.unwrap();
    assert_eq!(put, Outcome::Present);
    assert_eq!(server.items.lock().unwrap().len(), 1);
}

/// Holidays belong to the calendar they come from, and Google tells dates far ahead of a series as
/// events of their own.
#[test]
fn an_export_holds_the_events_of_the_persons_own_calendars() {
    let here = here();
    let item = |uid: &str, extra: &str| {
        let ics = event(uid, uid, extra).ics;
        let object = hyperbox_sync::calendar::from_ics(&ics, uid, "ana@example.com").unwrap();
        object.master.unwrap()
    };
    let instance = |uid: &str| CalendarItem {
        kind: ItemKind::ServerInstance,
        ..item(uid, "")
    };
    let own = vec![
        item("weekly", "RRULE:FREQ=WEEKLY\r\n"),
        instance("weekly_1862478000000"),
        instance("elsewhere_1862478000000"),
    ];
    let holidays = vec![item("holiday", "")];
    let made = here.service.block_on(async {
        let id = here.service.accounts()[0].id;
        let saved = here.service.calendar_write(move |store| {
            let range = super::events::window(&[], 1_796_000_000_000);
            let sync = store.begin_calendar_sync(id, range)?;
            let updates = [("Main", true, own), ("Holidays", false, holidays)].map(
                |(name, writable, items)| {
                    let info = CalendarInfo {
                        remote_id: name.into(),
                        name: name.into(),
                        primary: writable,
                        writable,
                        ..CalendarInfo::default()
                    };
                    CalendarUpdate {
                        coverage: Some(Coverage::Window),
                        items,
                        cursor: Some(CalendarCursor("1".into())),
                        ..CalendarUpdate::new(info, 1)
                    }
                },
            );
            store.apply_calendar_refresh(&sync, &updates, &[])
        });
        assert!(saved.await.unwrap());
        let mut export = here
            .export(here.wanted(&[Part::Accounts, Part::Events]))
            .await;
        let server = Arc::new(Server::new());
        export
            .run(&here.service, &source(&server), &|_| {}, &Stop::default())
            .await
            .unwrap()
    });
    let archive = Archive::open(&here.path("my.hyperbox"), None, &here.path("tmp")).unwrap();
    let key = archive.accounts().unwrap()[0].key;
    let rows = archive.events(key, 0, 10).unwrap();
    let uids: Vec<_> = rows.iter().map(|e| e.uid.as_str()).collect();
    assert_eq!((uids, made.events_left_out), (vec!["weekly"], 1));
}
