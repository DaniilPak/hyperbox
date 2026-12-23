//! Booking in the app: the API key in the keyring, the local copy
//! of the host's data, the queue of edits, and the changes feed that the app reads every 60 s
//! while it runs. The screens read [`Snapshot`]s; every call to the service runs on the mail
//! runtime, never on the GUI thread (docs/adr/0008).
//!
//! - Real mode: the service at `HYPERBOX_BOOKING_URL` (else `wire::DEFAULT_URL`); the copy is
//!   `booking.json` in the data folder.
//! - Offline mode (`HYPERBOX_OFFLINE=1`): the copy shows, and every call waits for the network.
//! - Demo mode: the in-memory [`DemoService`]; `HYPERBOX_DEMO_BOOKING=off` starts with booking off.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::Duration;

use hyperbox_auth::{BOOKING_ACCOUNT, SecretKind};
use hyperbox_booking::local::{self, Drained, Fetched, Seen};
use hyperbox_booking::model::*;
use hyperbox_booking::wire::{HttpWire, Reply, Request, Wire, base_url};
use hyperbox_booking::{Client, DemoService, Edit, Failure, Local, demo::DEMO_KEY};
use hyperbox_core::contract::model::{Account, AccountId};
use hyperbox_core::contract::{BoxFuture, Error};
use serde::Serialize;
use tokio::sync::{Mutex, Notify, broadcast, watch};

use super::{MODE, Mode, Service, service};
use access::{Access, Keyring};
use defaults::calendar_kind;
pub(crate) use defaults::new_id;

mod access;
mod defaults;
mod setup;

/// How often the app reads the changes feed and sends waiting edits.
pub(crate) const POLL: Duration = Duration::from_secs(60);
/// Every this many reads of the feed, the whole copy is read again.
const REFRESH_EVERY: u32 = 10;

/// Where booking stands, for the screens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Reach {
    #[default]
    Ok,
    /// The service cannot be reached (or the computer is offline): the copy shows, edits wait.
    Unreachable,
    /// The service is busy: Hyperbox tries again.
    Busy,
    /// The key no longer works: "Sign in again" (recovery by email).
    Auth,
}

/// What the screens show: the local copy and the state of the connection to the service.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Snapshot {
    /// The copy was read (from the file, or the demo): until then the panel shows nothing.
    pub loaded: bool,
    pub on: bool,
    pub reach: Reach,
    pub host: Option<Host>,
    pub connections: Vec<Connection>,
    pub calendars: Vec<CalendarChoice>,
    pub schedules: Vec<Schedule>,
    pub event_types: Vec<EventType>,
    pub bookings: BTreeMap<String, Vec<Booking>>,
    /// The ids of the items whose edits wait for the service ("host", "calendars", ids).
    pub waiting: Vec<String>,
    pub synced_at: Option<String>,
    /// The setup on this computer while booking is not on: the choices and what "Turn on" did.
    pub setup: Option<local::Setup>,
    /// "Turn on" runs or stopped: its step and why it stopped.
    pub turning: Option<Turning>,
    /// Event types of the last time booking was on, which "Turn on" brings back.
    pub kept: usize,
    /// The demo only: the computer is offline (the screens' offline states).
    pub offline: bool,
    /// The last calendar that took new bookings (booking is paused when none does now).
    pub last_target: Option<CalendarChoice>,
    /// The demo can switch states (tests and captures).
    pub demo: bool,
}

/// Where "Turn on" is: 1 reserve the link, 2 copy the calendar access, 3 make the event type.
/// `error`: it stopped at `step`, and why.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Turning {
    pub step: u8,
    pub error: String,
}

/// A booking change for the Notifier ("Lina Haddad booked 30 min call · Thu 14:00").
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Notice {
    pub kind: ChangeKind,
    pub booking: Option<Booking>,
}

/// What a person sees when a call fails: the text, and the field and code it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub text: String,
    pub field: String,
    pub code: String,
}

