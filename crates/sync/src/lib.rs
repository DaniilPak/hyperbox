//! The Hyperbox sync engine (docs/adr/0006): one loop per Account on tokio, user
//! actions that change the store at once and reach the server later, and the Outbox.
//!
//! The app owns one [`Engine`]. It works with any [`MailSource`], [`MailSubmission`] and
//! [`Store`]; it knows no provider protocol. Every method returns at once or is `async` and
//! does its blocking work (SQLite, MIME) on tokio's blocking threads, so the app can call it
//! from the GUI thread through a runtime handle.
//!
//! ```no_run
//! # use std::sync::Arc;
//! # use hyperbox_core::contract::model::{Account, Draft};
//! # use hyperbox_core::contract::session::Session;
//! # use hyperbox_core::contract::store::Store;
//! # async fn run(store: Box<dyn Store>, account: Account, session: Session)
//! # -> hyperbox_core::contract::Result<()> {
//! use hyperbox_sync::{DEFAULT_POLL, DEFAULT_UNDO_WINDOW, Engine};
//!
//! let engine = Engine::open(store, "queue.sqlite3", DEFAULT_UNDO_WINDOW).await?;
//! let mut events = engine.events();
//! let id = engine.add_account(account).await?;
//! engine.start(id, session, DEFAULT_POLL)?;
//! let outbox_id = engine.send(id, Draft::default(), None, None).await?;
//! engine.undo(outbox_id).await?;
//! # Ok(()) }
//! ```
//!
//! [`MailSource`]: hyperbox_core::contract::source::MailSource
//! [`MailSubmission`]: hyperbox_core::contract::source::MailSubmission
//! [`Store`]: hyperbox_core::contract::store::Store

mod account;
mod aliases;
pub use aliases::MailNames;
mod bodies;
pub mod calendar;
mod clock;
mod db;
mod delta;
mod draft_mirror;
mod drafts;
pub use bodies::READER_BUDGET;
pub use calendar::window as calendar_window;
pub use drafts::{DiscardedEditor, DraftLocation, EditorDraft};
mod edits;
mod files;
mod invitations;
pub use files::{FileOptions, QUIET, private_dir, safe_name};
pub use invitations::{Invitation, Outcome as InvitationOutcome};
mod jobs;
pub use jobs::{FailedJob, MAX_ATTEMPTS};
mod local;
mod moving;
pub use moving::{KeyListing, KeyPage, MessageKey, Switched};
mod outcomes;
pub use outcomes::{OutboxEnd, OutboxOutcome, SyncedCopy};
mod previews;
pub use previews::OutboxPreview;
mod queue;
mod scheduled;
pub use queue::VERSION as QUEUE_SCHEMA_VERSION;
mod replies;
pub use replies::{Reminder, RepliedFirst, Watch};
mod search;
pub use search::CachedMatches;
mod sending;
mod sent_bodies;
mod syncing;
mod watching;

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hyperbox_core::contract::calendar::Rsvp;
use hyperbox_core::contract::model::{
    Account, AccountId, Address, Draft, FlagChanges, FolderId, MessageId, ThreadId, Timestamp,
};
use hyperbox_core::contract::session::Session;
use hyperbox_core::contract::source::SyncCursor;
use hyperbox_core::contract::store::Store;
use hyperbox_core::contract::{Blocked, Error, Result};
use hyperbox_core::debug_fetch;
use tokio::runtime::Handle;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

use account::{Signals, States, Worker};
use bodies::{Fetched, InFlight};
use clock::Clock;
use db::Db;
use queue::{NewOutbox, Queue};

/// How often an Account asks its server for changes, unless [`Engine::wake`] asks sooner.
pub const DEFAULT_POLL: Duration = Duration::from_secs(60);
/// How long a sent Message waits in the Outbox, so the user can undo the send.
pub const DEFAULT_UNDO_WINDOW: Duration = Duration::from_secs(10);
/// Events kept for a slow receiver; after that it gets `RecvError::Lagged` and must reload.
const EVENT_BUFFER: usize = 1024;

/// An Outbox Message's local id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OutboxId(pub i64);

/// Where an Account's loop is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountState {
    Syncing,
    /// Synced; waits for the next poll or a wake.
    Idle,
    /// The network or the server failed (`Error::Offline` or `Error::Server`, with the reason).
    /// The loop tries again after a back-off.
    Offline(Error),
    /// The server refused the credentials. The loop waits for [`Engine::wake`] after sign-in.
    SignInNeeded,
    /// A failure a retry will not fix soon (a broken local database, a refused sync). The loop
    /// tries again at the next poll.
    Failed(Error),
    /// The provider or an admin turned the service off (`Error::Blocked`, contract v14d). It
    /// waits for [`Engine::retry_service`]; the poll and [`Engine::wake`] do not retry it.
    Blocked {
        reason: Blocked,
        help: Option<String>,
    },
}

/// One service of an Account (contract v14d). Each one is blocked on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Service {
    /// Reading mail and the queued mail actions (`Session::mail`).
    Mail,
    /// Sending the Outbox (`Session::submit`).
    Submit,
    Calendar,
}

/// The work in an account-wide metadata sync. Folder opens have independent requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncPhase {
    Folders,
    Headers,
    Changes,
}

/// Where an Outbox Message is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutboxState {
    /// Waits for its send time (the undo window or a scheduled time), or for the network.
    Queued,
    Sending,
    /// Left Hyperbox; it is no longer in the Outbox.
    Sent,
    /// Delivery failed or needs review. The reason stays with the Message until the user
    /// retries it with [`Engine::send_now`] or takes it back with [`Engine::undo`].
    Failed(String),
    /// Taken back with [`Engine::undo`].
    Undone,
}

/// An Outbox Message as a list shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxItem {
    pub id: OutboxId,
    pub account: AccountId,
    /// Its Message-ID header, without angle brackets: the server's copy has the same one.
    pub message_id: String,
    /// The local Message it answers.
    pub reply: Option<MessageId>,
    pub subject: String,
    pub to: Vec<Address>,
    /// When it leaves (Unix seconds).
    pub send_at: Timestamp,
    /// When it leaves (Unix milliseconds): a time, not a count down, so it changes only when
    /// the engine moves it. While its undo window is held, `held_ms` is the time left and this
    /// is the time it had before the hold.
    pub send_at_ms: i64,
    /// It waits for the undo window of its send: it was not claimed yet, and no person made it
    /// due or gave it a time.
    pub undo_window: bool,
    /// The rest of its undo window (ms), while the window is held ([`Engine::set_undo_held`]).
    pub held_ms: Option<i64>,
    /// The Date header (Unix seconds) of the last try to send it in this run; `None` before
    /// the first.
    pub sent_date: Option<Timestamp>,
    pub state: OutboxState,
    /// Queued with a send time ([`Engine::send`] with `at`, [`Engine::reschedule`]) that has
    /// not come yet.
    pub scheduled: bool,
    /// A scheduled reply that goes back to the Drafts when someone else writes first
    /// ([`Watch::cancel_on_reply`]).
    pub cancel_on_reply: bool,
}

