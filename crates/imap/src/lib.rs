//! Hyperbox mail backend for IMAP Accounts: [`MailSource`] over IMAP for reading, and
//! [`SmtpSubmission`] ([`MailSubmission`]) for sending (docs/adr/0006, 0016). Tokio, rustls
//! (implicit TLS or STARTTLS), no OpenSSL.
//!
//! - `connect`: the capabilities after sign-in (contract v14b). Without CONDSTORE the delta is
//!   `FullDiff`, and `sync` asks STATUS before it opens a mailbox (module `sync`).
//! - `folders`: LIST, with SPECIAL-USE roles and common names as a fallback (module `folders`).
//! - `sync`: every selectable mailbox, newest first, at most `limit` new Messages per call. One
//!   Message-ID is one Message across mailboxes. Later syncs use QRESYNC or CONDSTORE when the
//!   server has them, else a UID and flag diff (module `sync`; the cursor is in module `cursor`).
//! - `apply`: UID STORE of the changed flags only; UID MOVE (or COPY, `\Deleted` and expunge)
//!   for moves and the trash (module `actions`).
//! - `attachment`: `BODY.PEEK[<part>]`, decoded by the part's transfer encoding.
//! - `append`: IMAP APPEND, for the Sent copy when the SMTP server keeps none.
//! - [`SmtpSubmission`]: SMTP submission without the `Bcc` fields (module `smtp`). It says
//!   whether the server keeps the Sent copy, as the submit service's `Smtp::saves_sent` says.
//!
//! Each account reuses one command connection for sync, actions and prefetch, and up to two
//! connections for interactive message bodies. `watch` gives the Inbox and the open folder an
//! IDLE connection each, as the cap allows (contract v14c).
//! Cancelling a command drops its socket so the next call starts with a clean protocol stream.
//!
//! Limits ([`ImapSource::with_limits`]): the profile's `max_connections` caps the
//! command connection, the reader connections and the IDLE connections together. One command
//! connection always; then up to two readers, leaving one connection for IDLE; the rest is for
//! IDLE. Microsoft's 3 is one command, one reader and one IDLE connection; a second body at
//! once shares the command connection. Each slot holds one connection at a time, so a server
//! that drops connections never makes the account open more. Every connection's commands and
//! answer bytes pass the account's limiter (module `limits`).
//!
//! Sign-in uses [`Credentials`]: a password (AUTHENTICATE PLAIN, else LOGIN) or an OAuth token
//! ([`Sasl`]: XOAUTH2, or OAUTHBEARER of RFC 7628). A refused token is given to [`TokenSource::invalidate`] and the sign-in runs once
//! more with a new token; a second refusal is [`Error::Auth`].
//!
//! [`TokenSource::invalidate`]: hyperbox_core::contract::source::TokenSource::invalidate
//! [`MailSubmission`]: hyperbox_core::contract::source::MailSubmission

mod actions;
mod clock;
mod cursor;
mod drafts;
mod folders;
mod gmail;
mod limits;
mod net;
mod pin;
mod session;
mod settings;
pub mod setup;
mod smtp;
mod sync;
mod uidset;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::task::Poll;
use std::time::Duration;

use hyperbox_core::debug_fetch::{self, Tag};
use tokio::time::{Instant, timeout};

use hyperbox_core::contract::model::{Flags, MailSemantics};
use hyperbox_core::contract::query::Query;
use hyperbox_core::contract::source::{
    Action, Applied, Change, Changes, MailCapabilities, MailSource, Priority, Progress, PushKind,
    RemoteFolder, SearchPage, SyncCursor,
};
use hyperbox_core::contract::{BoxFuture, Error, Result};
use hyperbox_net::Lane;
use tokio::sync::{Mutex, Semaphore};

pub use clock::{Clock, SystemClock};
pub use hyperbox_mime::headers::from_address;
pub use hyperbox_providers::{ImapLimits, Rate};
pub use pin::{CertPin, Fingerprint, is_loopback};
pub use rustls;
pub use settings::{Credentials, ImapSettings, PasswordSource, Sasl, Security, Server};
pub use smtp::SmtpSubmission;