impl From<Failure> for Refusal {
    fn from(f: Failure) -> Self {
        Self {
            text: f.text().to_owned(),
            field: f.field.unwrap_or_default(),
            code: f.code.unwrap_or_default(),
        }
    }
}

impl Refusal {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            field: String::new(),
            code: String::new(),
        }
    }
}

pub(crate) type Answer<T> = std::result::Result<T, Refusal>;

/// A step of a Google consent that runs in the browser for the events grant.
pub(crate) trait Consent: Send + Sync {
    /// Opens the browser at `url`.
    fn browser(&self, account: AccountId, url: &str);
}

pub(crate) struct Bookings {
    state: Mutex<State>,
    snapshot: watch::Sender<Snapshot>,
    notices: broadcast::Sender<Notice>,
    /// Queued edits the service refused for good: the item's id and why.
    refusals: broadcast::Sender<(String, Refusal)>,
    kick: Notify,
    /// The accounts' calendar access: the keyring and the Google consent.
    access: Arc<dyn Access>,
    /// The demo's service, to switch its state.
    demo: StdMutex<Option<Arc<DemoService>>>,
    /// Desktop notifications for bookings (Settings › Booking).
    pub notify: std::sync::atomic::AtomicBool,
    /// Bookings the host moved here: their "rescheduled" change is not news.
    moved_here: StdMutex<std::collections::HashSet<String>>,
}

struct State {
    local: Local,
    client: Client,
    reach: Reach,
    loaded: bool,
    /// Grows when the copy starts again (turn on, turn off, a new key, the demo's switch): an
    /// answer to a call made before is dropped.
    epoch: u64,
    turning: Option<Turning>,
    /// The demo's "offline" switch.
    offline: bool,
}

static BOOKINGS: OnceLock<Bookings> = OnceLock::new();

/// The app's booking state, read from its file on first use; the loop starts with it.
pub(crate) fn bookings() -> &'static Bookings {
    BOOKINGS.get_or_init(|| {
        let s = service();
        let (wire, demo, local): (Arc<dyn Wire>, _, _) = match MODE.get() {
            Some(Mode::Real { data, offline }) if !s.is_demo() || *offline => {
                let local = Local::open(&data.join("booking.json"));
                let wire: Arc<dyn Wire> = if *offline {
                    Arc::new(Offline)
                } else {
                    match HttpWire::new(&base_url()) {
                        Ok(wire) => Arc::new(wire),
                        Err(_) => Arc::new(Offline),
                    }
                };
                (wire, None, local)
            }
            _ => {
                let now = demo_now(s);
                let on = std::env::var("HYPERBOX_DEMO_BOOKING").ok().as_deref() != Some("off");
                let demo = Arc::new(demo_service(now.unwrap_or(0), on));
                (
                    demo.clone() as Arc<dyn Wire>,
                    Some(demo),
                    Local::memory().at(now),
                )
            }
        };
        let made = Bookings::new(wire, demo, local);
        s.spawn(async { bookings().run().await });
        made
    })
}

/// The demo's "now" for booking: Thursday 2026-11-12 at 14:20 in Berlin, the day the demo
/// calendar opens on (the artboards' week), so today's 11:30 booking is past.
fn demo_now(s: &Service) -> Option<i64> {
    s.now.map(|_| 1_794_489_600_000)
}

fn demo_service(now_ms: i64, on: bool) -> DemoService {
    if on {
        DemoService::signed_up(now_ms)
    } else {
        DemoService::new(now_ms)
    }
}

/// Every call waits for the network (`HYPERBOX_OFFLINE=1`).
struct Offline;

impl Wire for Offline {
    fn send(&self, _: Request) -> BoxFuture<'_, hyperbox_booking::Result<Reply>> {
        Box::pin(std::future::ready(Err(Failure::unreachable())))
    }
}