/// How a queued calendar change ended (contract v12b).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CalendarOutcome {
    Sent {
        request: String,
        meet_failed: bool,
    },
    /// The provider refused the change: these requests were rolled back.
    Failed {
        requests: Vec<String>,
        message: String,
    },
    /// The event changed on another device: these requests were not sent, and the person's
    /// copy is kept next to the provider's ([`Event::CalendarConflict`], contract v16b).
    Conflict {
        requests: Vec<String>,
        message: String,
    },
    /// The calendar cannot take changes yet (contract v16b): `request` and the Account's later
    /// changes stay queued on this computer. `message` says why.
    Waiting {
        request: String,
        message: String,
    },
    /// The calendar write grant was refused: `request` and the Account's later changes wait
    /// for [`Engine::wake`] after sign-in. `message` says why.
    NeedsSignIn {
        request: String,
        message: String,
    },
}

/// What the app shows. Receive them with [`Engine::events`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    CalendarChanged {
        account: AccountId,
    },
    /// The Account's calendar window refresh started (`Syncing`) or ended (contract v12b):
    /// `Idle` when it worked.
    CalendarState {
        account: AccountId,
        state: AccountState,
    },
    /// A queued calendar change was sent, dropped, or waits for sign-in (contract v12b).
    CalendarAction {
        account: AccountId,
        outcome: CalendarOutcome,
    },
    /// A change met a newer provider copy of the object `uid` of the local calendar `calendar`
    /// (contract v16b): both copies are stored, and the person's stays shown until they pick
    /// one.
    CalendarConflict {
        account: AccountId,
        calendar: i64,
        uid: String,
    },
    Account {
        account: AccountId,
        state: AccountState,
    },
    /// Messages saved so far by a first (or full) sync, and about how many it brings when the
    /// server says (contract v8 `MailSource::sync_total`; an estimate, so `messages` can pass
    /// it).
    SyncProgress {
        account: AccountId,
        messages: u64,
        total: Option<u64>,
    },
    /// The account-wide sync entered or left a phase. Read its current value from the engine.
    SyncActivityChanged {
        account: AccountId,
    },
    /// A page of older mail, asked with [`Engine::load_older`], is in the store: `Ok(more)`,
    /// where `more` is false after the oldest Message. An error that a retry can fix asks again
    /// at the Account's next round.
    Older {
        account: AccountId,
        outcome: Result<bool>,
    },
    /// Inbox messages first observed as deliveries, after committing their headers.
    /// The optional Unix timestamp is the server's receipt time, independent of the Date header.
    NewMail {
        account: AccountId,
        messages: Vec<(MessageId, Option<Timestamp>)>,
    },
    /// The Account's Threads changed in the store: reload the lists that show them.
    ThreadsChanged {
        account: AccountId,
    },
    /// A local editor or one of its verified server locations changed.
    DraftsChanged {
        account: AccountId,
    },
    Outbox {
        id: OutboxId,
        account: AccountId,
        state: OutboxState,
    },
    /// A sync page saved the server's copy of the Outbox Message `outbox` of this run: `message`
    /// in `thread`, as [`OutboxOutcome::copy`] now names it. Sent again for each page that saves
    /// the copy again.
    SentCopy {
        account: AccountId,
        outbox: OutboxId,
        message: MessageId,
        thread: ThreadId,
    },
    /// An Outbox Message did not leave. `retrying`: the error can pass (offline, a server
    /// error, a sign-in or a block), and the Message waits in the Outbox for the next round;
    /// otherwise it is failed for good (an [`OutboxState::Failed`] follows). Sent at each try.
    SendFailed {
        account: AccountId,
        outbox: OutboxId,
        error: Error,
        retrying: bool,
    },
    /// A user action did not reach the server. Either it was dropped: refused for good, its
    /// Message is gone, or Hyperbox could not find the Message for sure after an IMAP move;
    /// the local change stays until the server reports a change to that Message. Or the server
    /// failed it [`MAX_ATTEMPTS`] times: it stays queued as failed, with its local change, until
    /// [`Engine::retry_failed_action`] or [`Engine::discard_failed_action`] (also a new action
    /// on the same Message retries it). Every drop and failure sends this event; none is only
    /// logged.
    ActionFailed {
        account: AccountId,
        error: Error,
    },
    /// A service of the Account is blocked (contract v14d): it waits for
    /// [`Engine::retry_service`]. The other services go on. `help` is the provider's page for
    /// the fix. Sent again when a retry is blocked again.
    ServiceBlocked {
        account: AccountId,
        service: Service,
        reason: Blocked,
        help: Option<String>,
    },
    /// The background downloaded an attachment into the cache: its tile can show a thumbnail.
    AttachmentCached {
        message: MessageId,
        part: String,
    },
    /// "Remind me if no reply": no one replied to the sent Message by its time. Its Thread is
    /// now one of [`Engine::reminders`] (a `ThreadsChanged` follows).
    NoReply {
        account: AccountId,
        thread: ThreadId,
        subject: String,
    },
    /// Someone else wrote in the Thread of a scheduled reply that asked to cancel then
    /// ([`Watch::cancel_on_reply`]). The Message stays in the Outbox and never leaves; the app
    /// takes it back to the Drafts ([`Engine::undo_editor`]). [`Engine::replied_first`] lists
    /// them again after a restart.
    RepliedFirst(RepliedFirst),
}

/// The sync engine. Cheap to clone; the loops stop when the last clone is dropped.
#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

struct Inner {
    metered: tokio::sync::watch::Sender<bool>,
    power_saver: tokio::sync::watch::Sender<bool>,
    db: Db,
    events: broadcast::Sender<Event>,
    clock: Clock,
    runtime: Handle,
    /// The undo window in milliseconds ([`Engine::set_undo_window`]).
    undo_window: AtomicU64,
    loops: Mutex<Loops>,
    states: States,
    in_flight: InFlight,
    // Across independent UI batches and reader windows. One speculative read at most can
    // occupy a foreground provider connection; another remains free for a click.
    reader_slots: Arc<tokio::sync::Semaphore>,
    preload_slot: tokio::sync::Semaphore,
    /// The attachment cache, once [`Engine::open_files`] opened it.
    files: std::sync::OnceLock<Arc<files::Files>>,
    /// Changes the headers of new mail ([`Engine::set_mail_names`]).
    names: std::sync::OnceLock<Arc<dyn MailNames>>,
    /// The Outbox Messages of the newest sends as the reader shows them.
    previews: Arc<previews::Previews>,
    /// When each Account last synced, for the reply watches.
    synced: Arc<replies::Synced>,
    /// The task that checks the reply watches ([`replies`]).
    watcher: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Default)]
struct Loops {
    running: HashMap<AccountId, Running>,
    /// Set by [`Engine::shutdown`]: no loop starts again.
    shut_down: bool,
}

struct Running {
    worker: Arc<Worker>,
    /// What started it: a switch that must wait starts it again.
    session: Session,
    task: JoinHandle<()>,
    /// The calendar loop, while the Account has a calendar source (contract v12b).
    calendar: CalendarLoops,
}

/// The Account's calendar loop, and the earlier ones that may still be stopping.
#[derive(Default)]
struct CalendarLoops {
    task: Option<JoinHandle<()>>,
    /// True once a loop is gone, one for each loop started and not seen gone. A new loop waits
    /// for all of them: an abort only asks a loop to stop.
    gone: Vec<tokio::sync::watch::Receiver<bool>>,
}

impl CalendarLoops {
    /// Asks the current loop to stop.
    fn abort(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        self.gone
            .retain(|gone| gone.has_changed().is_ok() && !*gone.borrow());
    }