use limits::Limits;
use session::Session;

/// A kept connection that was quiet this long is checked with NOOP before use.
const IDLE_CHECK: Duration = Duration::from_secs(60);
/// How long that NOOP may take. One round trip takes well under a second; a connection that a
/// network change or a suspend left dead never answers, and the read limit (two minutes) would
/// hold a person's open for all of it.
const ALIVE_CHECK: Duration = Duration::from_secs(5);

/// Reader connections at most, when the cap leaves room for them.
const READERS: usize = 2;

/// A reader owns its protocol stream for the entire body request. If a connection limit is
/// reached, this slot can borrow an idle command session before trying another sign-in.
#[derive(Default)]
struct ReaderSlot {
    session: Option<Session>,
    share_commands: bool,
}

/// The refreshes a person asked for, and the last one a complete `sync` did.
#[derive(Default)]
struct RefreshCount {
    requested: AtomicU64,
    done: AtomicU64,
}

/// An IMAP Account as a [`MailSource`].
pub struct ImapSource {
    settings: ImapSettings,
    credentials: Credentials,
    tls: Arc<rustls::ClientConfig>,
    connection: Mutex<Option<Session>>,
    readers: [Mutex<ReaderSlot>; READERS],
    /// The reader slots the connection cap allows: the first `reader_slots` of `readers`.
    reader_slots: usize,
    /// One permit per IDLE connection the cap allows.
    idle: Semaphore,
    idle_slots: usize,
    /// The server offers NOTIFY (RFC 5465): one IDLE connection watches every folder.
    notify: AtomicBool,
    /// It offered NOTIFY and then refused NOTIFY SET: IDLE per folder from now on.
    notify_refused: AtomicBool,
    limits: Arc<Limits>,
    /// The server refused a reader connection: a person's bodies use the command connection.
    readers_share: AtomicBool,
    /// A person asked to refresh (contract v14c): `sync` opens every mailbox while `done` is
    /// behind `requested`. A dropped, failed or cut call leaves `done` as it was.
    refresh: RefreshCount,
    window_days: Option<u32>,
    gmail: bool,
    clock: Arc<dyn Clock>,
}

impl ImapSource {
    /// Trusts the Mozilla root certificates (`webpki-roots`).
    pub fn new(settings: ImapSettings, credentials: Credentials) -> Self {
        Self::with_tls(settings, credentials, net::default_tls())
    }

    /// Uses the caller's TLS setup, such as the private CA of a self-hosted server. It must have
    /// a crypto provider (the `ring` one is enough).
    pub fn with_tls(
        settings: ImapSettings,
        credentials: Credentials,
        tls: Arc<rustls::ClientConfig>,
    ) -> Self {
        Self {
            settings,
            credentials,
            tls,
            connection: Mutex::new(None),
            readers: Default::default(),
            reader_slots: READERS,
            idle: Semaphore::new(1),
            idle_slots: 1,
            notify: AtomicBool::new(false),
            notify_refused: AtomicBool::new(false),
            limits: Arc::new(Limits::unlimited()),
            readers_share: AtomicBool::new(false),
            refresh: RefreshCount::default(),
            window_days: None,
            gmail: false,
            clock: Arc::new(SystemClock),
        }
    }

    /// Trusts only `pin`'s certificate when the IMAP server is a loopback IP literal (Proton
    /// Bridge, module `pin`); any other server keeps this source's CA check.
    pub fn with_pin(mut self, pin: Arc<CertPin>) -> Self {
        if is_loopback(&self.settings.imap.host) {
            self.tls = pin::pinned_tls(pin);
        }
        self
    }

    /// The account's connection cap (`semantics.max_connections`) and its profile's traffic
    /// budget. 0 is read as 1: the command connection.
    pub fn with_limits(mut self, semantics: &MailSemantics, traffic: ImapLimits) -> Self {
        let cap = usize::from(semantics.max_connections.max(1));
        // One for commands; readers only while one stays for IDLE.
        let others = cap - 1;
        self.reader_slots = others.saturating_sub(1).min(READERS);
        self.idle_slots = others - self.reader_slots;
        self.idle = Semaphore::new(self.idle_slots);
        self.limits = Arc::new(Limits::new(traffic));
        self
    }

