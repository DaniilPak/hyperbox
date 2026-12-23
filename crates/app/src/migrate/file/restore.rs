//! Puts the mail and events of a file back into the accounts here, in the background: only what
//! the servers do not have.
//!
//! The chosen rows wait in a store of their own in the profile's folder, so the work goes on
//! after a restart and does not need the person's file. Each pass over an account first reads
//! the whole list of its server and forgets every message that is there. Only then it appends
//! the others, one at a time. An append whose answer was lost ends the pass, and the next one
//! reads the list again: a message is never appended twice on a guess.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use hyperbox_core::contract::model::{Account, AccountId, Flags, FolderRole, MailBackend};
use hyperbox_core::contract::source::{GMAIL_ARCHIVE_VIEW, MailSource, RemoteFolder};
use hyperbox_core::contract::{Error, Result};
use hyperbox_migrate::file::{Archive, EventRow, unpack};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};

use super::events::{Calendars, Outcome, window};
use super::listing::{folders_to_read, has_labels, patient, read_folder};
use super::{Failed, Remap, Working, blocking};
use crate::service::Service;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS messages (
    id INTEGER PRIMARY KEY,
    account INTEGER NOT NULL,
    key TEXT NOT NULL,
    seen INTEGER NOT NULL,
    starred INTEGER NOT NULL,
    answered INTEGER NOT NULL,
    places TEXT NOT NULL,
    data BLOB NOT NULL,
    UNIQUE (account, key)
);
CREATE TABLE IF NOT EXISTS events (
    id INTEGER PRIMARY KEY,
    account INTEGER NOT NULL,
    calendar TEXT NOT NULL,
    main INTEGER NOT NULL,
    uid TEXT NOT NULL,
    ics TEXT NOT NULL,
    UNIQUE (account, uid)
);
";

/// A folder that a message was in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub name: String,
    pub role: Option<FolderRole>,
}

/// A message that waits.
struct Waiting {
    id: i64,
    flags: Flags,
    places: Vec<Place>,
    packed: Vec<u8>,
}

/// The store of what waits.
pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        if !path.exists() {
            // Mail: only the person may read it.
            let _ = hyperbox_migrate::file::private_file(path);
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self { conn })
    }

    /// Takes the messages (`mail`) and events (`events`) of `archive` for the accounts in
    /// `remap`, all or nothing. Says how many messages were left out: ones that nothing tells
    /// apart from others.
    pub fn take(
        &mut self,
        archive: &Archive,
        remap: &Remap,
        mail: &HashSet<i64>,
        events: &HashSet<i64>,
        go_on: &dyn Fn() -> bool,
    ) -> std::result::Result<u64, Failed> {
        let mut left_out = 0;
        let folders: HashMap<i64, Place> = (archive.folders()?.into_iter())
            .map(|f| {
                let place = Place {
                    name: f.name,
                    role: f.role,
                };
                (f.key, place)
            })
            .collect();
        let tx = self.conn.transaction()?;
        for (&key, &account) in remap {
            let mut after = 0;
            while mail.contains(&key) {
                let page = archive.messages(key, after, 500)?;
                let Some(last) = page.last() else { break };
                after = last.id;
                for m in &page {
                    if !go_on() {
                        return Err(Failed::Stopped);
                    }
                    if m.key.starts_with("raw:") {
                        left_out += 1;
                        continue;
                    }
                    let places: Vec<&Place> =
                        m.folders.iter().filter_map(|f| folders.get(f)).collect();
                    tx.prepare_cached(
                        "INSERT OR IGNORE INTO messages
                             (account, key, seen, starred, answered, places, data)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    )?
                    .execute(params![
                        account.0,
                        m.key,
                        m.seen,
                        m.starred,
                        m.answered,
                        json!(places).to_string(),
                        archive.packed_message(m.id)?,
                    ])?;
                }
            }
            let mut skip = 0;
            while events.contains(&key) {
                let page = archive.events(key, skip, 500)?;
                if page.is_empty() {
                    break;
                }
                skip += page.len();
                for e in &page {
                    tx.prepare_cached(
                        "INSERT OR IGNORE INTO events (account, calendar, main, uid, ics)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                    )?
                    .execute(params![account.0, e.calendar, e.main, e.uid, e.ics])?;
                }
            }
        }
        tx.commit()?;
        Ok(left_out)
    }

    /// The messages and events that wait, for each account.
    pub fn waiting(&self) -> rusqlite::Result<BTreeMap<i64, (u64, u64)>> {
        let mut all = BTreeMap::new();
        for (table, mail) in [("messages", true), ("events", false)] {
            let sql = format!("SELECT account, COUNT(*) FROM {table} GROUP BY account");
            let mut statement = self.conn.prepare(&sql)?;
            let rows = statement.query_map([], |r| Ok((r.get(0)?, r.get::<_, i64>(1)?)))?;
            for row in rows {
                let (account, count) = row?;
                let entry: &mut (u64, u64) = all.entry(account).or_default();
                *(if mail { &mut entry.0 } else { &mut entry.1 }) = count.max(0) as u64;
            }
        }
        Ok(all)
    }

    /// Forgets the messages of `account` that the server has.
    fn present(&mut self, account: AccountId, keys: &HashSet<String>) -> rusqlite::Result<()> {
        let tx = self.conn.transaction()?;
        for key in keys {
            tx.prepare_cached("DELETE FROM messages WHERE account = ?1 AND key = ?2")?
                .execute(params![account.0, key])?;
        }
        tx.commit()
    }

    fn next_message(&self, account: AccountId) -> rusqlite::Result<Option<Waiting>> {
        self.conn
            .prepare_cached(
                "SELECT id, seen, starred, answered, places, data FROM messages
                 WHERE account = ?1 ORDER BY id LIMIT 1",
            )?
            .query_row([account.0], |r| {
                Ok(Waiting {
                    id: r.get(0)?,
                    flags: Flags {
                        seen: r.get(1)?,
                        starred: r.get(2)?,
                        answered: r.get(3)?,
                        ..Flags::default()
                    },
                    places: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
                    packed: r.get(5)?,
                })
            })
            .optional()
    }

    fn events(&self, account: AccountId) -> rusqlite::Result<Vec<(i64, EventRow)>> {
        self.conn
            .prepare("SELECT id, calendar, main, uid, ics FROM events WHERE account = ?1 ORDER BY id")?
            .query_map([account.0], |r| {
                Ok((
                    r.get(0)?,
                    EventRow {
                        account: account.0,
                        calendar: r.get(1)?,
                        main: r.get(2)?,
                        uid: r.get(3)?,
                        ics: r.get(4)?,
                    },
                ))
            })?
            .collect()
    }

    fn done(&self, table: Table, id: i64) -> rusqlite::Result<()> {
        let sql = format!("DELETE FROM {} WHERE id = ?1", table.name());
        self.conn.prepare_cached(&sql)?.execute([id]).map(|_| ())
    }

    /// Forgets everything of `account`.
    fn forget(&self, account: AccountId, table: Table) -> rusqlite::Result<()> {
        let sql = format!("DELETE FROM {} WHERE account = ?1", table.name());
        self.conn.execute(&sql, [account.0]).map(|_| ())
    }
}