    /// Stops every loop and waits until each is gone.
    async fn stop(mut self) {
        self.abort();
        for gone in self.gone {
            wait_gone(gone).await;
        }
    }
}

/// Waits until a calendar loop is gone. A closed channel is a loop that never ran.
async fn wait_gone(mut gone: tokio::sync::watch::Receiver<bool>) {
    let _ = gone.wait_for(|gone| *gone).await;
}

/// Says that a calendar loop is gone when the loop's task ends or is dropped.
struct Gone(tokio::sync::watch::Sender<bool>);

impl Drop for Gone {
    fn drop(&mut self) {
        self.0.send_replace(true);
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(watcher) = self
            .watcher
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            watcher.abort();
        }
        let loops = self.loops.get_mut().unwrap_or_else(PoisonError::into_inner);
        for r in loops.running.values() {
            r.worker.signals.select(None);
            r.task.abort();
            if let Some(calendar) = &r.calendar.task {
                calendar.abort();
            }
        }
    }
}

/// What [`Engine::remove_account`] dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removed {
    /// Queued actions that never reached the server.
    pub actions: usize,
    /// The Account's Outbox Messages that did not leave (queued, failed, or sending when the
    /// loop stopped), as Drafts, by send time.
    pub drafts: Vec<Draft>,
}

impl Engine {
    /// Opens the engine on `store` with its queue file at `queue_path` (made when it is not
    /// there). Call it inside a tokio runtime: the engine runs its loops there. Actions and
    /// Outbox Messages from an earlier run are kept; a Message that was sending when Hyperbox
    /// stopped stays in the Outbox for the user to check.
    pub async fn open(
        store: Box<dyn Store>,
        queue_path: impl AsRef<Path>,
        undo_window: Duration,
    ) -> Result<Self> {
        let path = queue_path.as_ref().to_path_buf();
        let clock = Clock::new();
        let timing = clock.clone();
        let queue =
            tokio::task::spawn_blocking(move || Queue::open(&path).map(|q| q.with_clock(timing)))
                .await
                .map_err(|e| Error::Storage(format!("the queue task stopped: {e}")))??;
        let db = Db::new(store, queue);
        // A move to Graph that a stop cut ends before any loop starts.
        db.call(moving::resume).await?;
        let synced = Arc::new(replies::Synced::default());
        let watcher = tokio::spawn(watch_replies(
            db.clone(),
            clock.clone(),
            Arc::clone(&synced),
        ));
        let inner = Arc::new(Inner {
            metered: Default::default(),
            power_saver: Default::default(),
            events: db.events.clone(),
            db,
            clock,
            runtime: Handle::current(),
            undo_window: AtomicU64::new(undo_window.as_millis() as u64),
            loops: Mutex::default(),
            states: States::default(),
            in_flight: InFlight::default(),
            reader_slots: Arc::new(tokio::sync::Semaphore::new(bodies::AT_ONCE)),
            preload_slot: tokio::sync::Semaphore::new(1),
            files: std::sync::OnceLock::new(),
            names: std::sync::OnceLock::new(),
            previews: Arc::default(),
            synced,
            watcher: Mutex::new(Some(watcher)),
        });
        tokio::spawn(scheduled::announce_due(Arc::downgrade(&inner)));
        Ok(Self { inner })
    }

    /// The events from now on. A receiver that falls more than 1024 events behind gets
    /// `RecvError::Lagged`: it then reloads the Threads it shows, [`Engine::outbox_snapshot`],
    /// [`Engine::states`] and [`Engine::blocked`].
    pub fn events(&self) -> broadcast::Receiver<Event> {
        self.inner.events.subscribe()
    }

    /// The last state of the Account's loop; `None` before its first report.
    pub fn account_state(&self, account: AccountId) -> Option<AccountState> {
        self.states().remove(&account)
    }

    pub fn sync_phase(&self, account: AccountId) -> Option<SyncPhase> {
        self.loops()
            .running
            .get(&account)
            .and_then(|r| *r.worker.signals.phase.borrow())
    }