impl Bookings {
    fn new(wire: Arc<dyn Wire>, demo: Option<Arc<DemoService>>, local: Local) -> Self {
        let mut client = Client::new(wire);
        if demo.is_some() && on_in_demo() {
            client = client.with_key(DEMO_KEY);
        }
        Self {
            state: Mutex::new(State {
                local,
                client,
                reach: Reach::Ok,
                loaded: false,
                epoch: 0,
                turning: None,
                offline: false,
            }),
            snapshot: watch::Sender::new(Snapshot::default()),
            notices: broadcast::channel(16).0,
            refusals: broadcast::channel(16).0,
            kick: Notify::new(),
            access: Arc::new(Keyring::default()),
            demo: StdMutex::new(demo),
            notify: std::sync::atomic::AtomicBool::new(true),
            moved_here: StdMutex::new(Default::default()),
        }
    }

    pub fn watch(&self) -> watch::Receiver<Snapshot> {
        self.snapshot.subscribe()
    }

    pub fn notices(&self) -> broadcast::Receiver<Notice> {
        self.notices.subscribe()
    }

    pub fn refusals(&self) -> broadcast::Receiver<(String, Refusal)> {
        self.refusals.subscribe()
    }

    /// Sends waiting edits and reads the feed now (an edit, the network came back).
    pub fn kick(&self) {
        self.kick.notify_one();
    }

    fn publish(&self, state: &State) {
        let data = &state.local.data;
        let demo = self.demo.lock().map(|d| d.is_some()).unwrap_or(false);
        self.snapshot.send_replace(Snapshot {
            loaded: state.loaded,
            on: state.local.is_on(),
            reach: state.reach,
            host: data.host.clone(),
            connections: data.connections.clone(),
            calendars: data.calendars.clone(),
            schedules: data.schedules.clone(),
            event_types: data.event_types.clone(),
            bookings: data.bookings.clone(),
            waiting: data.queue.iter().map(|e| e.target().to_owned()).collect(),
            synced_at: data.synced_at.clone(),
            setup: data.setup.clone(),
            turning: state.turning.clone(),
            kept: data.kept.len(),
            offline: state.offline,
            last_target: data.last_target.clone(),
            demo,
        });
    }

    fn save(state: &State) {
        if let Err(e) = state.local.save() {
            log::error!("the booking copy was not saved: {e}");
        }
    }

    /// A failed read goes to stderr once per outage (docs/adr/0010 "Errors are visible"), in
    /// the real profile only: the demo and the tools have no desktop side effects.
    fn report(state: &State, failure: &Failure) {
        if state.reach == Reach::Ok && service().desktop_enabled() {
            log::warn!("booking could not read the service: {}", failure.text());
        }
    }

    /// Records how the last call went: the screens show "cannot reach the service" or
    /// "sign in again" from it.
    fn reached(state: &mut State, result: Result<(), &Failure>) {
        state.reach = match result {
            Ok(()) => Reach::Ok,
            Err(f) => match &f.error {
                Error::Auth(_) => Reach::Auth,
                Error::Server { .. } => Reach::Busy,
                Error::Offline(_) => Reach::Unreachable,
                _ => state.reach,
            },
        };
    }

    async fn client(&self) -> Client {
        self.state.lock().await.client.clone()
    }

    /// The client and the epoch its answers belong to.
    async fn begin(&self) -> (Client, u64) {
        let state = self.state.lock().await;
        (state.client.clone(), state.epoch)
    }

    /// The loop: at start (the key from the keyring, a refresh), then every 60 s and at each
    /// kick: the queue, the changes feed, and every 10th time a refresh.
    async fn run(&self) {
        self.load_key().await;
        {
            let mut state = self.state.lock().await;
            state.loaded = true;
            self.publish(&state);
        }
        let mut ticks = 0u32;
        loop {
            let on = self.state.lock().await.local.is_on();
            // A key with no copy (a new profile, a deleted file): read the copy first.
            self.pass(!on || ticks.is_multiple_of(REFRESH_EVERY)).await;
            ticks = ticks.wrapping_add(1);
            tokio::select! {
                _ = tokio::time::sleep(POLL) => {}
                _ = self.kick.notified() => {}
            }
        }
    }