#[derive(Clone, Copy)]
enum Table {
    Messages,
    Events,
}

impl Table {
    fn name(self) -> &'static str {
        match self {
            Table::Messages => "messages",
            Table::Events => "events",
        }
    }
}

/// What the page shows of the work.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub running: bool,
    pub paused: bool,
    /// `check` (reads what the server has), `events`, `mail`, or `wait` (no account can go on
    /// now: offline, or it needs a sign-in).
    pub phase: &'static str,
    pub name: String,
    pub done: u64,
    pub total: u64,
    /// Put back since the import.
    pub mail: u64,
    pub events: u64,
    /// What a server did not take.
    pub refused: u64,
}

impl Status {
    pub fn json(&self) -> Value {
        json!({
            "running": self.running, "paused": self.paused, "phase": self.phase,
            "name": self.name, "done": self.done, "total": self.total,
            "mail": self.mail, "events": self.events, "refused": self.refused,
        })
    }
}

/// The one restore of this app.
pub struct Restore {
    status: watch::Sender<Status>,
    /// More rows came, or the person pressed Resume.
    poke: Notify,
    /// The accounts that got old mail back, and when last: it is no news.
    muted: Mutex<HashMap<AccountId, Instant>>,
}

static RESTORE: LazyLock<Restore> = LazyLock::new(Restore::new);

pub fn restore() -> &'static Restore {
    &RESTORE
}

/// Old mail that an import put back tells nobody: for so long after it, mail from more than a
/// day ago is no news.
const QUIET: Duration = Duration::from_secs(30 * 60);
/// The waits between two passes when an account cannot go on.
const WAITS: [u64; 5] = [15, 60, 120, 300, 600];

impl Restore {
    pub(super) fn new() -> Self {
        Self {
            status: watch::Sender::new(Status::default()),
            poke: Notify::new(),
            muted: Mutex::default(),
        }
    }

    pub fn status(&self) -> watch::Receiver<Status> {
        self.status.subscribe()
    }

    pub fn pause(&self, paused: bool) {
        self.status.send_modify(|s| s.paused = paused);
        self.poke.notify_one();
    }