    /// The last state of every Account's loop.
    pub fn states(&self) -> HashMap<AccountId, AccountState> {
        self.inner
            .states
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Saves a new Account in the store (`account.id` is ignored) and returns its id. Start
    /// its loop with [`Engine::start`].
    pub async fn add_account(&self, account: Account) -> Result<AccountId> {
        self.inner
            .db
            .call(move |s| s.store.add_account(&account))
            .await
    }

    /// Saves the Account's name, mark and settings (contract v9; the provider and address
    /// stay), and reloads the lists that show it. A running loop keeps the source it started
    /// with: a setting that its source reads applies at the next [`Engine::start`].
    pub async fn update_account(&self, account: Account) -> Result<()> {
        self.update_accounts(vec![account]).await
    }

    /// Saves a settings change that affects several accounts before refreshing the UI. The
    /// queued Messages of an alias that is gone fail, and those of an alias that is ready now
    /// leave.
    pub async fn update_accounts(&self, accounts: Vec<Account>) -> Result<()> {
        let changed = self
            .inner
            .db
            .call(move |state| {
                let before = state.store.accounts()?;
                state.store.update_accounts(&accounts)?;
                accounts
                    .iter()
                    .map(|new| {
                        let failed = match before.iter().find(|old| old.id == new.id) {
                            Some(old) => aliases::fail_gone(&state.queue.conn, old, new)?,
                            None => Vec::new(),
                        };
                        Ok((new.id, failed))
                    })
                    .collect::<Result<Vec<_>>>()
            })
            .await?;
        for (account, failed) in changed {
            self.outbox_failed(account, failed);
            self.emit(Event::ThreadsChanged { account });
            self.kick(account);
        }
        Ok(())
    }

    /// Starts the Account's loop with its services (contract v14a): it sends queued work with
    /// `session.submit`, then syncs `session.mail`, then syncs again every `poll`. The calendar
    /// loop, when there is a calendar, reads the window every
    /// [`CalendarCapabilities::poll`](hyperbox_core::contract::calendar::CalendarCapabilities)
    /// of its source. `Error::Invalid` when the loop runs already or the engine is shut down. A
    /// loop that stopped (a panic) can start again.
    pub fn start(&self, account: AccountId, session: Session, poll: Duration) -> Result<()> {
        let mut loops = self.loops();
        if loops.shut_down {
            return Err(Error::Invalid("The sync engine is shut down.".into()));
        }
        if loops
            .running
            .get(&account)
            .is_some_and(|r| !r.task.is_finished())
        {
            return Err(Error::Invalid("The account syncs already.".into()));
        }
        let signals = Arc::new(Signals::default());
        let started = session.clone();
        let Session {
            mail,
            submit,
            calendar,
        } = session;
        let worker = Arc::new(Worker {
            account,
            source: mail,
            submit,
            db: self.inner.db.clone(),
            events: self.inner.events.clone(),
            states: Arc::clone(&self.inner.states),
            clock: self.inner.clock.clone(),
            signals,
            poll,
            capabilities: Default::default(),
            full_diff_poll: Default::default(),
            streaming: AtomicBool::new(false),
            calendar_streamed: AtomicBool::new(false),
            in_flight: self.inner.in_flight.clone(),
            calendar_throttle: Default::default(),
            synced: Arc::clone(&self.inner.synced),
            names: self.inner.names.get().cloned(),
            previews: Arc::clone(&self.inner.previews),
            blocked: Default::default(),
            sync_works: std::sync::atomic::AtomicBool::new(true),
            jobs_wait_for_sync: Default::default(),
        });
        let running = Arc::clone(&worker);
        let task = self.inner.runtime.spawn(async move {
            tokio::join!(
                Arc::clone(&running).run(),
                running.prefetch_during_sync(),
                running.fetch_arrivals(),
                running.watch_folders(),
            );
        });
        // A stopped loop (a panic) leaves its calendar loop: one calendar loop per Account.
        let mut running_calendar = loops
            .running
            .remove(&account)
            .map(|r| r.calendar)
            .unwrap_or_default();
        self.calendar_loop(&worker, calendar, &mut running_calendar);
        loops.running.insert(
            account,
            Running {
                worker,
                session: started,
                task,
                calendar: running_calendar,
            },
        );
        Ok(())
    }

    /// Downloads the bodies that the Thread's Messages do not have yet (contract v8), a few at
    /// a time, before the Account's background work in the provider's quota. Each saved body
    /// sends `ThreadsChanged`. A Message gone from the server is left to the next sync, which
    /// starts now. A body that another task downloads already is not asked twice.
    ///
    /// Stops at the first error and returns it (`Offline` when the network is down); the
    /// bodies saved before it stay. `Error::Invalid` when the Account's loop does not run.
    pub async fn fetch_bodies(&self, thread: ThreadId) -> Result<()> {
        self.fetch_missing_bodies(thread, None).await
    }

    /// Downloads only expanded Messages of the shown Thread, keeping collapsed rows local.
    pub async fn fetch_expanded_bodies(
        &self,
        thread: ThreadId,
        expanded: &[MessageId],
    ) -> Result<()> {
        self.fetch_missing_bodies(thread, Some(expanded)).await
    }

    /// Warm a collapsed message that stayed in view. Other speculative readers never queue.
    pub async fn preload_visible_body(&self, thread: ThreadId, id: MessageId) -> Result<bool> {
        let Ok(_permit) = self.inner.preload_slot.try_acquire() else {
            return Ok(false);
        };
        self.fetch_missing_bodies(thread, Some(&[id]))
            .await
            .map(|()| true)
    }

    /// A request that is not done within [`bodies::READER_BUDGET`] stops with `Server`, so the
    /// reader offers Retry and never shows the skeleton without end.
    async fn fetch_missing_bodies(
        &self,
        thread: ThreadId,
        expanded: Option<&[MessageId]>,
    ) -> Result<()> {
        let started = tokio::time::Instant::now();
        let result = tokio::time::timeout(
            bodies::READER_BUDGET,
            self.download_thread_bodies(thread, expanded),
        )
        .await
        .unwrap_or_else(|_| {
            Err(Error::Server {
                message: "The message did not download in time.".into(),
                retry_after: None,
            })
        });
        // The reader shows these only on the screen; the log keeps them for a report.
        if let Err(e) = &result {
            let waited = started.elapsed().as_secs_f32();
            log::warn!("an opened message did not download after {waited:.1} s: {e}");
        }
        result
    }

    async fn download_thread_bodies(
        &self,
        thread: ThreadId,
        expanded: Option<&[MessageId]>,
    ) -> Result<()> {
        let ids = expanded.map(<[MessageId]>::to_vec);
        let missing = self
            .inner
            .db
            .call(move |s| s.store.missing_thread_bodies(thread, ids.as_deref()))
            .await?;
        let Some(&(_, account, _)) = missing.first() else {
            return Ok(());
        };
        let (source, signals) = match self.loops().running.get(&account) {
            Some(r) if !r.task.is_finished() => {
                (Arc::clone(&r.worker.source), Arc::clone(&r.worker.signals))
            }
            _ => return Err(Error::Invalid("The account does not sync.".into())),
        };
        let mut missing = missing.into_iter().map(|(id, _, remote_id)| {
            if debug_fetch::on() {
                // The app's lines name the Message by its local id; this line links the two.
                let message = format!("engine: queued (message {})", debug_fetch::Tag::of(id.0));
                debug_fetch::stage(debug_fetch::Tag::of(&remote_id), &message, None);
            }
            remote_id
        });
        let mut gone = false;
        // Dropping the set stops the other downloads after an error.
        let mut tasks = tokio::task::JoinSet::new();
        loop {
            while tasks.len() < bodies::AT_ONCE {
                let Some(remote_id) = missing.next() else {
                    break;
                };
                let (db, source, in_flight) = (
                    self.inner.db.clone(),
                    Arc::clone(&source),
                    self.inner.in_flight.clone(),
                );
                let slots = Arc::clone(&self.inner.reader_slots);
                tasks.spawn(async move {
                    let queued = tokio::time::Instant::now();
                    let _permit = slots.acquire().await.expect("reader semaphore stays open");
                    debug_fetch::stage(
                        debug_fetch::Tag::of(&remote_id),
                        "engine: reader slot wait",
                        Some(queued.elapsed()),
                    );
                    bodies::fetch(
                        &db,
                        source.as_ref(),
                        &in_flight,
                        account,
                        remote_id,
                        bodies::Priority::Reader,
                    )
                    .await
                });
            }
            let Some(done) = tasks.join_next().await else {
                if gone && expanded.is_some() {
                    return Err(Error::NotFound(
                        "An expanded message is no longer available.".into(),
                    ));
                }
                return Ok(());
            };
            let fetched =
                done.map_err(|e| Error::Storage(format!("a body task stopped: {e}")))??;
            match fetched {
                // The prefetch that committed the body may have been canceled before it emitted.
                Fetched::Saved | Fetched::Complete => self.emit(Event::ThreadsChanged { account }),
                Fetched::Gone => {
                    gone = true;
                    signals.wake.notify_one();
                }
                Fetched::Busy => {}
            }
        }
    }

    /// The folder the reader is watching. Closing or changing it stops its idle prefetch.
    pub fn select_folder(&self, account: AccountId, folder: Option<String>) {
        if let Some(running) = self.loops().running.get(&account) {
            running.worker.signals.select(folder);
        }
    }

    /// Refresh the open folder or extend its visible window. None means the end of the folder.
    pub async fn folder_page(
        &self,
        account: AccountId,
        folder: String,
        from: Option<SyncCursor>,
    ) -> Result<Option<SyncCursor>> {
        let worker = self
            .loops()
            .running
            .get(&account)
            .map(|r| r.worker.clone())
            .ok_or_else(|| Error::Invalid("The account does not sync.".into()))?;
        worker.foreground_page(&folder, from.as_ref()).await
    }

    /// Asks the Account's loop for one page of mail older than its sync window (contract v8),
    /// for a list scrolled to its end. The answer is [`Event::Older`]; the loop waits until a
    /// first sync has ended. Nothing happens when the loop does not run.
    pub fn load_older(&self, account: AccountId) {
        if let Some(r) = self.loops().running.get(&account) {
            r.worker.signals.ask_older();
        }
    }

    /// The desktop regained a network connection. A calendar awaiting sign-in stays paused.
    pub fn network_available(&self) {
        for running in self.loops().running.values() {
            running.worker.signals.calendar_online.notify_one();
        }
    }

    /// Gives the running Account a calendar source, or takes it away with `None` (contract v12b):
    /// a calendar connected or disconnected after start. The mail loop goes on untouched. The
    /// new calendar loop starts after the old one is gone, and keeps a wait that the provider
    /// asked for (`Retry-After`). `Error::Invalid` when the Account's loop does not run.
    pub fn set_calendar_source(
        &self,
        account: AccountId,
        source: Option<Arc<dyn hyperbox_core::contract::calendar::CalendarSource>>,
    ) -> Result<()> {
        let mut loops = self.loops();
        let running = loops
            .running
            .get_mut(&account)
            .filter(|r| !r.task.is_finished())
            .ok_or_else(|| Error::Invalid("The account does not sync.".into()))?;
        self.calendar_loop(&running.worker, source, &mut running.calendar);
        Ok(())
    }

    /// Stops the current calendar loop and starts one on `source`, once every earlier loop is
    /// gone: two loops never work on the queue at once.
    fn calendar_loop(
        &self,
        worker: &Arc<Worker>,
        source: Option<Arc<dyn hyperbox_core::contract::calendar::CalendarSource>>,
        loops: &mut CalendarLoops,
    ) {
        loops.abort();
        let Some(source) = source else {
            return;
        };
        let worker = Arc::clone(worker);
        let held = calendar::Held {
            metered: self.inner.metered.subscribe(),
            power_saver: self.inner.power_saver.subscribe(),
        };
        let earlier = loops.gone.clone();
        let (gone, receiver) = tokio::sync::watch::channel(false);
        loops.gone.push(receiver);
        loops.task = Some(self.inner.runtime.spawn(async move {
            let _gone = Gone(gone);
            for earlier in earlier {
                wait_gone(earlier).await;
            }
            calendar::run(&worker, source, held).await
        }));
    }

    /// Moves the engine's wall time `by` ahead: the calendar window, the Outbox times and the
    /// back-offs follow it. For tests with real network I/O, where tokio's clock cannot be
    /// paused (a test with a paused clock uses `tokio::time::advance`). Not for the app.
    #[doc(hidden)]
    pub fn advance_clock(&self, by: Duration) {
        self.inner.clock.advance(by);
    }

    /// Syncs the Account's calendar now, and sends its changes that waited for sign-in
    /// (contract v12b). Mail does not sync.
    pub fn sync_calendar(&self, account: AccountId) {
        if let Some(r) = self.loops().running.get(&account) {
            r.worker.signals.calendar_wake.notify_one();
        }
    }

    /// Sends the Account's queued calendar changes now, without a window refresh (contract
    /// v12b). Changes that wait for sign-in go after [`Engine::sync_calendar`].
    pub fn send_calendar_actions(&self, account: AccountId) {
        if let Some(r) = self.loops().running.get(&account) {
            r.worker.signals.calendar_kick.notify_one();
        }
    }

    /// Syncs the Account now ("check now"). Also the way to resume after sign-in. A person asks
    /// for it, so the source checks every Folder in full in that round
    /// ([`MailSource::refresh`](hyperbox_core::contract::source::MailSource::refresh), contract
    /// v14c); a timed poll and a push do not.
    pub fn wake(&self, account: AccountId) {
        if let Some(r) = self.loops().running.get(&account) {
            r.worker.source.refresh();
            r.worker.signals.wake.notify_one();
            r.worker.signals.calendar_wake.notify_one();
        }
    }

    /// Tries a blocked service of the Account again (contract v14d): the Account's loop runs
    /// one round of that service at once (the calendar: one window sync and its queued
    /// changes). A service that is blocked again sends [`Event::ServiceBlocked`] again; one
    /// that works reports `Idle`. A service that is not blocked just syncs now.
    pub fn retry_service(&self, account: AccountId, service: Service) {
        let loops = self.loops();
        let Some(r) = loops.running.get(&account) else {
            return;
        };
        r.worker.unblock(service);
        match service {
            Service::Mail => r.worker.signals.wake.notify_one(),
            Service::Submit => r.worker.signals.kick(),
            Service::Calendar => r.worker.signals.calendar_wake.notify_one(),
        }
    }

    /// The Account's blocked services, with the reason and the help page (contract v14d). The
    /// app reads it after a lagged event receiver. A new [`Engine::start`] begins with none.
    pub fn blocked(&self, account: AccountId) -> HashMap<Service, (Blocked, Option<String>)> {
        self.loops()
            .running
            .get(&account)
            .map(|r| r.worker.blocked_services())
            .unwrap_or_default()
    }

    /// Reads the store on a blocking thread, for the app's lists and the reader. It shares the
    /// engine's store: a read waits while a sync page (at most 200 Messages) is saved. The app
    /// can instead open its own read connection to the same database file (WAL).
    pub async fn read<R: Send + 'static>(
        &self,
        f: impl FnOnce(&dyn Store) -> Result<R> + Send + 'static,
    ) -> Result<R> {
        self.inner.db.call(move |s| f(s.store.as_ref())).await
    }

