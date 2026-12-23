//! Aliases that hide an Account's address (docs/adr/0030). The aliases live in the Account record
//! (`Identity::hosted`), the device key in the keyring, and the people behind the service's reply
//! addresses in the [`Directory`]. This module makes and changes aliases, and runs the one-time
//! inbox check: the service sends a code to the Account's own inbox, and Hyperbox reads it there.
//!
//! - Real mode: the service at `HYPERBOX_ALIASES_URL`.
//! - Offline mode (`HYPERBOX_OFFLINE=1`): every call waits for the network.
//! - Demo mode: the in-memory [`DemoService`]; `HYPERBOX_DEMO_ALIASES=on` starts with some
//!   aliases, and [`Aliases::use_demo`] switches its state.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use hyperbox_aliases::wire::{HttpWire, Reply, Request, Wire, base_url};
use hyperbox_aliases::{Alias, Client, DemoService, Directory, Failure, Name, Refusal, Started};
use hyperbox_auth::{SecretKind, Secrets};
use hyperbox_core::contract::model::{
    Account, AccountId, Address, FlagChanges, FolderRole, HostedAlias, Identity, MessageMeta,
    ThreadId,
};
use hyperbox_core::contract::query::{Query, Term};
use hyperbox_core::contract::session::Session;
use hyperbox_core::contract::{BoxFuture, Error};
use hyperbox_sync::{AccountState, Event, MailNames};
use serde::Serialize;
use tokio::sync::watch;

use super::{Mode, Service, service};

/// The check says that mail is slow after this, and goes on.
const SLOW: Duration = Duration::from_secs(30);
/// The code did not arrive: the person can ask for a new one. The old one still counts.
const LOST: Duration = Duration::from_secs(10 * 60);
/// The waits between looks for the code mail. A server that pushes needs none of them.
const LOOKS: [u64; 7] = [2, 3, 4, 6, 10, 15, 30];
/// The check looks in Spam too from this look on.
const SPAM_FROM: usize = 2;
const OFFLINE_WAIT: Duration = Duration::from_secs(10);
/// The person sees that the inbox is theirs before the alias takes its place.
const YOURS: Duration = Duration::from_millis(1100);
/// How long after its code the mail itself is looked for, to put it away.
const PUT_AWAY: u32 = 10;

/// Where the setup of an Account's first alias is, for the screens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Step {
    #[default]
    None,
    Check,
    Slow,
    Lost,
    Offline,
    /// The service has a problem or refused: Hyperbox waits for "Try again".
    Problem,
    Yours,
    Ready,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub(crate) struct View {
    /// The inbox is checked: a new alias is one click.
    pub ready: bool,
    pub step: Step,
    /// The alias that the setup makes or made.
    pub address: String,
    /// The name the next alias gets, and its address; empty until the service gave one.
    pub next: Option<Name>,
}

/// What the screens show, by Account id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Snapshot {
    /// The last call did not reach the service.
    pub offline: bool,
    pub accounts: BTreeMap<i64, View>,
}

pub(crate) struct Aliases {
    pub directory: Arc<Directory>,
    demo: Option<Arc<DemoService>>,
    /// The demo's code mail does not arrive.
    demo_slow: std::sync::atomic::AtomicBool,
    snapshot: watch::Sender<Snapshot>,
    /// The setups that run.
    setups: Mutex<HashMap<AccountId, tokio::task::AbortHandle>>,
}

/// Every call waits for the network (`HYPERBOX_OFFLINE=1`).
struct Offline;

impl Wire for Offline {
    fn send(&self, _: Request) -> BoxFuture<'_, hyperbox_aliases::Result<Reply>> {
        Box::pin(std::future::ready(Err(Failure::Offline)))
    }
}

/// New mail shows the people behind the service's reply addresses.
pub(super) struct Names(pub Arc<Directory>);

impl MailNames for Names {
    fn translate<'a>(
        &'a self,
        account: AccountId,
        mails: Vec<&'a mut MessageMeta>,
    ) -> BoxFuture<'a, ()> {
        Box::pin(self.0.translate(account, mails))
    }
}