    async fn load_key(&self) {
        let s = service();
        let Some(secrets) = s.secrets.clone() else {
            return;
        };
        if !s.desktop_enabled() {
            return;
        }
        match secrets.load(BOOKING_ACCOUNT, SecretKind::BookingKey).await {
            Ok(Some(key)) => {
                let mut state = self.state.lock().await;
                state.client = state.client.with_key(&key);
            }
            Ok(None) => {
                let mut state = self.state.lock().await;
                // The copy says booking is on, but the key is gone: sign in again.
                if state.local.is_on() {
                    state.reach = Reach::Auth;
                }
            }
            Err(e) => log::warn!("the booking key was not read: {e}"),
        }
    }

    /// One pass of the loop; `refresh`: read the whole copy again.
    pub(crate) async fn pass(&self, refresh: bool) {
        let (client, epoch) = self.begin().await;
        // A setup that has not finished owns the key: the copy must not say "on" before the
        // calendars, the hours and the event type are on the service.
        if !client.has_key() || self.state.lock().await.local.data.setup.is_some() {
            return;
        }
        let drained = self.drain(&client, epoch).await;
        if let Some(waiting) = &drained.waiting {
            let mut state = self.state.lock().await;
            if state.epoch == epoch {
                Self::reached(&mut state, Err(waiting));
                self.publish(&state);
            }
            return;
        }
        let since = self.state.lock().await.local.data.seq;
        let read = local::read_changes(&client, since).await;
        let seen = {
            let mut state = self.state.lock().await;
            if state.epoch != epoch {
                return;
            }
            match read {
                Ok(read) => {
                    Self::reached(&mut state, Ok(()));
                    let seen = state.local.adopt_changes(read);
                    Self::save(&state);
                    self.publish(&state);
                    seen
                }
                Err(failure) => {
                    Self::report(&state, &failure);
                    Self::reached(&mut state, Err(&failure));
                    self.publish(&state);
                    return;
                }
            }
        };
        if refresh || !drained.refused.is_empty() || !seen.is_empty() {
            self.refresh(&client, epoch).await;
        }
        self.tell(seen);
    }

    async fn drain(&self, client: &Client, epoch: u64) -> Drained {
        let mut drained = Drained::default();
        loop {
            let Some(edit) = self.state.lock().await.local.next_edit() else {
                break;
            };
            let answer = local::send(client, &edit).await;
            let mut state = self.state.lock().await;
            if state.epoch != epoch {
                break;
            }
            let go_on = state.local.finish(&edit, answer, &mut drained);
            Self::save(&state);
            self.publish(&state);
            if !go_on {
                break;
            }
        }
        for (edit, failure) in &drained.refused {
            log::warn!(
                "the booking service refused a change of {}: {}",
                edit.target(),
                failure.text()
            );
            let _ = self
                .refusals
                .send((edit.target().to_owned(), failure.clone().into()));
        }
        drained
    }

    async fn refresh(&self, client: &Client, epoch: u64) {
        let fetched: hyperbox_booking::Result<Fetched> = local::fetch(client).await;
        let mut state = self.state.lock().await;
        if state.epoch != epoch {
            return;
        }
        match fetched {
            Ok(fetched) => {
                state.local.adopt(fetched);
                Self::reached(&mut state, Ok(()));
                Self::save(&state);
            }
            Err(failure) => {
                Self::report(&state, &failure);
                Self::reached(&mut state, Err(&failure))
            }
        }
        self.publish(&state);
    }

    /// The bookings that changed: a calendar sync of the account that holds the booking
    /// calendar (the event shows at once) and a notice for each.
    fn tell(&self, seen: Vec<Seen>) {
        if seen.is_empty() {
            return;
        }
        if let Some(account) = self.target_account() {
            service().engine.sync_calendar(account);
        }
        for (change, booking) in seen {
            if change.kind == ChangeKind::Rescheduled
                && self
                    .moved_here
                    .lock()
                    .is_ok_and(|mut moved| moved.remove(&change.booking_id))
            {
                continue;
            }
            let _ = self.notices.send(Notice {
                kind: change.kind,
                booking,
            });
        }
    }