    /// The bytes of one attachment of a Message (`part` as in its `AttachmentInfo`), from the
    /// server of its Account, for open and save. Nothing is stored. `Error::NotFound` when the
    /// Message has no such part; `Error::Invalid` when the Account's loop is not started; the
    /// source's error otherwise (`Offline`: the app offers a retry).
    pub async fn attachment(&self, message: MessageId, part: &str) -> Result<Vec<u8>> {
        let meta = self
            .inner
            .db
            .call(move |s| local::message(s.store.as_ref(), message))
            .await?;
        if !meta.attachments.iter().any(|a| a.part == part) {
            return Err(Error::NotFound(
                "The message has no such attachment.".into(),
            ));
        }
        let source = self
            .loops()
            .running
            .get(&meta.account)
            .map(|r| Arc::clone(&r.worker.source))
            .ok_or_else(|| Error::Invalid("The account does not sync.".into()))?;
        source.attachment(&meta.remote_id, part).await
    }

    /// Changes a Message's flags: only the ones in `changes`, so a change made in another
    /// client stays.
    pub async fn set_flags(&self, message: MessageId, changes: FlagChanges) -> Result<()> {
        self.local(move |s| local::set_flags(s, message, changes))
            .await
    }

    /// Takes the Thread out of the Inbox. `Error::Rejected` for an IMAP Account without an
    /// Archive folder, before any change.
    /// A "No reply yet" reminder of the Thread ends with it.
    pub async fn archive(&self, thread: ThreadId) -> Result<()> {
        self.dismiss_reminder(thread).await?;
        self.local(move |s| local::archive(s, thread)).await
    }

    /// Undoes [`Engine::archive`]: the Thread's Messages that are not in Sent go back to the
    /// Inbox (from the Archive Folder that archive chose). `Error::Rejected` for an Account
    /// without an Inbox Folder.
    pub async fn unarchive(&self, thread: ThreadId) -> Result<()> {
        self.local(move |s| local::unarchive(s, thread)).await
    }

    /// Adds Folders to and removes Folders from every Message of the Thread.
    /// `Error::Invalid` for a Folder of another Account; `Error::Rejected` when an IMAP
    /// Message would be left in no Folder.
    pub async fn move_to(
        &self,
        thread: ThreadId,
        add: Vec<FolderId>,
        remove: Vec<FolderId>,
    ) -> Result<()> {
        self.local(move |s| local::move_to(s, thread, &add, &remove))
            .await
    }

    /// Moves the Thread to the trash. A "No reply yet" reminder of the Thread ends with it.
    pub async fn trash(&self, thread: ThreadId) -> Result<()> {
        self.dismiss_reminder(thread).await?;
        self.local(move |s| local::trash(s, thread)).await
    }