/// The word that QML turns into a text.
pub(crate) fn code(failure: Failure) -> &'static str {
    match failure {
        Failure::Offline => "offline",
        Failure::Busy(_) => "server",
        Failure::Key => "key",
        Failure::Refused(refusal) => match refusal {
            Refusal::NameTaken => "taken",
            Refusal::NameReserved => "reserved",
            Refusal::NameShort => "short",
            Refusal::NameCharacters => "characters",
            Refusal::AliasUsed => "used",
            Refusal::Full => "full",
            Refusal::TooMany => "many",
            Refusal::Address => "address",
            _ => "server",
        },
    }
}

fn hosted(alias: &Alias) -> HostedAlias {
    HostedAlias {
        service_id: Some(alias.id),
        note: alias.note.clone(),
        enabled: alias.enabled,
        used: alias.used,
        last_used: alias.last_used.map(jiff::Timestamp::as_second),
        former: Vec::new(),
    }
}

fn is_hosted(identity: &Identity, id: i64) -> bool {
    identity.hosted.as_ref().and_then(|h| h.service_id) == Some(id)
}

/// Puts the service's version of `alias` in the Account: at the top when it is new.
fn put(account: &mut Account, alias: &Alias) {
    match account
        .identities
        .iter_mut()
        .find(|i| is_hosted(i, alias.id))
    {
        Some(identity) => renew(identity, alias),
        None => {
            let at = first_hosted(account);
            account.identities.insert(
                at,
                Identity {
                    address: Address {
                        name: None,
                        email: alias.address.clone(),
                    },
                    hosted: Some(hosted(alias)),
                },
            );
        }
    }
}

fn first_hosted(account: &Account) -> usize {
    let first = account.identities.iter().position(|i| i.hosted.is_some());
    first.unwrap_or(account.identities.len())
}

/// The service's version of an alias the Account has. The Outbox and a draft can still name the
/// address it had.
fn renew(identity: &mut Identity, alias: &Alias) {
    let mut former = identity
        .hosted
        .take()
        .map_or(Vec::new(), |hosted| hosted.former);
    if !identity.address.email.eq_ignore_ascii_case(&alias.address) {
        former.push(identity.address.email.clone());
        identity.address.email = alias.address.clone();
    }
    identity.hosted = Some(HostedAlias {
        former,
        ..hosted(alias)
    });
}

/// The Account has exactly the service's aliases, newest first, and the one it still makes.
fn put_all(account: &mut Account, aliases: &[Alias]) {
    account.identities.retain(|i| {
        let id = i.hosted.as_ref().map(|h| h.service_id);
        !matches!(id, Some(Some(id)) if !aliases.iter().any(|a| a.id == id))
    });
    for alias in aliases.iter().rev() {
        put(account, alias);
    }
    // `put` keeps the place of one it knows: order them all as the service does.
    let place = |i: &Identity| match &i.hosted {
        None => (0, 0),
        Some(HostedAlias {
            service_id: None, ..
        }) => (1, 0),
        Some(HostedAlias {
            service_id: Some(id),
            ..
        }) => (2, -id),
    };
    account.identities.sort_by_key(place);
}

/// The alias that Hyperbox still makes: its planned name and its note.
fn planned(account: &Account) -> Option<(String, String)> {
    account.identities.iter().find_map(|i| {
        let hosted = i.hosted.as_ref().filter(|h| h.service_id.is_none())?;
        Some((i.address.email.clone(), hosted.note.clone()))
    })
}

fn is_planned(identity: &Identity) -> bool {
    matches!(&identity.hosted, Some(h) if h.service_id.is_none())
}

fn local(address: &str) -> &str {
    address.split('@').next().unwrap_or_default()
}