    /// Use stable Gmail identities and label operations for a Google OAuth Account.
    /// Existing generic IMAP Accounts keep their mailbox-scoped identities.
    pub fn with_gmail_extensions(mut self) -> Self {
        self.gmail = true;
        self
    }

    /// Limit the background scan to recent mail. Older UIDs remain available on scroll.
    pub fn with_window(mut self, days: u32) -> Self {
        self.window_days = Some(days.max(1));
        self
    }

    /// Reads wall time from `clock` instead of the system's.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The kept connection, checked when it was quiet, or a new one. Its commands go in the
    /// sync's lane.
    async fn connection(&self, slot: &mut Option<Session>) -> Result<Session> {
        self.connection_in(slot, Lane::Sync).await
    }

    /// [`Self::connection`] for the commands of `lane`. A connection that failed its check is
    /// closed before a new one opens, so a slot never holds two.
    async fn connection_in(&self, slot: &mut Option<Session>, lane: Lane) -> Result<Session> {
        if let Some(mut kept) = slot.take().filter(Session::usable) {
            kept.lane = lane;
            if !self.went_quiet(&kept)
                || matches!(timeout(ALIVE_CHECK, kept.noop()).await, Ok(Ok(())))
            {
                kept.handed_out = Some(self.stamp());
                return Ok(kept);
            }
        }
        let (server, user) = (&self.settings.imap, &self.settings.user);
        let mut session = self
            .credentials
            .sign_in(|secret| {
                Session::open(server, user, secret, self.tls.clone(), self.limits.clone())
            })
            .await?;
        session.lane = lane;
        if self.gmail && !session.has("X-GM-EXT-1") {
            return Err(Error::Server {
                message: "Gmail did not advertise its IMAP extensions".into(),
                retry_after: None,
            });
        }
        session.use_gmail = self.gmail;
        session.handed_out = Some(self.stamp());
        Ok(session)
    }

    /// Whether the server takes the credentials now: a sign-in on a connection of its own, which
    /// then closes. The kept connection does not show it, because a server can leave it open
    /// after the password changed.
    pub(crate) async fn takes_sign_in(&self) -> bool {
        let (server, user) = (&self.settings.imap, &self.settings.user);
        self.credentials
            .sign_in(|secret| async move {
                let (tls, limits) = (self.tls.clone(), self.limits.clone());
                let (mut session, preauth) = Session::reach(server, tls, limits).await?;
                if preauth {
                    return Err(Error::Rejected("the server asked for no sign-in".into()));
                }
                session.sign_in(server, user, secret).await
            })
            .await
            .is_ok()
    }

    fn stamp(&self) -> (u64, std::time::Instant) {
        (self.clock.now(), std::time::Instant::now())
    }

    /// The kept connection was quiet for `IDLE_CHECK`. A suspend stops the monotonic clock, so
    /// after hours of sleep `last_used` reads a moment ago; the wall clock runs on in a suspend,
    /// and the gap between the two clocks since the last hand-out is the time asleep.
    fn went_quiet(&self, kept: &Session) -> bool {
        if kept.last_used.elapsed() >= IDLE_CHECK {
            return true;
        }
        let Some((wall, at)) = kept.handed_out else {
            return true;
        };
        let asleep = self
            .clock
            .now()
            .abs_diff(wall)
            .abs_diff(at.elapsed().as_secs());
        asleep >= IDLE_CHECK.as_secs()
    }

    /// Keeps the connection unless the error leaves its state unknown.
    fn settle<T>(slot: &mut Option<Session>, connection: Session, result: Result<T>) -> Result<T> {
        let keep = connection.usable()
            && match &result {
                Ok(_) => true,
                Err(e) => matches!(
                    e,
                    Error::Rejected(_)
                        | Error::NotFound(_)
                        | Error::CursorExpired(_)
                        | Error::Parse(_)
                ),
            };
        if keep {
            *slot = Some(connection);
        }
        result
    }