    /// A message of `account` with this date is one that the restore put back.
    pub fn is_old_news(&self, account: AccountId, date: i64, now: i64) -> bool {
        date < now - 86_400
            && (self.muted.lock().unwrap().get(&account)).is_some_and(|at| at.elapsed() < QUIET)
    }

    /// Goes on with what waits, when something does. A second call only tells the running work
    /// that there is more.
    pub fn start(&'static self, service: &'static Service) {
        self.poke.notify_one();
        if !Working::restore().exists() {
            return;
        }
        let started = self.status.send_if_modified(|s| {
            let start = !s.running;
            if start {
                *s = Status {
                    running: true,
                    phase: "check",
                    paused: s.paused,
                    ..Status::default()
                };
            }
            start
        });
        if started {
            service.spawn(async move {
                if let Err(e) = self.run(service, &Working::restore()).await {
                    log::warn!("the import of mail and events stopped until the next start: {e:?}");
                }
                self.status.send_modify(|s| s.running = false);
            });
        }
    }

    async fn run(&self, service: &Service, path: &Path) -> std::result::Result<(), Failed> {
        let open = path.to_owned();
        let store = Arc::new(Mutex::new(blocking(move || Store::open(&open)).await?));
        let mut round = 0;
        loop {
            let accounts = with(&store, |s| s.waiting()).await?;
            if accounts.is_empty() {
                // Everything is in its place.
                drop(store);
                let _ = std::fs::remove_file(path);
                return Ok(());
            }
            let before = self.status.borrow().clone();
            let mut here = Vec::new();
            for id in accounts.into_keys().map(AccountId) {
                match service.account(id) {
                    Some(account) => here.push(account),
                    None => {
                        with(&store, move |s| {
                            s.forget(id, Table::Messages)?;
                            s.forget(id, Table::Events)
                        })
                        .await?;
                    }
                }
            }
            // The events of every account first: they are few, and the import page waits for them.
            for account in &here {
                let calendar = service.calendar_source(account);
                match self.events(&store, account, calendar).await {
                    Ok(()) => {}
                    Err(Pass::Failed(e)) => return Err(e),
                    Err(Pass::Later(e)) => log::info!("events wait: {e}"),
                }
            }
            for account in &here {
                let source = service.engine.mail_source(account.id);
                match self.mail(&store, account, source).await {
                    Ok(()) => {}
                    Err(Pass::Failed(e)) => return Err(e),
                    Err(Pass::Later(e)) => log::info!("mail waits: {e}"),
                }
            }
            if with(&store, |s| s.waiting()).await?.is_empty() {
                continue;
            }
            let now = self.status.borrow().clone();
            let moved = (now.mail, now.events) != (before.mail, before.events);
            round = if moved { 0 } else { round + 1 };
            self.status.send_modify(|s| s.phase = "wait");
            let wait = Duration::from_secs(WAITS[round.min(WAITS.len() - 1)]);
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = self.poke.notified() => {}
            }
        }
    }

    fn phase(&self, phase: &'static str, account: &Account, total: u64) {
        self.status.send_modify(|s| {
            s.phase = phase;
            s.name = account.name.clone();
            (s.done, s.total) = (0, total);
        });
    }

    async fn not_paused(&self) {
        let _ = self.status.subscribe().wait_for(|s| !s.paused).await;
    }

    pub(super) async fn events(
        &self,
        store: &Arc<Mutex<Store>>,
        account: &Account,
        source: Option<Arc<dyn hyperbox_core::contract::calendar::CalendarSource>>,
    ) -> std::result::Result<(), Pass> {
        let id = account.id;
        let rows = with(store, move |s| s.events(id)).await?;
        if rows.is_empty() {
            return Ok(());
        }
        let (Some(source), Some(config)) = (source, &account.calendar) else {
            // The account has no calendar here.
            self.status
                .send_modify(|s| s.refused += rows.len() as u64);
            return Ok(with(store, move |s| s.forget(id, Table::Events)).await?);
        };
        self.phase("events", account, rows.len() as u64);
        let now = jiff::Timestamp::now().as_millisecond();
        let only: Vec<EventRow> = rows.iter().map(|(_, e)| e.clone()).collect();
        let range = window(&only, now);
        let mut calendars = Calendars::read(source, &config.backend, &range).await?;
        for (row, event) in rows {
            self.not_paused().await;
            let outcome = calendars.put(event, &account.address).await?;
            with(store, move |s| s.done(Table::Events, row)).await?;
            self.status.send_modify(|s| {
                s.done += 1;
                match outcome {
                    Outcome::Back => s.events += 1,
                    Outcome::Present => {}
                    Outcome::LeftOut => s.refused += 1,
                }
            });
        }
        Ok(())
    }

    pub(super) async fn mail(
        &self,
        store: &Arc<Mutex<Store>>,
        account: &Account,
        source: Result<Arc<dyn MailSource>>,
    ) -> std::result::Result<(), Pass> {
        let id = account.id;
        let count = async || -> std::result::Result<u64, Failed> {
            let all = with(store, |s| s.waiting()).await?;
            Ok(all.get(&id.0).map_or(0, |w| w.0))
        };
        if count().await? == 0 {
            return Ok(());
        }
        if !takes_mail(account) {
            let left = count().await?;
            self.status.send_modify(|s| s.refused += left);
            return Ok(with(store, move |s| s.forget(id, Table::Messages)).await?);
        }
        let source = source?;
        self.phase("check", account, 0);
        let labels = has_labels(account);
        let folders = patient(|| source.folders()).await?;
        for folder in folders_to_read(&folders, labels) {
            self.not_paused().await;
            let mut keys = HashSet::new();
            read_folder(&*source, &folder, &mut |page| {
                keys.extend(page.into_iter().map(|m| m.key));
                true
            })
            .await?;
            with(store, move |s| s.present(id, &keys)).await?;
        }
        self.phase("mail", account, count().await?);
        loop {
            self.not_paused().await;
            let Some(next) = with(store, move |s| s.next_message(id)).await? else {
                return Ok(());
            };
            let (row, target) = (next.id, target(&folders, &next.places, labels));
            let raw = unpack(&next.packed).ok();
            let answer = match (target, raw) {
                (Some((folder, draft)), Some(raw)) => {
                    let flags = Flags {
                        draft,
                        ..next.flags
                    };
                    self.muted.lock().unwrap().insert(id, Instant::now());
                    source.append(&folder, &raw, flags).await
                }
                _ => Err(Error::Rejected("no folder takes this message".into())),
            };
            let back = match answer {
                Ok(()) => true,
                Err(Error::Rejected(e) | Error::Invalid(e) | Error::NotFound(e)) => {
                    log::warn!("a message of the file was not put back: {e}");
                    false
                }
                // It may be there already: the next pass reads the list first.
                Err(e) => return Err(e.into()),
            };
            with(store, move |s| s.done(Table::Messages, row)).await?;
            self.status.send_modify(|s| {
                s.done += 1;
                *(if back { &mut s.mail } else { &mut s.refused }) += 1;
            });
        }
    }
}