    /// The reminders that fired ("No reply yet"), with their Threads as the store has them now.
    pub async fn reminders(&self) -> Result<Vec<Reminder>> {
        self.inner.db.call(replies::reminders).await
    }

    /// Ends the fired reminders of the Thread; its lists reload.
    pub async fn dismiss_reminder(&self, thread: ThreadId) -> Result<()> {
        let changed = self
            .inner
            .db
            .call(move |s| replies::dismiss(s, thread))
            .await?;
        for account in changed {
            self.emit(Event::ThreadsChanged { account });
        }
        Ok(())
    }

    /// The scheduled replies that someone else answered first and that are still in the
    /// Outbox ([`Event::RepliedFirst`]).
    pub async fn replied_first(&self) -> Result<Vec<RepliedFirst>> {
        self.inner
            .db
            .call(|s| replies::replied_first(&s.queue.conn))
            .await
    }

    /// Runs a local action. When it changed the store, the lists reload and the loop sends it,
    /// also when it stopped part-way with an error (the Messages before keep their change).
    async fn local(
        &self,
        f: impl FnOnce(&mut db::State) -> Result<local::Changed> + Send + 'static,
    ) -> Result<()> {
        let changed = self.inner.db.call(f).await?;
        self.changed(changed.account);
        changed.error.map_or(Ok(()), Err)
    }

    /// Puts a Message in the Outbox. It leaves after the undo window, or at `at` (Unix
    /// seconds) for a scheduled send, when the Account is online. The From address is the
    /// draft's when it is the Account's address or one of its identities, else the Account's
    /// (a name in `draft.from` is kept); the engine makes a new Message-ID in the Account's
    /// domain. `reply` is
    /// the Message it answers: the send keeps the provider thread, and that Message is marked
    /// answered after the send.
    ///
    /// `Error::Invalid` (with a message for people) when the draft cannot be built.
    pub async fn send(
        &self,
        account: AccountId,
        draft: Draft,
        reply: Option<MessageId>,
        at: Option<Timestamp>,
    ) -> Result<OutboxId> {
        self.queue_send(account, draft, reply, at, None, Watch::default(), None)
            .await
    }

    /// [`Engine::send`] that also watches for replies ([`Watch`]): the watches start with the
    /// Message, in the same transaction. `undo` is the undo window of this send; `None` takes
    /// the setting ([`Engine::set_undo_window`]).
    pub async fn send_watched(
        &self,
        account: AccountId,
        draft: Draft,
        reply: Option<MessageId>,
        at: Option<Timestamp>,
        watch: Watch,
        undo: Option<Duration>,
    ) -> Result<OutboxId> {
        self.queue_send(account, draft, reply, at, None, watch, undo)
            .await
    }

    /// The Message is built once here, so a bad draft fails at once and not in the Outbox
    /// later, and its bytes become its preview ([`Engine::outbox_preview`]) after it is queued.
    #[allow(clippy::too_many_arguments)]
    async fn queue_send(
        &self,
        account: AccountId,
        mut draft: Draft,
        reply: Option<MessageId>,
        at: Option<Timestamp>,
        editor: Option<(String, i64)>,
        watch: Watch,
        undo: Option<Duration>,
    ) -> Result<OutboxId> {
        let cancel = watch.cancel_on_reply && at.is_some();
        let (record, provider_thread, known) = self
            .inner
            .db
            .call(move |s| {
                let record = local::account(s.store.as_ref(), account)?;
                let (thread, known) = match reply {
                    Some(r) => {
                        let m = local::message(s.store.as_ref(), r)?;
                        if m.account != account {
                            return Err(Error::Invalid(
                                "The reply is not in the account it is sent from.".into(),
                            ));
                        }
                        let known = if cancel {
                            replies::thread_ids(s.store.as_ref(), r)?
                        } else {
                            Vec::new()
                        };
                        (m.provider_thread, known)
                    }
                    None => (None, Vec::new()),
                };
                Ok((record, thread, known))
            })
            .await?;
        let from = aliases::sender(&record, draft.from.take())?;
        let message_id = new_message_id(aliases::message_id_address(&record, &from));
        draft.from = Some(from);
        let now = self.inner.clock.now_ms();
        let date = self.inner.clock.mail_date(now);
        let send_at = match at {
            Some(secs) => secs.saturating_mul(1000),
            None => now.saturating_add(undo.map_or_else(|| self.undo_ms(), millis)),
        };
        let (new, raw) = tokio::task::spawn_blocking(move || {
            let raw = hyperbox_mime::build(&draft, date, &message_id)?;
            let new = NewOutbox {
                account,
                draft,
                message_id,
                provider_thread,
                reply,
                send_at,
                undo_window: at.is_none(),
            };
            Ok::<_, Error>((new, raw))
        })
        .await
        .map_err(|e| Error::Storage(format!("a build task stopped: {e}")))??;
        let watch = (watch != Watch::default()).then_some(replies::NewWatch { watch, known, now });
        let id = self
            .inner
            .db
            .call(move |s| {
                let subject = new.draft.subject.clone();
                let id = s.queue.add_from_editor(
                    new,
                    editor.as_ref().map(|(key, rev)| (key.as_str(), *rev)),
                    watch.as_ref(),
                )?;
                s.queue.outcomes.queued(id, &subject);
                Ok(id)
            })
            .await?;
        // Before the event: a view that hears of the row can ask for its preview at once.
        self.inner.previews.make(id, now, account, reply, raw);
        self.emit(Event::Outbox {
            id,
            account,
            state: OutboxState::Queued,
        });
        self.kick(account);
        Ok(id)
    }

    /// What the mail `message` did as an invitation; `None` when it holds none.
    pub async fn invitation(&self, message: MessageId) -> Result<Option<Invitation>> {
        self.inner
            .db
            .call(move |s| {
                let meta = local::message(s.store.as_ref(), message)?;
                let key = invitations::key(meta.message_id.as_deref(), &meta.remote_id);
                let mut invitation = s.queue.invitation(meta.account, &key)?;
                // A guest's answer: the account's own event counts every guest's answer.
                if let Some(i) = invitation
                    .as_mut()
                    .filter(|i| i.outcome == InvitationOutcome::Answer)
                {
                    let uid = i.event.as_ref().map(|e| e.uid.clone()).unwrap_or_default();
                    if let Some(own) = invitations::own_event(s.store.as_ref(), meta.account, &uid)
                    {
                        i.event = Some(own);
                    }
                }
                Ok(invitation)
            })
            .await
    }

    /// Answers the invitation copy `id` ([`Invitation::id`]) of `account` (contract
    /// v16d). The REPLY mail waits the undo-send time in the Outbox; a changed answer in that
    /// time takes it out, so Yes then No sends one mail. An event that a calendar of the account holds is answered there
    /// (`Change::Answer`, `CalendarSource::respond`), unless Hyperbox wrote it there on an
    /// earlier Yes: then the copy with the new answer is written there again, and No removes
    /// it. Else a Yes or a Maybe writes the copy with the answer to the account's primary
    /// writable calendar (a server without scheduling only). Except on the `Change::Answer`
    /// path, an iMIP REPLY to the organizer enters the Outbox once per `request`, and the copy
    /// keeps the answer. A cancelled event, or one the account is no guest of: `Rejected`.
    pub async fn answer_invitation(
        &self,
        account: AccountId,
        id: i64,
        answer: Rsvp,
        request: String,
    ) -> Result<()> {
        let now = self.inner.clock.now_ms();
        let hold = self.undo_ms();
        let answered = self
            .inner
            .db
            .call(move |s| invitations::answer(s, account, id, answer, &request, now, hold))
            .await?;
        for id in &answered.dropped {
            self.emit(Event::Outbox {
                id: *id,
                account,
                state: OutboxState::Undone,
            });
        }
        for id in &answered.queued {
            self.emit(Event::Outbox {
                id: *id,
                account,
                state: OutboxState::Queued,
            });
        }
        if !answered.queued.is_empty() {
            self.kick(account);
        }
        if answered.calendar {
            self.send_calendar_actions(account);
        }
        Ok(())
    }