    /// The account of the calendar bookings are added to.
    fn target_account(&self) -> Option<AccountId> {
        let snapshot = self.snapshot.borrow();
        snapshot
            .calendars
            .iter()
            .find(|c| c.target)
            .and_then(|c| c.connection_id.parse().ok())
            .map(AccountId)
    }

    // The screens' calls.

    /// Reads everything again from the service (the screens' "Retry").
    pub async fn reload(&self) {
        let (client, epoch) = self.begin().await;
        if client.has_key() {
            self.drain(&client, epoch).await;
            self.refresh(&client, epoch).await;
        }
    }

    /// Applies an edit to the copy at once and queues it; the loop sends it.
    pub async fn edit(&self, edit: Edit) {
        let mut state = self.state.lock().await;
        state.local.edit(edit);
        Self::save(&state);
        self.publish(&state);
        drop(state);
        self.kick();
    }

    async fn keep_key(&self, key: &str) -> Answer<()> {
        if let Some(secrets) = service().secrets.clone() {
            secrets
                .store(BOOKING_ACCOUNT, SecretKind::BookingKey, key)
                .await
                .map_err(|_| {
                    Refusal::text("Hyperbox could not save the booking key in your keyring.")
                })?;
        }
        Ok(())
    }

    /// "Sign in again" (recovery): the service emails a code to the host's address.
    pub async fn recover(&self, email: &str) -> Answer<()> {
        Ok(self.client().await.recover(email.trim()).await?)
    }

    pub async fn recover_confirm(&self, email: &str, code: &str) -> Answer<()> {
        let client = self.client().await;
        let key = client.recover_confirm(email.trim(), code.trim()).await?;
        self.keep_key(&key).await?;
        self.take_key(&key).await;
        Ok(())
    }

    /// Goes on with `key`, which the keyring has: the booking page of its host is here now.
    pub(crate) async fn take_key(&self, key: &str) {
        {
            let mut state = self.state.lock().await;
            state.client = state.client.with_key(key);
            state.reach = Reach::Ok;
            state.epoch += 1;
        }
        self.reload().await;
    }

    /// Stops a Google consent that waits in the browser.
    pub fn cancel_consent(&self) {
        self.access.cancel();
    }

    /// The calendars of an account's access, as the provider lists them now.
    pub async fn remote_calendars(&self, id: AccountId) -> Answer<Vec<RemoteCalendar>> {
        Ok(self
            .client()
            .await
            .connection_calendars(&id.0.to_string())
            .await?)
    }

    /// A page of bookings from the service; while it cannot be reached, the copy's rows that
    /// match (and `offline`).
    pub async fn bookings(&self, query: BookingQuery) -> Answer<(BookingPage, bool)> {
        let client = self.client().await;
        match client.bookings(&query).await {
            Ok(page) => {
                let mut state = self.state.lock().await;
                if query.q.is_empty() && query.event_type.is_empty() && query.cursor.is_none() {
                    state.local.keep_page(query.view, page.bookings.clone());
                    Self::save(&state);
                }
                Self::reached(&mut state, Ok(()));
                self.publish(&state);
                Ok((page, false))
            }
            Err(f) if f.retries() => {
                let mut state = self.state.lock().await;
                Self::reached(&mut state, Err(&f));
                self.publish(&state);
                let q = query.q.to_lowercase();
                let rows = state
                    .local
                    .data
                    .bookings
                    .get(query.view.name())
                    .into_iter()
                    .flatten()
                    .filter(|b| query.event_type.is_empty() || b.event_type_id == query.event_type)
                    .filter(|b| {
                        q.is_empty()
                            || b.name.to_lowercase().contains(&q)
                            || b.email.to_lowercase().contains(&q)
                    })
                    .cloned()
                    .collect();
                Ok((
                    BookingPage {
                        bookings: rows,
                        cursor: None,
                    },
                    true,
                ))
            }
            Err(f) => Err(f.into()),
        }
    }