fn demo_aliases() -> Vec<Alias> {
    let day = 24 * 60 * 60;
    let used = |ago: i64| jiff::Timestamp::from_second(hyperbox_demo::DEMO_NOW - ago).ok();
    let alias = |id, name: &str, note: &str, enabled, last_used| Alias {
        id,
        address: format!("{name}@{}", hyperbox_aliases::demo::DOMAIN),
        note: note.to_owned(),
        enabled,
        used: true,
        last_used,
    };
    vec![
        alias(4, "lucky.maple31", "Shoe shop", true, used(12 * 60)),
        alias(3, "sam.travel", "Flights and hotels", true, used(day)),
        alias(2, "quiet.comet64", "Newsletters", true, used(3 * day)),
        alias(1, "brave.panda17", "Apartment ads", false, used(9 * day)),
    ]
}

impl Aliases {
    pub(super) fn new(mode: &Mode) -> Self {
        let mut demo = None;
        let wire: Arc<dyn Wire> = match mode {
            Mode::Demo => {
                let seeded = std::env::var("HYPERBOX_DEMO_ALIASES").is_ok_and(|v| v == "on");
                let service = Arc::new(if seeded {
                    DemoService::with_aliases(demo_aliases())
                } else {
                    DemoService::default()
                });
                demo = Some(service.clone());
                service
            }
            Mode::Real { offline: true, .. } => Arc::new(Offline),
            Mode::Real { offline: false, .. } => match HttpWire::new(&base_url()) {
                Ok(wire) => Arc::new(wire),
                Err(_) => Arc::new(Offline),
            },
        };
        Self::with(wire, demo)
    }

    pub(super) fn with(wire: Arc<dyn Wire>, demo: Option<Arc<DemoService>>) -> Self {
        Self {
            directory: Arc::new(Directory::new(Client::new(wire))),
            demo,
            demo_slow: Default::default(),
            snapshot: watch::Sender::new(Snapshot::default()),
            setups: Mutex::default(),
        }
    }

    /// The Account's session, with its mail from an alias going through the service.
    pub(super) fn session(&self, account: &Account, session: Session) -> Session {
        Session {
            submit: self.directory.submission(account, session.submit),
            ..session
        }
    }

    /// Reads the device key of an Account from the keyring.
    pub(super) async fn load_key(&self, id: AccountId, secrets: &dyn Secrets) {
        match secrets.load(id, SecretKind::AliasKey).await {
            Ok(Some(key)) => self.set_key(id, key),
            Ok(None) => {}
            Err(e) => log::warn!("account {}: the key of its aliases: {e}", id.0),
        }
    }

    pub(super) fn set_key(&self, id: AccountId, key: String) {
        self.directory.set_key(id, Some(key));
        self.show(id, |v| v.ready = true);
    }

    pub fn watch(&self) -> watch::Receiver<Snapshot> {
        self.snapshot.subscribe()
    }

    fn show(&self, id: AccountId, change: impl FnOnce(&mut View)) {
        self.snapshot.send_if_modified(|snapshot| {
            let before = snapshot.accounts.get(&id.0).cloned().unwrap_or_default();
            let mut view = before.clone();
            change(&mut view);
            let changed = view != before;
            snapshot.accounts.insert(id.0, view);
            changed
        });
    }

    fn setups(&self) -> MutexGuard<'_, HashMap<AccountId, tokio::task::AbortHandle>> {
        self.setups.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn stop(&self, id: AccountId) {
        if let Some(task) = self.setups().remove(&id) {
            task.abort();
        }
    }

    /// Notes whether the service answered.
    fn heard<T>(&self, id: AccountId, result: hyperbox_aliases::Result<T>) -> Answer<T> {
        let offline = matches!(result, Err(Failure::Offline));
        self.snapshot
            .send_if_modified(|s| std::mem::replace(&mut s.offline, offline) != offline);
        if matches!(result, Err(Failure::Key)) {
            self.directory.set_key(id, None);
            self.show(id, |v| v.ready = false);
        }
        result
    }