    /// How long a sent Message waits in the Outbox from now on (the setting), unless its send
    /// gives its own window ([`Engine::send_watched`]); zero sends at once. An answer to an
    /// invitation waits this long too. A Message already in its undo window keeps its time.
    pub fn set_undo_window(&self, window: Duration) {
        let ms = u64::try_from(window.as_millis()).unwrap_or(u64::MAX);
        self.inner.undo_window.store(ms, Ordering::Relaxed);
    }

    /// Dates the mail that the engine sends at `at` (Unix seconds) from now on, not at the time
    /// it leaves: the demo shows its mail at a fixed time.
    pub fn date_mail_at(&self, at: Timestamp) {
        self.inner.clock.date_mail_at(at);
    }

    fn undo_ms(&self) -> i64 {
        i64::try_from(self.inner.undo_window.load(Ordering::Relaxed)).unwrap_or(i64::MAX)
    }

    /// Gives a queued Message a new send time (Unix seconds): a scheduled send. It leaves then,
    /// or at once when the time has passed. `Error::Invalid` while it sends or after it failed;
    /// `Error::NotFound` after it left.
    pub async fn reschedule(&self, id: OutboxId, at: Timestamp) -> Result<()> {
        let at = at.saturating_mul(1000);
        let account = self
            .inner
            .db
            .call(move |s| s.queue.reschedule(id, at))
            .await?;
        self.emit(Event::Outbox {
            id,
            account,
            state: OutboxState::Queued,
        });
        self.kick(account);
        Ok(())
    }

    /// Makes the queued or failed Message due now, preserving its ID and reply information.
    pub async fn send_now(&self, id: OutboxId) -> Result<()> {
        let now = self.inner.clock.now_ms();
        let account = self
            .inner
            .db
            .call(move |s| s.queue.send_now(id, now))
            .await?;
        self.emit(Event::Outbox {
            id,
            account,
            state: OutboxState::Queued,
        });
        self.kick(account);
        Ok(())
    }

    /// Makes every queued Message due now for “Send now and quit”. A failed or active
    /// delivery requires its own decision and cannot be retried by this bulk action; a
    /// scheduled one keeps its time.
    pub async fn send_all_queued_now(&self) -> Result<()> {
        let now = self.inner.clock.now_ms();
        let accounts = self
            .inner
            .db
            .call(move |s| s.queue.send_all_queued_now(now))
            .await?;
        for account in accounts {
            self.kick(account);
        }
        Ok(())
    }

    /// Pauses or resumes the remaining undo interval. A scheduled send and a late hover
    /// event for a Message that already left the undo window are ignored.
    pub async fn set_undo_held(&self, id: OutboxId, held: bool) -> Result<()> {
        let now = self.inner.clock.now_ms();
        if let Some(account) = self
            .inner
            .db
            .call(move |s| s.queue.set_undo_held(id, now, held))
            .await?
        {
            self.kick(account);
        }
        Ok(())
    }

    /// Takes a Message back out of the Outbox before it leaves, or after it failed, and returns
    /// its Draft. `Error::Invalid` while it is sending; `Error::NotFound` after it left.
    pub async fn undo(&self, id: OutboxId) -> Result<Draft> {
        let (account, draft) = self.inner.db.call(move |s| s.queue.take_outbox(id)).await?;
        self.emit(Event::Outbox {
            id,
            account,
            state: OutboxState::Undone,
        });
        Ok(draft)
    }

    /// One Outbox Message's Draft, left in the Outbox. `Error::NotFound` after it left.
    pub async fn outbox_draft(&self, id: OutboxId) -> Result<Draft> {
        self.inner.db.call(move |s| s.queue.outbox_draft(id)).await
    }

    /// Every Message in the Outbox, by send time.
    pub async fn outbox(&self) -> Result<Vec<OutboxItem>> {
        let now = self.inner.clock.now_ms();
        self.inner.db.call(move |s| s.queue.outbox(now)).await
    }

    /// [`Engine::outbox`] and how the Messages of this run left the Outbox ([`OutboxOutcome`],
    /// oldest first; the newest 64 of the last day), from one read: a Message is in the one
    /// list or the other, also between the events that tell of it.
    pub async fn outbox_snapshot(&self) -> Result<(Vec<OutboxItem>, Vec<OutboxOutcome>)> {
        let now = self.inner.clock.now_ms();
        self.inner
            .db
            .call(move |s| {
                let db::State { store, queue } = s;
                // A copy's body downloads after the sync saved the copy, and its Thread can merge.
                queue.outcomes.refresh_copies(|id| {
                    let (thread, _, body) = store.message(id)?;
                    Ok((thread, body.missing))
                });
                Ok((queue.outbox(now)?, queue.outcomes.list()))
            })
            .await
    }

    /// How the Outbox Message `id` left the Outbox, as [`Engine::outbox_snapshot`] has it, with no
    /// read of the rows. `None` while it is in the Outbox, and when its outcome is not kept: from
    /// an earlier run, older than a day, or behind 64 newer ones.
    pub async fn outbox_outcome(&self, id: OutboxId) -> Result<Option<OutboxOutcome>> {
        self.inner
            .db
            .call(move |s| Ok(s.queue.outcomes.get(id)))
            .await
    }

    /// The Outbox Message `id` as the reader shows it, parsed from the bytes its send built:
    /// from when its send returns or its `Queued` event comes, also after it left, for a day
    /// (the newest 32 sends). Waits while the parse runs. `Error::NotFound` when there is none:
    /// older, forgotten ([`Engine::forget_preview`]), or its parse failed.
    pub async fn outbox_preview(&self, id: OutboxId) -> Result<OutboxPreview> {
        let parsed = self
            .inner
            .previews
            .get(id, self.inner.clock.now_ms())
            .await
            .ok_or_else(|| Error::NotFound(format!("the preview of outbox message {}", id.0)))?;
        let thread = match parsed.reply {
            Some(reply) => {
                self.inner
                    .db
                    .call(move |s| match s.store.message(reply) {
                        Ok((thread, _, _)) => Ok(Some(thread)),
                        Err(Error::NotFound(_)) => Ok(None),
                        Err(e) => Err(e),
                    })
                    .await?
            }
            None => None,
        };
        Ok(OutboxPreview {
            reply: parsed.reply,
            thread,
            meta: parsed.meta.clone(),
            body: parsed.body.clone(),
        })
    }

    /// The app no longer shows the Outbox Message `id`: its preview goes.
    pub fn forget_preview(&self, id: OutboxId) {
        self.inner.previews.forget(id);
    }