    /// One booking: the copy's at once when it has it, else the service's.
    pub async fn booking(&self, id: &str) -> Answer<Booking> {
        let client = self.client().await;
        match client.booking(id).await {
            Ok(booking) => {
                let mut state = self.state.lock().await;
                state.local.put_booking(booking.clone());
                Self::save(&state);
                self.publish(&state);
                Ok(booking)
            }
            Err(f) if f.retries() => self
                .state
                .lock()
                .await
                .local
                .booking(id)
                .cloned()
                .ok_or_else(|| f.into()),
            Err(f) => Err(f.into()),
        }
    }

    /// A host action on a booking: "cancel", "reschedule" (`value`: the new start), "ask"
    /// (ask to reschedule), "approve", "decline", "noShow" ("true"/"false"), "note". `message`
    /// goes to the invitee.
    pub async fn act(&self, id: &str, action: &str, value: &str) -> Answer<Booking> {
        let client = self.client().await;
        if action == "reschedule"
            && let Ok(mut moved) = self.moved_here.lock()
        {
            moved.insert(id.to_owned());
        }
        let answer = match action {
            "cancel" => client.cancel(id, value).await,
            "reschedule" => client.reschedule(id, value).await,
            "ask" => client.ask_reschedule(id, value).await,
            "approve" => client.approve(id, value).await,
            "decline" => client.decline(id, value).await,
            "noShow" => client.update_booking(id, Some(value == "true"), None).await,
            "note" => client.update_booking(id, None, Some(value)).await,
            _ => return Err(Refusal::text("Unknown booking action.")),
        }?;
        let booking = match answer {
            Some(booking) => booking,
            None => client.booking(id).await?,
        };
        let mut state = self.state.lock().await;
        state.local.put_booking(booking.clone());
        Self::save(&state);
        self.publish(&state);
        drop(state);
        if matches!(action, "cancel" | "reschedule" | "approve" | "decline")
            && let Some(account) = self.target_account()
        {
            service().engine.sync_calendar(account);
        }
        Ok(booking)
    }

    pub async fn single_use(&self, event_type: &str) -> Answer<String> {
        Ok(self.client().await.single_use(event_type).await?)
    }

    pub async fn slots(&self, event_type: &str, query: SlotQuery) -> Answer<Slots> {
        Ok(self.client().await.slots(event_type, &query).await?)
    }

    pub async fn one_off(&self, request: OneOff) -> Answer<String> {
        let link = self.client().await.one_off(&request).await?;
        let mut state = self.state.lock().await;
        if !state
            .local
            .data
            .event_types
            .iter()
            .any(|e| e.id == link.event_type.id)
        {
            state.local.data.event_types.push(link.event_type);
        }
        Self::save(&state);
        self.publish(&state);
        Ok(link.url)
    }

    /// Writes the bookings of `view` as CSV to `path`.
    pub async fn export_csv(&self, view: View, path: std::path::PathBuf) -> Answer<String> {
        let bytes = self.client().await.bookings_csv(view).await?;
        let shown = path.display().to_string();
        tokio::task::spawn_blocking(move || std::fs::write(&path, bytes))
            .await
            .map_err(|_| Refusal::text("The file was not saved."))?
            .map_err(|e| Refusal::text(format!("The file was not saved: {}", e.kind())))?;
        Ok(shown)
    }

    pub async fn webhooks(&self) -> Answer<Vec<Webhook>> {
        Ok(self.client().await.webhooks().await?)
    }

    pub async fn put_webhook(&self, hook: Webhook) -> Answer<Webhook> {
        Ok(self.client().await.put_webhook(&hook).await?)
    }