    pub(super) fn forget(&self, id: AccountId) {
        self.stop(id);
        self.directory.forget(id);
        self.snapshot
            .send_modify(|s| drop(s.accounts.remove(&id.0)));
    }

    /// The demo only: "online", "offline", "broken", "slow" (no code mail) or "fast".
    pub fn use_demo(&self, state: &str) {
        let Some(demo) = &self.demo else { return };
        match state {
            "slow" | "fast" => self
                .demo_slow
                .store(state == "slow", std::sync::atomic::Ordering::SeqCst),
            _ => {
                demo.set_reachable(state != "offline");
                demo.set_broken(state == "broken");
                self.snapshot.send_if_modified(|s| {
                    std::mem::replace(&mut s.offline, state == "offline") != (state == "offline")
                });
            }
        }
    }

    /// The demo's code mail arrives.
    fn demo_mail(&self, id: AccountId, check: &Started) {
        let slow = self.demo_slow.load(std::sync::atomic::Ordering::SeqCst);
        let Some(mail) = self.demo.as_ref().filter(|_| !slow) else {
            return;
        };
        if let Some(mail) = mail.code_mail(&check.id) {
            self.directory.take_code(id, &mail);
        }
    }
}

pub(crate) type Answer<T> = std::result::Result<T, Failure>;

fn gone(e: Error) -> Failure {
    log::warn!("an alias was not saved: {e}");
    Failure::Busy(None)
}