    /// Saves a message in a mailbox with these flags (IMAP APPEND): the sent copy of an
    /// Outbox Message goes to Sent this way, as SMTP keeps no copy. `folder` is the mailbox
    /// path (a Folder's `remote_id`).
    async fn append_message(&self, folder: &str, raw: &[u8], flags: Flags) -> Result<()> {
        let mut slot = self.connection.lock().await;
        let mut c = self.connection(&mut slot).await?;
        let result = c.append(folder, raw, flags).await;
        Self::settle(&mut slot, c, result)
    }

    async fn list_folders(&self) -> Result<Vec<RemoteFolder>> {
        let mut slot = self.connection.lock().await;
        let mut c = self.connection(&mut slot).await?;
        let result = c.list().await;
        Self::settle(&mut slot, c, result)
    }

    async fn sync_changes(&self, since: Option<&SyncCursor>, limit: usize) -> Result<Changes> {
        let mut slot = self.connection.lock().await;
        // The engine drops this future when a person's read needs the connection, so the
        // refresh is done only by a call that ends with every mailbox scanned.
        let seen = self.refresh.requested.load(Ordering::Relaxed);
        let full = seen != self.refresh.done.load(Ordering::Relaxed);
        let mut c = self.connection(&mut slot).await?;
        let now = self.clock.now();
        let result = sync::sync(&mut c, since, limit, self.window_days, now, full).await;
        let result = Self::settle(&mut slot, c, result);
        if full && result.as_ref().is_ok_and(|changes| !changes.more) {
            self.refresh.done.store(seen, Ordering::Relaxed);
        }
        result
    }

    /// The command connection for a download ahead of need: only while sync leaves it free,
    /// and never while the server allows no reader connection of its own. Then a person's body
    /// uses the command connection too, and a long background FETCH there would make the
    /// person wait.
    fn free_for_background(&self) -> Option<tokio::sync::MutexGuard<'_, Option<Session>>> {
        if self.reader_slots == 0 || self.readers_share.load(Ordering::Relaxed) {
            return None;
        }
        self.connection.try_lock().ok()
    }

    /// A person's body on the command connection, when the server refused a reader connection.
    async fn shared_body(
        &self,
        slot: &mut Option<Session>,
        remote_id: &str,
        tag: Tag,
    ) -> Result<Vec<u8>> {
        let sent = Instant::now();
        let result = self.read_body(slot, remote_id, Lane::Now).await;
        let what = "imap: network on the shared command connection";
        debug_fetch::stage(tag, what, Some(sent.elapsed()));
        result
    }

    async fn read_body(
        &self,
        slot: &mut Option<Session>,
        remote_id: &str,
        lane: Lane,
    ) -> Result<Vec<u8>> {
        let mut c = self.connection_in(slot, lane).await?;
        let result = actions::body(&mut c, remote_id).await;
        Self::settle(slot, c, result)
    }

    async fn fetch_attachment(&self, remote_id: &str, part: &str) -> Result<Vec<u8>> {
        let mut slot = self.connection.lock().await;
        let mut c = self.connection_in(&mut slot, Lane::Now).await?;
        let result = actions::attachment(&mut c, remote_id, part).await;
        Self::settle(&mut slot, c, result)
    }

    /// IDLE on one folder. An IDLE subscription cannot share the command connection with reads
    /// or actions. The permit outlives the session: it is dropped after it.
    async fn watch_folder(
        &self,
        folder: &str,
        changed: &(dyn Fn(&str) + Send + Sync),
    ) -> Result<()> {
        let _permit = self.idle.acquire().await.expect("never closed");
        let mut session = self.connection(&mut None).await?;
        session.watch(folder, &|| changed(folder)).await
    }

    /// NOTIFY on one connection. [`Error::Rejected`] when the server refuses NOTIFY SET; the
    /// permit is free again when it returns.
    async fn watch_all(
        &self,
        folders: &[String],
        changed: &(dyn Fn(&str) + Send + Sync),
    ) -> Result<()> {
        let _permit = self.idle.acquire().await.expect("never closed");
        let mut session = self.connection(&mut None).await?;
        if !session.notifies() {
            return Err(Error::Rejected("NOTIFY: no longer offered".into()));
        }
        session.notify(folders, changed).await
    }

    async fn apply_action(&self, action: &Action) -> Result<Applied> {
        let mut slot = self.connection.lock().await;
        let mut c = self.connection_in(&mut slot, Lane::Now).await?;
        let result = actions::apply(&mut c, action).await;
        Self::settle(&mut slot, c, result)
    }
}