    pub async fn delete_webhook(&self, id: &str) -> Answer<()> {
        Ok(self.client().await.delete_webhook(id).await?)
    }

    pub async fn insights(&self, from: &str, to: &str) -> Answer<Insights> {
        Ok(self.client().await.insights(from, to).await?)
    }

    /// The demo only (tests and captures): "on", "off", "unreachable", "reachable", "offline",
    /// "failAccess" (the calendar access does not reach the service), "calError" (Work's
    /// calendar sign-in expired), "paused" (no calendar holds new bookings), "fresh" (on, just
    /// after setup), "holdAccess" (Turn on waits at the calendar access), "loading", "auth"
    /// (the key no longer works: "Sign in again").
    pub async fn use_demo(&self, name: &str) {
        let Some(old) = self.demo.lock().ok().and_then(|d| d.clone()) else {
            return;
        };
        match name {
            "unreachable" | "reachable" | "offline" => {
                old.set_reachable(name == "reachable");
                old.fail_calls(None);
                self.state.lock().await.offline = name == "offline";
            }
            "failAccess" => old.fail_calls(Some("/api/v1/connections")),
            "holdAccess" => old.hold_calls(Some("/api/v1/connections")),
            "loading" => {
                let mut state = self.state.lock().await;
                state.loaded = false;
                self.publish(&state);
                return;
            }
            "auth" => {
                let mut state = self.state.lock().await;
                state.reach = Reach::Auth;
                self.publish(&state);
                return;
            }
            "calError" => old.break_connection("3"),
            "paused" => {
                let client = self.client().await;
                let _ = client.delete_connection("1").await;
            }
            "on" | "off" | "fresh" => {
                let now = demo_now(service());
                let demo = Arc::new(if name == "fresh" {
                    DemoService::fresh(now.unwrap_or(0))
                } else {
                    demo_service(now.unwrap_or(0), name == "on")
                });
                if let Ok(mut slot) = self.demo.lock() {
                    *slot = Some(demo.clone());
                }
                let mut state = self.state.lock().await;
                state.epoch += 1;
                state.local = Local::memory().at(now);
                state.client = Client::new(demo);
                if name != "off" {
                    state.client = state.client.with_key(DEMO_KEY);
                }
                state.reach = Reach::Ok;
                state.offline = false;
                state.turning = None;
            }
            _ => return,
        }
        let client = self.client().await;
        if client.has_key() {
            self.pass(true).await;
        } else {
            let state = self.state.lock().await;
            self.publish(&state);
        }
    }
}

fn on_in_demo() -> bool {
    std::env::var("HYPERBOX_DEMO_BOOKING").ok().as_deref() != Some("off")
}

/// What booking links start with: the demo's `book.<domain>`, else the service's host.
pub(crate) fn link_base() -> String {
    if service().is_demo() && !matches!(MODE.get(), Some(Mode::Real { offline: true, .. })) {
        return hyperbox_booking::wire::link_base(hyperbox_booking::demo::DEMO_BASE);
    }
    hyperbox_booking::wire::link_base(&base_url())
}

/// The computer's IANA zone ("Europe/Berlin"), else UTC.
pub(crate) fn system_zone() -> String {
    jiff::tz::TimeZone::system()
        .iana_name()
        .unwrap_or("UTC")
        .to_owned()
}

/// The calendar access an account can give the service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Kind {
    /// `own_read_grant`: the calendar reads with a grant of its own, not the mail's.
    Google { own_read_grant: bool },
    CalDav {
        url: String,
        user: String,
        secret: SecretKind,
    },
}

/// The calendar access of an account; the demo's accounts have no calendar record, so the
/// first one shows as Google and the others as CalDAV, as the artboards' accounts.
fn source_kind(s: &Service, account: &Account) -> Option<Kind> {
    calendar_kind(account).or_else(|| {
        s.is_demo().then(|| {
            if account.tone <= 1 {
                Kind::Google {
                    own_read_grant: true,
                }
            } else {
                Kind::CalDav {
                    url: String::new(),
                    user: account.address.clone(),
                    secret: SecretKind::Password,
                }
            }
        })
    })
}