/// Why a pass over an account ended.
#[derive(Debug)]
pub enum Pass {
    /// The store here does not work.
    Failed(Failed),
    /// The server does not answer now: a later pass goes on.
    Later(Error),
}

impl From<Failed> for Pass {
    fn from(e: Failed) -> Self {
        Pass::Failed(e)
    }
}

impl From<Error> for Pass {
    fn from(e: Error) -> Self {
        Pass::Later(e)
    }
}

async fn with<R: Send + 'static>(
    store: &Arc<Mutex<Store>>,
    f: impl FnOnce(&mut Store) -> rusqlite::Result<R> + Send + 'static,
) -> std::result::Result<R, Failed> {
    let store = store.clone();
    blocking(move || f(&mut store.lock().unwrap())).await
}

/// The account's service lets Hyperbox put a message in a folder. Microsoft's does not.
pub fn takes_mail(account: &Account) -> bool {
    account.mail.backend != MailBackend::Graph
}

/// The folder here for a message that was in `places`, and whether it is a draft there: one
/// folder, so that no server keeps two copies. `None`: no folder takes it.
pub fn target(
    folders: &[RemoteFolder],
    places: &[Place],
    labels: bool,
) -> Option<(String, bool)> {
    use FolderRole::*;
    let role = |role| (folders.iter()).find(|f| f.role == Some(role));
    let was_in = |role| places.iter().any(|p| p.role == Some(role));
    for r in [Trash, Spam, Drafts, Sent, Inbox] {
        if was_in(r) {
            // The Gmail API makes a draft only as a draft of its own.
            if r == Drafts && labels {
                return None;
            }
            if let Some(folder) = role(r) {
                return Some((folder.remote_id.clone(), r == Drafts));
            }
        }
    }
    let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
    let own = (places.iter().filter(|p| p.role.is_none()))
        .find_map(|p| (folders.iter()).find(|f| f.role.is_none() && same(&f.name, &p.name)));
    if let Some(folder) = own {
        return Some((folder.remote_id.clone(), false));
    }
    if labels {
        return Some((GMAIL_ARCHIVE_VIEW.into(), false));
    }
    [Archive, All, Inbox]
        .into_iter()
        .find_map(role)
        .map(|f| (f.remote_id.clone(), false))
}