impl Service {
    /// After the start: the demo's aliases, a setup that an earlier run did not finish, and the
    /// mail that came while the service did not answer.
    pub(super) fn start_aliases(&'static self) {
        let mut events = self.engine.events();
        self.spawn(async move {
            if let Some(demo) = &self.aliases.demo {
                let first = self.accounts().into_iter().min_by_key(|a| a.tone);
                if let Some(account) = first
                    && std::env::var("HYPERBOX_DEMO_ALIASES").is_ok_and(|v| v == "on")
                {
                    let known = Client::new(demo.clone())
                        .with_key(hyperbox_aliases::demo::KEY)
                        .aliases()
                        .await
                        .unwrap_or_default();
                    let _ = self
                        .change_aliases(account.id, |a| put_all(a, &known))
                        .await;
                    let key = hyperbox_aliases::demo::KEY;
                    self.aliases.set_key(account.id, key.to_owned());
                }
            }
            for account in self.accounts() {
                if let Some(secrets) = &self.secrets
                    && !self.aliases.directory.has_key(account.id)
                {
                    self.aliases.load_key(account.id, secrets.as_ref()).await;
                }
                if planned(&account).is_some() {
                    self.run_setup(account.id);
                } else {
                    let _ = self.refresh_aliases(account.id).await;
                }
            }
            loop {
                match events.recv().await {
                    Ok(Event::Account {
                        account,
                        state: AccountState::Idle,
                    }) => {
                        let domains = self.aliases.directory.behind(account);
                        self.translate_stored(account, domains).await;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                    _ => {}
                }
            }
        });
    }

    async fn translate_stored(&self, id: AccountId, domains: Vec<String>) {
        for domain in domains {
            if let Err(e) = self.engine.translate_stored(id, &domain).await {
                log::warn!("account {}: the people behind an alias: {e}", id.0);
            }
        }
    }

    /// Changes the Account's aliases, for the store, the screens and the mail.
    async fn change_aliases(&self, id: AccountId, change: impl FnOnce(&mut Account)) -> Answer<()> {
        let directory = &self.aliases.directory;
        self.change_account(id, |account| {
            let before = account.identities.clone();
            change(account);
            // The mail loop reads the directory as soon as the store has the change.
            if account.identities != before {
                directory.set_account(account);
            }
            Ok(())
        })
        .await
        .map_err(gone)
    }

    /// The name that the next alias gets, asked for before the person needs it.
    pub(crate) async fn suggest_alias(&self, id: AccountId, another: bool) -> Answer<()> {
        let has = |s: &Snapshot| s.accounts.get(&id.0).is_some_and(|v| v.next.is_some());
        if !another && has(&self.aliases.snapshot.borrow()) {
            return Ok(());
        }
        let name = self.aliases.directory.client().suggest().await;
        let name = self.aliases.heard(id, name)?;
        self.aliases.show(id, |v| v.next = Some(name));
        Ok(())
    }

    /// Reads the aliases again: another computer can have changed them.
    pub(crate) async fn refresh_aliases(&self, id: AccountId) -> Answer<()> {
        let Ok(person) = self.aliases.directory.person(id) else {
            return Ok(());
        };
        let aliases = self.aliases.heard(id, person.aliases().await)?;
        let changed = self.account(id).is_some_and(|a| {
            let mut new = a.clone();
            put_all(&mut new, &aliases);
            new.identities != a.identities
        });
        if changed {
            self.change_aliases(id, |a| put_all(a, &aliases)).await?;
        }
        Ok(())
    }

    /// Makes an alias for `note` (a person, a shop or nothing); gives its address.
    pub(crate) async fn make_alias(
        &self,
        id: AccountId,
        name: Option<&str>,
        note: &str,
    ) -> Answer<Alias> {
        let person = self.aliases.directory.person(id)?;
        let mut made = person.make(name, note).await;
        // Someone took the suggested name in the meantime: the person did not choose it.
        let next = self.aliases.snapshot.borrow().accounts.get(&id.0).cloned();
        let suggested = next.and_then(|v| v.next).map(|n| n.name);
        if matches!(made, Err(Failure::Refused(Refusal::NameTaken)))
            && name.is_some()
            && name == suggested.as_deref()
        {
            made = person.make(None, note).await;
        }
        let alias = self.aliases.heard(id, made)?;
        self.change_aliases(id, |a| put(a, &alias)).await?;
        self.aliases.show(id, |v| v.next = None);
        self.spawn(async move {
            let _ = service().suggest_alias(id, false).await;
        });
        Ok(alias)
    }

    /// Changes one alias at the service, then in the Account.
    async fn change_alias(
        &self,
        id: AccountId,
        change: impl AsyncFnOnce(Client) -> hyperbox_aliases::Result<Alias>,
    ) -> Answer<Alias> {
        let person = self.aliases.directory.person(id)?;
        let alias = self.aliases.heard(id, change(person).await)?;
        self.change_aliases(id, |a| put(a, &alias)).await?;
        Ok(alias)
    }

    pub(crate) async fn rename_alias(
        &self,
        id: AccountId,
        alias: i64,
        name: &str,
    ) -> Answer<Alias> {
        self.change_alias(id, async |c| c.rename(alias, name).await)
            .await
    }

    pub(crate) async fn note_alias(&self, id: AccountId, alias: i64, note: &str) -> Answer<Alias> {
        self.change_alias(id, async |c| c.set_note(alias, note).await)
            .await
    }

    /// Who the alias that Hyperbox still makes is for.
    pub(crate) async fn note_planned(&self, id: AccountId, note: &str) -> Answer<()> {
        self.change_aliases(id, |a| {
            let planned = a.identities.iter_mut().find(|i| is_planned(i));
            if let Some(hosted) = planned.and_then(|i| i.hosted.as_mut()) {
                hosted.note = note.to_owned();
            }
        })
        .await
    }

    pub(crate) async fn switch_alias(&self, id: AccountId, alias: i64, on: bool) -> Answer<Alias> {
        self.change_alias(id, async |c| c.set_enabled(alias, on).await)
            .await
    }

    /// Takes back an alias that nobody knows (Undo).
    pub(crate) async fn remove_alias(&self, id: AccountId, alias: i64) -> Answer<()> {
        let person = self.aliases.directory.person(id)?;
        self.aliases.heard(id, person.remove(alias).await)?;
        self.change_aliases(id, |a| a.identities.retain(|i| !is_hosted(i, alias)))
            .await
    }

    /// The person wants their first alias: the Account has it at once, and mail from it waits in
    /// the Outbox until the inbox is checked and the service made it.
    pub(crate) async fn begin_alias(&self, id: AccountId, note: &str) -> Answer<String> {
        self.suggest_alias(id, false).await?;
        let view = self.aliases.snapshot.borrow().accounts.get(&id.0).cloned();
        let next = view.and_then(|v| v.next).ok_or(Failure::Busy(None))?;
        let identity = Identity {
            address: Address {
                name: None,
                email: next.address.clone(),
            },
            hosted: Some(HostedAlias {
                note: note.to_owned(),
                enabled: true,
                ..HostedAlias::default()
            }),
        };
        self.change_aliases(id, |a| {
            a.identities.retain(|i| !is_planned(i));
            a.identities.insert(first_hosted(a), identity);
        })
        .await?;
        self.aliases.show(id, |v| {
            v.next = None;
            v.address = next.address.clone();
        });
        self.run_setup(id);
        Ok(next.address)
    }

    /// "Use my real address": the planned alias goes, and the check with it.
    pub(crate) async fn cancel_alias(&self, id: AccountId) -> Answer<()> {
        self.aliases.stop(id);
        self.aliases.show(id, |v| v.step = Step::None);
        self.change_aliases(id, |a| a.identities.retain(|i| !is_planned(i)))
            .await
    }

    /// Starts the setup of the planned alias, again when it runs already ("Try again").
    pub(crate) fn run_setup(&self, id: AccountId) {
        self.aliases.stop(id);
        let ready = self.aliases.directory.has_key(id);
        let planned = self.account(id).as_ref().and_then(planned);
        let Some((address, _)) = planned else { return };
        self.aliases.show(id, |v| {
            v.address = address;
            v.step = if ready { Step::Yours } else { Step::Check };
        });
        let task = self.spawn(async move { service().setup(id).await });
        self.aliases.setups().insert(id, task);
    }

    async fn setup(&self, id: AccountId) {
        loop {
            match self.set_up(id).await {
                Ok(()) => return,
                Err(Failure::Offline) => {
                    self.aliases.show(id, |v| v.step = Step::Offline);
                    tokio::time::sleep(OFFLINE_WAIT).await;
                }
                Err(e) => {
                    log::warn!("account {}: its first alias: {e:?}", id.0);
                    self.aliases.show(id, |v| v.step = Step::Problem);
                    return;
                }
            }
        }
    }

    async fn set_up(&self, id: AccountId) -> Answer<()> {
        if !self.aliases.directory.has_key(id) {
            self.check_inbox(id).await?;
            self.aliases.show(id, |v| v.step = Step::Yours);
            tokio::time::sleep(YOURS).await;
        }
        let Some((address, note)) = self.account(id).as_ref().and_then(planned) else {
            return Ok(());
        };
        let person = self.aliases.directory.person(id)?;
        let mut made = person.make(Some(local(&address)), &note).await;
        if matches!(made, Err(Failure::Refused(Refusal::NameTaken))) {
            made = person.make(None, &note).await;
        }
        let alias = self.aliases.heard(id, made)?;
        self.change_aliases(id, |a| {
            match a.identities.iter_mut().find(|i| is_planned(i)) {
                Some(identity) => renew(identity, &alias),
                None => put(a, &alias),
            }
            let mut seen = Vec::new();
            // The service gave the same alias before: an earlier run made it.
            a.identities.retain(|i| {
                let id = i.hosted.as_ref().and_then(|h| h.service_id);
                let twice = id.is_some() && seen.contains(&id);
                seen.push(id);
                !twice
            });
        })
        .await?;
        self.aliases.show(id, |v| {
            v.address = alias.address;
            v.step = Step::Ready;
        });
        let _ = self.suggest_alias(id, false).await;
        Ok(())
    }

    /// The one-time check that the inbox is this person's. The code comes by mail, and
    /// [`Names`] reads it when the mail is saved.
    async fn check_inbox(&self, id: AccountId) -> Answer<()> {
        let account = self.account(id).ok_or(Failure::Busy(None))?;
        let directory = &self.aliases.directory;
        let client = directory.client();
        let check = self
            .aliases
            .heard(id, client.start_check(&account.address).await)?;
        self.aliases.show(id, |v| v.step = Step::Check);
        let mut code = directory.expect(id, &check);
        let started = tokio::time::Instant::now();
        let mut looks = 0;
        let code = loop {
            let wait = LOOKS[looks.min(LOOKS.len() - 1)];
            tokio::select! {
                code = &mut code => break code.map_err(|_| Failure::Busy(None))?,
                () = tokio::time::sleep(Duration::from_secs(wait)) => {}
            }
            looks += 1;
            self.aliases.demo_mail(id, &check);
            self.engine.wake(id);
            if looks >= SPAM_FROM {
                self.look_in_spam(id).await;
            }
            let step = match started.elapsed() {
                t if t >= LOST => Step::Lost,
                t if t >= SLOW => Step::Slow,
                _ => continue,
            };
            self.aliases.show(id, |v| v.step = step);
        };
        let finished = self
            .aliases
            .heard(id, client.finish_check(&check, &code).await)?;
        if let Some(secrets) = &self.secrets {
            secrets
                .store(id, SecretKind::AliasKey, &finished.key)
                .await
                .map_err(gone)?;
        }
        self.aliases.set_key(id, finished.key);
        if !finished.aliases.is_empty() {
            self.change_aliases(id, |a| put_all(a, &finished.aliases))
                .await?;
        }
        self.spawn(async move {
            service().put_away(id, check).await;
            let domains = service().aliases.directory.domains(id);
            service().translate_stored(id, domains).await;
        });
        Ok(())
    }

    async fn look_in_spam(&self, id: AccountId) {
        let spam = self.read(move |store| {
            let folders = store.folders(id)?;
            Ok(folders
                .into_iter()
                .find(|f| f.role == Some(FolderRole::Spam)))
        });
        let Ok(Some(folder)) = spam.await else { return };
        if let Err(e) = self.engine.folder_page(id, folder.remote_id, None).await {
            log::info!("account {}: a look in Spam: {e}", id.0);
        }
    }

    /// The code mail did its work: it is read, and it leaves the Inbox.
    async fn put_away(&self, id: AccountId, check: Started) {
        for _ in 0..PUT_AWAY {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let start = format!("{}.", check.id);
            let found = self.engine.read(move |store| {
                let query = Query::default()
                    .and(Term::Account(id))
                    .and(Term::Subject("Hyperbox".into()));
                for thread in store.search_ids(&query)? {
                    for (meta, _) in store.thread(thread)? {
                        let ours = meta.message_id.as_deref();
                        if ours.is_some_and(|m| m.starts_with(&start)) {
                            return Ok(Some((thread, meta)));
                        }
                    }
                }
                Ok(None)
            });
            match found.await {
                Ok(Some((thread, meta))) => return self.archive_code(thread, meta).await,
                Ok(None) => {}
                Err(e) => return log::warn!("account {}: the code mail: {e}", id.0),
            }
        }
    }

    async fn archive_code(&self, thread: ThreadId, meta: MessageMeta) {
        let seen = FlagChanges {
            seen: Some(true),
            ..FlagChanges::default()
        };
        let read = self.engine.set_flags(meta.id, seen).await;
        if let Err(e) = read.and(self.engine.archive(thread).await) {
            // An IMAP Account without an Archive folder keeps it in the Inbox, read.
            log::info!("account {}: the code mail stays: {e}", meta.account.0);
        }
    }

    /// The service forgets this computer when its Account goes.
    pub(super) fn forget_aliases(&self, id: AccountId) {
        if let Ok(person) = self.aliases.directory.person(id) {
            self.spawn(async move {
                if let Err(e) = person.forget_device().await {
                    log::info!("the alias service keeps a removed account's key: {e:?}");
                }
            });
        }
        self.aliases.forget(id);
    }
}

#[cfg(test)]
mod tests;