impl MailSource for ImapSource {
    /// Signs in (or checks the kept connection) and reads CAPABILITY from it.
    fn connect(&self) -> BoxFuture<'_, Result<MailCapabilities>> {
        Box::pin(async move {
            let mut slot = self.connection.lock().await;
            let session = self.connection(&mut slot).await?;
            let mut capabilities = session.mail_capabilities();
            let notify = session.notifies() && !self.notify_refused.load(Ordering::Relaxed);
            self.notify.store(notify, Ordering::Relaxed);
            *slot = Some(session);
            // The connection cap leaves `idle_slots` for IDLE.
            if let PushKind::Idle { many } = &mut capabilities.push {
                *many = notify || self.idle_slots > 1;
                if self.idle_slots == 0 {
                    capabilities.push = PushKind::None;
                }
            }
            Ok(capabilities)
        })
    }

    fn folders(&self) -> BoxFuture<'_, Result<Vec<RemoteFolder>>> {
        Box::pin(self.list_folders())
    }

    fn sync<'a>(
        &'a self,
        since: Option<&'a SyncCursor>,
        limit: usize,
    ) -> BoxFuture<'a, Result<Changes>> {
        Box::pin(self.sync_changes(since, limit))
    }

    fn search<'a>(
        &'a self,
        query: &'a Query,
        limit: usize,
        account_cursor: Option<&'a SyncCursor>,
        stored: &'a dyn hyperbox_core::contract::source::StoredMessages,
    ) -> BoxFuture<'a, Result<SearchPage>> {
        Box::pin(async move {
            // Validate before signing in or waiting for the account command connection.
            sync::search::criteria(query, self.gmail)?;
            if limit == 0 {
                return Ok(SearchPage::default());
            }
            let mut slot = self.connection.lock().await;
            let mut session = self.connection(&mut slot).await?;
            let result =
                sync::search::run(&mut session, query, limit, account_cursor, stored).await;
            Self::settle(&mut slot, session, result)
        })
    }

    fn recheck_actions<'a>(&'a self, ids: &'a [String]) -> BoxFuture<'a, Result<Vec<Change>>> {
        Box::pin(async move {
            let mut slot = self.connection.lock().await;
            let mut c = self.connection(&mut slot).await?;
            let result = actions::recheck(&mut c, ids).await;
            Self::settle(&mut slot, c, result)
        })
    }

    /// One NOTIFY connection for every folder when the server offers it. Else one IDLE
    /// connection per folder, in order, while the cap has IDLE room; the other folders are
    /// polled. A folder that cannot be watched for good is left; the others go on.
    fn watch<'a>(
        &'a self,
        folders: &'a [String],
        changed: &'a (dyn Fn(&str) + Send + Sync),
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            if self.idle_slots > 0 && self.notify.load(Ordering::Relaxed) {
                match self.watch_all(folders, changed).await {
                    Err(Error::Rejected(_)) => {
                        self.notify.store(false, Ordering::Relaxed);
                        self.notify_refused.store(true, Ordering::Relaxed);
                    }
                    result => return result,
                }
            }
            let mut watches: Vec<BoxFuture<'a, Result<()>>> = folders
                .iter()
                .take(self.idle_slots)
                .map(|folder| Box::pin(self.watch_folder(folder, changed)) as BoxFuture<'a, _>)
                .collect();
            let mut refused = None;
            std::future::poll_fn(|cx| {
                let mut i = 0;
                while i < watches.len() {
                    match watches[i].as_mut().poll(cx) {
                        Poll::Pending => i += 1,
                        // Every IDLE starts again after the engine's back-off.
                        Poll::Ready(Err(e)) if e.is_transient() => return Poll::Ready(Err(e)),
                        Poll::Ready(result) => {
                            refused = refused.take().or(result.err());
                            drop(watches.swap_remove(i));
                        }
                    }
                }
                if watches.is_empty() {
                    Poll::Ready(refused.take().map_or(Ok(()), Err))
                } else {
                    Poll::Pending
                }
            })
            .await
        })
    }

    fn refresh(&self) {
        self.refresh.requested.fetch_add(1, Ordering::Relaxed);
    }

    fn sync_window(&self) -> Option<u32> {
        self.window_days
    }

    fn folder_page<'a>(
        &'a self,
        folder: &'a str,
        from: Option<&'a SyncCursor>,
        limit: usize,
    ) -> BoxFuture<'a, Result<Changes>> {
        Box::pin(async move {
            // A caller without account storage still needs cross-page copy identities.
            let prior: Option<(SyncCursor, SyncCursor)> = from
                .map(|c| serde_json::from_str(&c.0))
                .transpose()
                .map_err(|_| Error::CursorExpired("invalid folder cursor".into()))?;
            let (page, account) = prior
                .as_ref()
                .map_or((None, None), |(p, a)| (Some(p), Some(a)));
            let (mut result, account) = self
                .folder_page_with_state(folder, page, limit, account)
                .await?;
            result.cursor = SyncCursor(
                serde_json::to_string(&(result.cursor, account))
                    .expect("a page cursor is plain data"),
            );
            Ok(result)
        })
    }

    fn folder_page_with_state<'a>(
        &'a self,
        folder: &'a str,
        from: Option<&'a SyncCursor>,
        limit: usize,
        account: Option<&'a SyncCursor>,
    ) -> BoxFuture<'a, Result<(Changes, Option<SyncCursor>)>> {
        Box::pin(async move {
            self.folder_page_cached(
                folder,
                from,
                limit,
                account,
                &std::collections::HashSet::new(),
            )
            .await
        })
    }

    fn folder_page_cached<'a>(
        &'a self,
        folder: &'a str,
        from: Option<&'a SyncCursor>,
        limit: usize,
        account: Option<&'a SyncCursor>,
        stored: &'a dyn hyperbox_core::contract::source::StoredMessages,
    ) -> BoxFuture<'a, Result<(Changes, Option<SyncCursor>)>> {
        Box::pin(async move {
            let mut slot = self.connection.lock().await;
            let mut c = self.connection(&mut slot).await?;
            let result = sync::folder_page(&mut c, folder, from, limit, account, stored).await;
            Self::settle(&mut slot, c, result)
        })
    }

    fn body<'a>(&'a self, remote_id: &'a str) -> BoxFuture<'a, Result<Vec<u8>>> {
        Box::pin(async move {
            let tag = Tag::of(remote_id);
            let asked = Instant::now();
            // Prefer the first connection when traffic is light. A second visible message
            // can start on its own stream while a slow body holds the first. Under a cap with
            // one reader, it shares the command connection; with none, every body does.
            let mut reader = match self.reader_slots {
                0 => {
                    let mut commands = self.connection.lock().await;
                    return self.shared_body(&mut commands, remote_id, tag).await;
                }
                1 => tokio::select! {
                    biased;
                    first = self.readers[0].lock() => first,
                    mut commands = self.connection.lock() => {
                        return self.shared_body(&mut commands, remote_id, tag).await;
                    }
                },
                _ => tokio::select! {
                    biased;
                    first = self.readers[0].lock() => first,
                    second = self.readers[1].lock() => second,
                },
            };
            debug_fetch::stage(tag, "imap: reader connection wait", Some(asked.elapsed()));
            if reader.share_commands
                && let Ok(mut commands) = self.connection.try_lock()
                && commands.is_some()
            {
                return self.shared_body(&mut commands, remote_id, tag).await;
            }
            let sent = Instant::now();
            let mut session = match self.connection_in(&mut reader.session, Lane::Now).await {
                Ok(session) => session,
                Err(error) if error.is_transient() => {
                    // Share only when the server refused a connection and no body command
                    // was sent. On normal servers sync keeps its own connection available.
                    self.readers_share.store(true, Ordering::Relaxed);
                    let waited = Instant::now();
                    let mut commands = self.connection.lock().await;
                    debug_fetch::stage(
                        tag,
                        "imap: command connection wait",
                        Some(waited.elapsed()),
                    );
                    if commands.is_none() {
                        return Err(error);
                    }
                    reader.share_commands = true;
                    return self.shared_body(&mut commands, remote_id, tag).await;
                }
                Err(error) => return Err(error),
            };
            reader.share_commands = false;
            self.readers_share.store(false, Ordering::Relaxed);
            let result = actions::body(&mut session, remote_id).await;
            debug_fetch::stage(tag, "imap: sign-in and network", Some(sent.elapsed()));
            Self::settle(&mut reader.session, session, result)
        })
    }

    fn prefetch_body<'a>(&'a self, remote_id: &'a str) -> BoxFuture<'a, Result<Vec<u8>>> {
        Box::pin(async move {
            let mut slot = self.connection.lock().await;
            self.read_body(&mut slot, remote_id, Lane::Sync).await
        })
    }

    fn try_prefetch_body<'a>(
        &'a self,
        remote_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>>> {
        Box::pin(async move {
            let Some(mut slot) = self.free_for_background() else {
                return Ok(None);
            };
            self.read_body(&mut slot, remote_id, Lane::Background)
                .await
                .map(Some)
        })
    }

    fn attachment<'a>(
        &'a self,
        remote_id: &'a str,
        part: &'a str,
    ) -> BoxFuture<'a, Result<Vec<u8>>> {
        Box::pin(self.fetch_attachment(remote_id, part))
    }

    /// A download ahead of need uses the one command connection only while sync leaves it
    /// free; IMAP gives no progress inside one FETCH, so it is told once, at the end.
    fn fetch_attachment<'a>(
        &'a self,
        remote_id: &'a str,
        part: &'a str,
        priority: Priority,
        progress: &'a Progress,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>>> {
        Box::pin(async move {
            let (mut slot, lane) = match priority {
                Priority::Now => (self.connection.lock().await, Lane::Now),
                Priority::Background => match self.free_for_background() {
                    Some(slot) => (slot, Lane::Background),
                    None => return Ok(None),
                },
            };
            let mut c = self.connection_in(&mut slot, lane).await?;
            let result = actions::attachment(&mut c, remote_id, part).await;
            let bytes = Self::settle(&mut slot, c, result)?;
            let n = bytes.len() as u64;
            progress(n, n);
            Ok(Some(bytes))
        })
    }

    fn apply<'a>(&'a self, action: &'a Action) -> BoxFuture<'a, Result<Applied>> {
        Box::pin(self.apply_action(action))
    }

    fn mirror_draft<'a>(
        &'a self,
        draft: &'a hyperbox_core::contract::source::DraftMirror,
        raw: Option<&'a [u8]>,
    ) -> BoxFuture<'a, Result<Option<String>>> {
        Box::pin(async move {
            let mut slot = self.connection.lock().await;
            let mut session = self.connection(&mut slot).await?;
            let result = drafts::mirror(&mut session, draft, raw).await;
            Self::settle(&mut slot, session, result)
        })
    }

    fn append<'a>(
        &'a self,
        folder: &'a str,
        raw: &'a [u8],
        flags: Flags,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.append_message(folder, raw, flags))
    }
}

/// Random inputs for fuzz-style tests: bytes from an alphabet of syntax characters, so the
/// parsers see many near-valid shapes. Seeded, so a failure repeats.
#[cfg(test)]
pub(crate) mod fuzz {
    pub(crate) fn inputs(alphabet: &[u8], count: usize) -> Vec<Vec<u8>> {
        let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        (0..count)
            .map(|_| {
                let len = (next() % 200) as usize;
                (0..len)
                    .map(|_| alphabet[(next() % alphabet.len() as u64) as usize])
                    .collect()
            })
            .collect()
    }
}