    /// When the Outbox Message `id` leaves (Unix milliseconds), and the rest of its undo window
    /// (ms) while that is held ([`Engine::set_undo_held`]). `None` when it is not in its undo
    /// window: claimed for sending, made due, scheduled, or gone.
    pub async fn outbox_deadline(&self, id: OutboxId) -> Result<Option<(i64, Option<i64>)>> {
        self.inner.db.call(move |s| s.queue.deadline(id)).await
    }

    /// Stops the Account's loop, drops its queued actions and its Outbox Messages, and removes
    /// the Account and all its mail from the store. Returns what was dropped; to warn the user
    /// first, the app checks [`Engine::outbox`]. On an error nothing is dropped (the loop stays
    /// stopped; [`Engine::start`] runs it again).
    pub async fn remove_account(&self, account: AccountId) -> Result<Removed> {
        self.stop_loop(account).await;
        let (actions, outbox) = self
            .inner
            .db
            .call(move |s| {
                let db::State { store, queue } = s;
                queue.remove_account(account, || store.remove_account(account))
            })
            .await?;
        let mut drafts = Vec::with_capacity(outbox.len());
        for (id, draft) in outbox {
            self.emit(Event::Outbox {
                id,
                account,
                state: OutboxState::Undone,
            });
            drafts.push(draft);
        }
        self.emit(Event::ThreadsChanged { account });
        self.emit(Event::DraftsChanged { account });
        // The Account's cached attachments go with it.
        self.sweep_files().await;
        Ok(Removed { actions, drafts })
    }

    /// Stops every loop and waits until the store work in flight has ended: a sync page is
    /// saved with its cursor, or not at all. A network call in flight is dropped; a Message
    /// that was sending stays in the Outbox for review after the next [`Engine::open`]
    /// with the same Message-ID. After this, every call returns
    /// `Error::Invalid`.
    pub async fn shutdown(&self) {
        let running: Vec<Running> = {
            let mut loops = self.loops();
            loops.shut_down = true;
            loops.running.drain().map(|(_, r)| r).collect()
        };
        for r in &running {
            r.worker.signals.select(None);
        }
        for r in running {
            stop(r.task).await;
            r.calendar.stop().await;
        }
        let watcher = self
            .inner
            .watcher
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(watcher) = watcher {
            stop(watcher).await;
        }
        self.inner.db.close().await;
    }

    /// Stops the Account's loops and waits until the store work they started has ended.
    /// Returns what started them and its poll, when they ran.
    async fn stop_loop(&self, account: AccountId) -> Option<(Session, Duration)> {
        let running = self.loops().running.remove(&account);
        let started = running.as_ref().map(|r| (r.session.clone(), r.worker.poll));
        if let Some(r) = running {
            r.worker.signals.select(None);
            stop(r.task).await;
            r.calendar.stop().await;
            drop(r.worker.signals.page_gate.lock().await);
        }
        self.inner
            .states
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&account);
        // A store call that the loop started can still run on a blocking thread.
        self.inner.db.settle().await;
        started
    }

    /// The Account's queued changes that the server failed [`MAX_ATTEMPTS`] times, oldest first.
    /// They keep their local change, and the later changes of the same Message wait for them.
    pub async fn failed_actions(&self, account: AccountId) -> Result<Vec<FailedJob>> {
        self.inner
            .db
            .call(move |s| s.queue.failed_jobs(account))
            .await
    }

    /// Sends a failed change once more, now. A server error makes it failed again.
    pub async fn retry_failed_action(&self, id: i64) -> Result<()> {
        let account = self
            .inner
            .db
            .call(move |s| s.queue.retry_failed(id))
            .await?;
        self.kick(account);
        Ok(())
    }

    /// Drops a failed change: the store shows the Message as the server has it, with the other
    /// queued changes of the Message.
    pub async fn discard_failed_action(&self, id: i64) -> Result<()> {
        let (account, reconcile) = self
            .inner
            .db
            .call(move |s| {
                let (account, job) = s.queue.failed_job(id)?;
                let reconcile = s.queue.settle_action(
                    s.store.as_mut(),
                    account,
                    &job,
                    edits::Resolution::Rejected,
                )?;
                Ok((account, reconcile))
            })
            .await?;
        self.changed(account);
        if reconcile && let Some(r) = self.loops().running.get(&account) {
            r.worker.signals.wake.notify_one();
        }
        Ok(())
    }

    /// A local change: the lists reload, and the Account's loop sends it.
    fn changed(&self, account: AccountId) {
        self.emit(Event::ThreadsChanged { account });
        self.kick(account);
    }

    fn kick(&self, account: AccountId) {
        if let Some(r) = self.loops().running.get(&account) {
            r.worker.signals.kick();
        }
    }

    fn emit(&self, event: Event) {
        let _ = self.inner.events.send(event);
    }

    fn loops(&self) -> std::sync::MutexGuard<'_, Loops> {
        self.inner
            .loops
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

fn millis(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

/// Stops a loop at its next `.await` and waits until it is gone.
async fn stop(task: JoinHandle<()>) {
    task.abort();
    // The loop never ends by itself, so the result is always "cancelled".
    let _ = task.await;
}

/// A new Message-ID (without angle brackets) in the domain of the sender's address.
pub(crate) fn new_message_id(address: &str) -> String {
    let domain = address
        .rsplit_once('@')
        .map(|(_, d)| d)
        .filter(|d| !d.is_empty())
        .unwrap_or("hyperbox.invalid");
    format!(
        "{:016x}{:016x}@{domain}",
        fastrand::u64(..),
        fastrand::u64(..)
    )
}

/// How long the watcher waits after a change before it looks: a sync saves many pages.
const WATCH_SETTLE: Duration = Duration::from_secs(1);

/// Checks the reply watches ([`replies::check`]) when the store changed, when an Account
/// synced, and when a reminder is due. It runs until the engine drops or shuts down.
async fn watch_replies(db: Db, clock: Clock, synced: Arc<replies::Synced>) {
    let mut events = db.events.subscribe();
    loop {
        let next = match db.call(|s| replies::next_due(&s.queue.conn)).await {
            Ok(next) => next,
            Err(e) => {
                log::warn!("reply watch: {e}");
                None
            }
        };
        // Wall time goes on while the computer sleeps: look at the clock at least each minute.
        let wake = tokio::time::Instant::now() + Duration::from_secs(60);
        let wake = next.map_or(wake, |due| wake.min(clock.instant(due)));
        loop {
            tokio::select! {
                () = tokio::time::sleep_until(wake) => break,
                () = synced.changed.notified() => break,
                event = events.recv() => match event {
                    Ok(Event::ThreadsChanged { .. } | Event::NewMail { .. })
                    | Err(broadcast::error::RecvError::Lagged(_)) => break,
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                },
            }
        }
        tokio::time::sleep(WATCH_SETTLE).await;
        while events.try_recv().is_ok() {}
        let (now, all) = (clock.now_ms(), synced.all());
        let found = match db.call(move |s| replies::check(s, now, &all)).await {
            Ok(found) => found,
            Err(e) => {
                log::warn!("reply watch: {e}");
                continue;
            }
        };
        for (account, thread, subject) in found.fired {
            let _ = db.events.send(Event::NoReply {
                account,
                thread,
                subject,
            });
        }
        for replied in found.replied_first {
            let _ = db.events.send(Event::RepliedFirst(replied));
        }
        for account in found.changed {
            let _ = db.events.send(Event::ThreadsChanged { account });
        }
    }
}