impl Service {
    /// The busy times of one day (`YYYY-MM-DD`, the computer's zone) in every calendar of this
    /// computer, for the setup's drawing: `[{ account, remoteId, start, end }]` in minutes of
    /// that day. Declined and cancelled events, and whole-day ones, do not block (booking.md
    /// rule 2).
    pub(crate) async fn busy_day(&self, date: &str) -> serde_json::Value {
        let Ok(day) = date.parse::<jiff::civil::Date>() else {
            return serde_json::json!([]);
        };
        let zone = jiff::tz::TimeZone::system();
        let (Ok(start), Ok(end)) = (
            day.to_zoned(zone.clone()),
            day.tomorrow().and_then(|d| d.to_zoned(zone.clone())),
        ) else {
            return serde_json::json!([]);
        };
        let (from, to) = (
            start.timestamp().as_millisecond(),
            end.timestamp().as_millisecond(),
        );
        let read = self
            .calendar_read(move |store| {
                let calendars = store.calendars()?;
                let events = store.calendar_events(from, to, "", "")?;
                Ok((calendars, events))
            })
            .await;
        let Ok((calendars, events)) = read else {
            return serde_json::json!([]);
        };
        let minutes = |ms: i64| (ms.clamp(from, to) - from) / 60_000;
        let busy: Vec<serde_json::Value> = events
            .into_iter()
            .filter_map(|(_, event)| {
                let hyperbox_store::calendar::When::Timed { start, end, .. } = event.when else {
                    return None;
                };
                let declined =
                    event.details.response == Some(hyperbox_core::contract::calendar::Rsvp::No);
                if event.details.cancelled || declined {
                    return None;
                }
                let calendar = calendars.iter().find(|c| c.id == event.calendar)?;
                Some(serde_json::json!({
                    "account": calendar.account.0, "remoteId": calendar.remote_id,
                    "start": minutes(start), "end": minutes(end),
                }))
            })
            .collect();
        serde_json::Value::Array(busy)
    }

    /// The accounts whose calendars booking can check, with their calendars from the store:
    /// `[{ id, name, address, tone, kind: "google"|"caldav", calendars: [{ remoteId, name,
    /// primary, writable, shade, colors }] }]`. `colors`: the calendar's own colors in the theme
    /// of `grounds` (as the calendar panel shows it), null for the account's shade. An account
    /// Booking cannot use is left out.
    pub(crate) async fn booking_accounts(&self, grounds: &str) -> serde_json::Value {
        let calendars = self
            .calendar_read(|store| store.calendars())
            .await
            .unwrap_or_default();
        let tones = self
            .accounts_ref()
            .values()
            .map(|a| (a.id, a.tone))
            .collect();
        let colors = crate::calendar_week::colors::colors(
            &calendars,
            crate::calendar_week::colors::grounds(grounds).as_ref(),
            &tones,
        );
        let accounts: Vec<serde_json::Value> = self
            .accounts()
            .into_iter()
            .filter_map(|account| {
                let kind = source_kind(self, &account)?;
                let own: Vec<serde_json::Value> = calendars
                    .iter()
                    .filter(|c| c.account == account.id)
                    .map(|c| {
                        serde_json::json!({
                            "remoteId": c.remote_id, "name": c.name,
                            "primary": c.primary, "writable": c.writable,
                            "shade": c.shade, "colors": colors.of(c.id)["colors"],
                        })
                    })
                    .collect();
                Some(serde_json::json!({
                    "id": account.id.0, "name": account.name, "address": account.address,
                    "tone": account.tone,
                    "kind": match kind { Kind::Google { .. } => "google", Kind::CalDav { .. } => "caldav" },
                    "calendars": own,
                }))
            })
            .collect();
        serde_json::Value::Array(accounts)
    }
}

#[cfg(test)]
mod tests;
