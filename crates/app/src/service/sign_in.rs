//! Browser sign-in, for every OAuth issuer (Google in module `gmail`, Microsoft in module
//! `microsoft`):
//!
//! - One sign-in waits at a time ([`BrowserSignIn`]): until the person cancels, a newer sign-in
//!   replaces it, or the timeout. A cancel counts until the save starts; a save that fails takes
//!   the Account back.
//! - Sign in again ([`Service::reconnect`]): the new grant must be for the same address; the new
//!   refresh token goes to the keyring and the loop resumes.
//! - Tokens: `hyperbox-backends` gives each OAuth Account's loop its token source. A new sign-in
//!   puts new tokens in place ([`Backends::signed_in`]) and wakes the loop.
//!
//! [`Backends::signed_in`]: hyperbox_backends::Backends::signed_in

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use hyperbox_auth::{
    ADMIN_POLICY_ENFORCED, CLIENT_ID_VAR, CLIENT_SECRET_VAR, ClientError, Grant, IssuerId,
    MICROSOFT_CLIENT_ID_VAR, OAuth, SecretKind, Secrets, SignInFailure, Tokens, grants,
    refusal_code,
};
use hyperbox_backends::{ClientUnavailable, signs_in_with_google, signs_in_with_microsoft};
use hyperbox_core::contract::Error;
use hyperbox_core::contract::model::{Account, AccountId, Issuer, MailBackend};
use hyperbox_sync::DEFAULT_POLL;
use tokio::sync::oneshot;

use super::Service;
use super::microsoft::SignedIn;

/// How long a sign-in waits for the browser to come back. Google's pages for an app in Testing
/// add a warning step, so the person gets time to read it.
pub const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// The toast after a sign-in: a new Account, or one signed in again.
pub fn done_text(account: &Account, again: bool) -> String {
    if again {
        format!("{} is signed in again", account.name)
    } else {
        format!("{} added", account.name)
    }
}

/// The browser sign-in of the service, and a Microsoft sign-in that waits for "Add account".
pub(super) struct BrowserSignIn {
    timeout: Duration,
    /// The sign-in that waits now: its number and the sender that cancels it.
    waiting: Mutex<Option<(u64, oneshot::Sender<()>)>>,
    next_sign_in: Mutex<u64>,
    /// A Microsoft sign-in that ended in the browser; the person has not added it yet.
    pub(super) signed_in: Mutex<Option<SignedIn>>,
    /// When the issuer ends an Account's grant, as its last sign-in said
    /// (`refresh_token_expires_in`: Google's grants of an app in Testing).
    grant_ends: Mutex<HashMap<AccountId, SystemTime>>,
}

impl BrowserSignIn {
    /// [`SIGN_IN_TIMEOUT`].
    pub fn system() -> Self {
        Self::with(SIGN_IN_TIMEOUT)
    }

    pub(super) fn with(timeout: Duration) -> Self {
        Self {
            timeout,
            waiting: Mutex::default(),
            next_sign_in: Mutex::default(),
            signed_in: Mutex::default(),
            grant_ends: Mutex::default(),
        }
    }

    /// Notes when the issuer ends the new grant of `account`; `None` forgets an older end.
    pub(super) fn grant_ends_at(&self, account: AccountId, end: Option<SystemTime>) {
        let mut ends = lock(&self.grant_ends);
        match end {
            Some(end) => ends.insert(account, end),
            None => ends.remove(&account),
        };
    }

    /// Cancels the sign-in that waits. `false` when none waits.
    pub fn cancel(&self) -> bool {
        lock(&self.waiting)
            .take()
            .is_some_and(|(_, cancel)| cancel.send(()).is_ok())
    }

    /// Makes this sign-in the one that waits; a sign-in that waited before ends as replaced,
    /// and a Microsoft sign-in that waited for "Add account" is dropped.
    pub(super) fn begin(&self) -> Ticket<'_> {
        let number = {
            let mut next = lock(&self.next_sign_in);
            *next += 1;
            *next
        };
        let (cancel, cancelled) = oneshot::channel();
        *lock(&self.waiting) = Some((number, cancel));
        lock(&self.signed_in).take();
        Ticket {
            sign_in: self,
            number,
            cancelled,
        }
    }

    /// Takes this sign-in's cancel sender, when it is still the one that waits.
    fn end(&self, number: u64) -> Option<oneshot::Sender<()>> {
        let mut waiting = lock(&self.waiting);
        if waiting.as_ref().is_some_and(|(n, _)| *n == number) {
            waiting.take().map(|(_, cancel)| cancel)
        } else {
            None
        }
    }
}

/// One sign-in, from the click until the save. Until [`Ticket::commit`], a cancel, a newer
/// sign-in or the timeout ends it; after that, a cancel has no effect.
pub(super) struct Ticket<'a> {
    sign_in: &'a BrowserSignIn,
    number: u64,
    cancelled: oneshot::Receiver<()>,
}

impl Ticket<'_> {
    /// Runs `work` until it ends, the person cancels, a newer sign-in starts, or the timeout.
    /// A cancel that is already there wins, so the browser does not open after it.
    pub(super) async fn guard<T>(
        &mut self,
        work: impl Future<Output = std::result::Result<T, SignInError>>,
    ) -> std::result::Result<T, SignInError> {
        tokio::select! {
            biased;
            cancel = &mut self.cancelled => Err(match cancel {
                Ok(()) => SignInError::Cancelled,
                Err(_) => SignInError::Replaced,
            }),
            outcome = work => outcome,
            () = tokio::time::sleep(self.sign_in.timeout) => Err(SignInError::TimedOut),
        }
    }

    /// The point after which the sign-in saves. A cancel or a newer sign-in that came first
    /// still wins; from here on `cancel` finds nothing to cancel.
    pub(super) fn commit(mut self) -> std::result::Result<(), SignInError> {
        if self.sign_in.end(self.number).is_some() {
            return Ok(());
        }
        Err(match self.cancelled.try_recv() {
            Ok(()) => SignInError::Cancelled,
            Err(_) => SignInError::Replaced,
        })
    }
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        self.sign_in.end(self.number);
    }
}

/// Why a browser sign-in did not add or fix an Account. [`SignInError::state`] and
/// [`SignInError::text_for`] are what the UI shows.
#[derive(Debug)]
pub enum SignInError {
    /// No client of the issuer, or its file is not private or not readable.
    NotSetUp(ClientError),
    /// The person said no in the browser (or the issuer refused the app); the issuer's reason.
    Denied(String),
    /// The admin of a Google Workspace blocks apps that Google has not verified
    /// (`admin_policy_enforced`).
    AdminPolicy(String),
    /// The person went through the consent but did not allow mail or the email address.
    NotGranted(String),
    /// The issuer refused the client at the code exchange (a wrong client id or secret); the
    /// issuer's reason. A new sign-in cannot fix it.
    BadClient(String),
    /// A sign-in again with another account than the one this Account is.
    WrongAccount {
        expected: String,
        got: String,
    },
    /// This address is an Account already.
    AlreadyAdded(String),
    /// The browser did not come back in time.
    TimedOut,
    /// The person cancelled.
    Cancelled,
    /// A newer sign-in started; that one reports.
    Replaced,
    /// The keyring did not take the grant (journey spec F12).
    Keyring(Error),
    Failed(Error),
}

/// Only [`SignIn::finish`](hyperbox_auth::SignIn::finish) can say that the person refused, so any
/// other error, `Auth` too, is `Failed`.
impl From<Error> for SignInError {
    fn from(e: Error) -> Self {
        SignInError::Failed(e)
    }
}

impl From<ClientUnavailable> for SignInError {
    fn from(e: ClientUnavailable) -> Self {
        match e {
            ClientUnavailable::NotSetUp(e) => SignInError::NotSetUp(e),
            ClientUnavailable::Failed(e) => SignInError::Failed(e),
        }
    }
}

impl From<SignInFailure> for SignInError {
    fn from(failure: SignInFailure) -> Self {
        match failure {
            SignInFailure::Refused(reason)
                if refusal_code(&reason) == Some(ADMIN_POLICY_ENFORCED) =>
            {
                SignInError::AdminPolicy(reason)
            }
            SignInFailure::Refused(reason) => SignInError::Denied(reason),
            SignInFailure::NotGranted(reason) => SignInError::NotGranted(reason),
            SignInFailure::WrongAccount { expected, got } => {
                SignInError::WrongAccount { expected, got }
            }
            SignInFailure::BadClient(reason) => SignInError::BadClient(reason),
            SignInFailure::Other(e) => SignInError::Failed(e),
        }
    }
}

impl SignInError {
    /// The UI state: `noClient`, `badClient`, `denied`, `refusedAdmin`, `partial`,
    /// `wrongAccount`, `duplicate`, `timedOut`, `cancelled`, `replaced`, `offline`, `keyring` or
    /// `failed`.
    pub fn state(&self) -> &'static str {
        match self {
            SignInError::NotSetUp(_) => "noClient",
            SignInError::BadClient(_) => "badClient",
            SignInError::Denied(_) => "denied",
            SignInError::AdminPolicy(_) => "refusedAdmin",
            SignInError::NotGranted(_) => "partial",
            SignInError::WrongAccount { .. } => "wrongAccount",
            SignInError::AlreadyAdded(_) => "duplicate",
            SignInError::TimedOut => "timedOut",
            SignInError::Cancelled => "cancelled",
            SignInError::Replaced => "replaced",
            SignInError::Keyring(_) => "keyring",
            SignInError::Failed(Error::Offline(_)) => "offline",
            SignInError::Failed(_) => "failed",
        }
    }

    /// What happened and the next step, for the person, after a Google sign-in.
    pub fn text(&self) -> String {
        self.text_for(Issuer::Google)
    }

    /// What happened and the next step, for the person, after a sign-in with `issuer`.
    pub fn text_for(&self, issuer: Issuer) -> String {
        let (name, client) = match issuer {
            Issuer::Google => ("Google", format!("{CLIENT_ID_VAR} and {CLIENT_SECRET_VAR}")),
            Issuer::Microsoft => ("Microsoft", MICROSOFT_CLIENT_ID_VAR.to_owned()),
            // No client file: each device registers its own client.
            Issuer::Fastmail => ("Fastmail", String::new()),
        };
        match self {
            SignInError::NotSetUp(ClientError::NotSetUp { file }) => format!(
                "{name} sign-in is not set up. Put the Hyperbox {name} client in {}, then try \
                 again.",
                file.display()
            ),
            SignInError::NotSetUp(ClientError::Exposed { file, .. }) => format!(
                "Other users can read {}. Run chmod 600 on it, then try again.",
                file.display()
            ),
            SignInError::NotSetUp(ClientError::Unreadable { file, reason }) => format!(
                "Hyperbox cannot read {} ({reason}). Fix the file, then try again.",
                file.display()
            ),
            SignInError::BadClient(_) if issuer == Issuer::Fastmail => {
                "Fastmail does not accept this device's Hyperbox client. Try again.".into()
            }
            SignInError::BadClient(_) => format!(
                "{name} does not accept the Hyperbox {name} client. Check {client} in the client \
                 file, then try again."
            ),
            SignInError::AdminPolicy(_) => format!(
                "The admin of your {} blocks apps that {name} has not verified.",
                if issuer == Issuer::Google {
                    "Google Workspace"
                } else {
                    "organization"
                }
            ),
            // The Gmail box of Google's consent was not checked.
            SignInError::NotGranted(_) if issuer == Issuer::Google => {
                "Google did not give Hyperbox access to mail. Sign in again, and check \
                 “Select all”."
                    .into()
            }
            SignInError::Denied(_) | SignInError::NotGranted(_) => match issuer {
                Issuer::Google => "Google did not give Hyperbox access to Gmail. Sign in again, \
                                   and allow access to Gmail and your email address."
                    .into(),
                Issuer::Microsoft | Issuer::Fastmail => format!(
                    "{name} did not give Hyperbox access to your mail. Try again, and allow \
                     access to your mail and your email address."
                ),
            },
            SignInError::WrongAccount { expected, got } => {
                format!("You signed in as {got}. Sign in with {expected} to fix this account.")
            }
            SignInError::AlreadyAdded(_) => "This account is already in Hyperbox.".into(),
            SignInError::TimedOut => match issuer {
                Issuer::Google => "The sign-in took too long. Try again. If Google said \
                                   “Access blocked”, add Gmail with an app password."
                    .into(),
                Issuer::Microsoft | Issuer::Fastmail => {
                    "The sign-in took too long. Try again.".into()
                }
            },
            SignInError::Cancelled | SignInError::Replaced => "Sign-in cancelled.".into(),
            SignInError::Keyring(_) => "Hyperbox keeps your password in the system keyring, but \
                                        no keyring is running. Start one, for example GNOME \
                                        Keyring or KeePassXC."
                .into(),
            SignInError::Failed(Error::Offline(_)) => {
                "You are offline. Connect to the internet.".into()
            }
            // Microsoft's "Need admin approval": the contract's text for it.
            SignInError::Failed(Error::Blocked { reason, .. }) => reason.to_string(),
            SignInError::Failed(_) => "Hyperbox could not finish the sign-in. Try again.".into(),
        }
    }

    /// The error behind a failure, for "Details" (a report); empty for the others.
    pub fn details(&self) -> String {
        match self {
            SignInError::Keyring(e) => e.to_string(),
            SignInError::Failed(Error::Offline(_)) => String::new(),
            // The page that fixes it (the admin-consent page), to give to the admin.
            SignInError::Failed(Error::Blocked { help, .. }) => help.clone().unwrap_or_default(),
            SignInError::Failed(e) => e.to_string(),
            _ => String::new(),
        }
    }
}

/// The log line for a sign-in the issuer refused (the person said no, or a bad client); `None`
/// for the other outcomes. The reason is the auth crate's message: an OAuth error name and
/// AADSTS numbers, never the issuer's description.
pub(super) fn refused_log(issuer: &str, error: &SignInError) -> Option<String> {
    match error {
        SignInError::Denied(reason)
        | SignInError::AdminPolicy(reason)
        | SignInError::NotGranted(reason)
        | SignInError::BadClient(reason) => Some(format!("{issuer} sign-in refused: {reason}")),
        _ => None,
    }
}

impl fmt::Display for SignInError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text())
    }
}

/// The issuer an Account signs in with in the browser, if it does.
pub fn browser_issuer(account: &Account) -> Option<Issuer> {
    if signs_in_with_google(account) {
        Some(Issuer::Google)
    } else if signs_in_with_microsoft(account) {
        Some(Issuer::Microsoft)
    } else {
        None
    }
}

impl Service {
    /// Signs an OAuth Account (Google or Microsoft) in again, after its issuer ended its
    /// grant: the new grant must be for the same address. The new refresh token goes to the
    /// keyring and the loop resumes. Cancel works as for [`Service::add_gmail_account`].
    pub fn reconnect(
        &self,
        id: AccountId,
        browser: impl FnOnce(&str) + Send,
    ) -> impl Future<Output = std::result::Result<Account, SignInError>> + Send {
        let mut ticket = self.sign_in.begin();
        async move {
            let secrets = self.keyring()?;
            let (account, issuer) = self
                .account(id)
                .and_then(|a| browser_issuer(&a).map(|issuer| (a, issuer)))
                .ok_or_else(|| {
                    SignInError::Failed(Error::NotFound(format!(
                        "account {} does not sign in in the browser",
                        id.0
                    )))
                })?;
            // The sign-in checks the address, so the browser page can say when it is another
            // account.
            let expected = Some(account.address.as_str());
            let (oauth, grant, _) = match issuer {
                Issuer::Google => {
                    let gmail_api = account.mail.backend == MailBackend::GmailRest;
                    ticket
                        .guard(self.google_sign_in(gmail_api, expected, expected, browser))
                        .await?
                }
                Issuer::Microsoft => {
                    ticket
                        .guard(self.microsoft_sign_in(expected, None, browser))
                        .await?
                }
                // `browser_issuer` gives no Fastmail yet: its sign-in waits for its artboard.
                Issuer::Fastmail => {
                    return Err(SignInError::Failed(Error::Invalid(
                        "Hyperbox cannot sign in to Fastmail in the browser yet.".into(),
                    )));
                }
            };
            let _changing = self.account_changes.lock().await;
            let account = self
                .account(id)
                .ok_or_else(|| Error::NotFound("This account is removed.".into()))?;
            ticket.commit()?;
            self.reconnected(account, &secrets, oauth, grant).await
        }
    }

    /// Saves the new grant of a signed-in-again Account and resumes its loop.
    async fn reconnected(
        &self,
        account: Account,
        secrets: &Arc<dyn Secrets>,
        oauth: OAuth,
        grant: Grant,
    ) -> std::result::Result<Account, SignInError> {
        let id = account.id;
        // A refresh of the old grant in flight must not write its rotated token over this one.
        self.backends.retire(id).await;
        self.sign_in.grant_ends_at(id, grant.refresh_expires());
        secrets
            .store(id, SecretKind::RefreshToken, grant.refresh_token())
            .await
            .map_err(SignInError::Keyring)?;
        if oauth.profile().issuer == IssuerId::Google {
            self.forget_other_clients(id, secrets.as_ref(), oauth.client_id())
                .await;
        }
        let tokens = Arc::new(Tokens::from_grant(oauth, grant).saving_to(Arc::clone(secrets), id));
        if self.backends.signed_in(id, Arc::clone(&tokens)) {
            self.engine.wake(id);
            // The new grant can fix a block (a Microsoft grant without `Mail.Send` blocks
            // Submit), and `wake` never tries a blocked service (contract v14d).
            for service in self.engine.blocked(id).into_keys() {
                self.engine.retry_service(id, service);
            }
        } else {
            let session = self.session(&account)?;
            self.backends.signed_in(id, tokens);
            self.engine.start(id, session, DEFAULT_POLL)?;
        }
        super::graph_move::after_sign_in(&account);
        Ok(account)
    }

    /// Removes the Account's calendar grants that an earlier Google client issued: Google
    /// refuses them, and the calendar asks for them again. The new mail grant is saved, so a
    /// keyring that fails here only leaves the dead grants for their first refusal.
    async fn forget_other_clients(&self, id: AccountId, secrets: &dyn Secrets, client: &str) {
        let dead = match grants::other_clients(secrets, id, client).await {
            Ok(dead) if dead.is_empty() => return,
            Ok(dead) => dead,
            Err(e) => {
                log::warn!("cannot check the calendar grants: {e}");
                return;
            }
        };
        let calendars = self.backends.calendars();
        calendars.lock_readers().await.retire(id).await;
        calendars.lock_writers().await.retire(id).await;
        for kind in dead {
            if let Err(e) = grants::forget(secrets, id, kind).await {
                log::warn!("cannot remove an old calendar grant: {e}");
            }
        }
    }

    /// Adds a new OAuth Account (id 0 until the store saves it) with its grant and the sync
    /// window of the other Accounts, and starts its loop. A save that fails takes the Account
    /// back.
    pub(super) async fn add_signed_in(
        &self,
        mut account: Account,
        secrets: &Arc<dyn Secrets>,
        oauth: OAuth,
        grant: Grant,
    ) -> std::result::Result<Account, SignInError> {
        self.take_sync_window(&mut account);
        if let Some(pos) = crate::account_order::next_position(self.accounts_ref().values()) {
            account.settings = crate::account_order::with_position(&account.settings, pos);
        }
        let id = self
            .engine
            .add_account(super::adding::pending(&account))
            .await?;
        let account = Account { id, ..account };
        if let Err(e) = self.save_and_start(&account, secrets, oauth, grant).await {
            // A half-added Account would only ask to sign in again, now or after a
            // restart: take it back.
            self.take_back(id, secrets).await;
            return Err(e);
        }
        self.accounts.send_modify(|map| {
            map.insert(id, account.clone());
        });
        Ok(account)
    }

    /// Puts a new Account's grant in the keyring and starts its loop.
    async fn save_and_start(
        &self,
        account: &Account,
        secrets: &Arc<dyn Secrets>,
        oauth: OAuth,
        grant: Grant,
    ) -> std::result::Result<(), SignInError> {
        secrets
            .store(account.id, SecretKind::RefreshToken, grant.refresh_token())
            .await
            .map_err(SignInError::Keyring)?;
        self.sign_in
            .grant_ends_at(account.id, grant.refresh_expires());
        self.engine.update_account(account.clone()).await?;
        let tokens = Tokens::from_grant(oauth, grant).saving_to(Arc::clone(secrets), account.id);
        let session = self.session(account)?;
        self.backends.signed_in(account.id, Arc::new(tokens));
        Ok(self.engine.start(account.id, session, DEFAULT_POLL)?)
    }

    /// Removes a half-added Account and its grant; false when the Account stays.
    pub(super) async fn take_back(&self, id: AccountId, secrets: &Arc<dyn Secrets>) -> bool {
        self.backends.forget(id).await;
        if let Err(e) = secrets.delete(id, SecretKind::RefreshToken).await {
            log::warn!("cannot remove the half-added account's grant: {e}");
        }
        match self.engine.remove_account(id).await {
            Ok(_) => true,
            Err(e) => {
                log::warn!("cannot remove the half-added account: {e}");
                false
            }
        }
    }

    /// When the issuer ends the Account's grant, when its last sign-in in this run said so.
    pub fn grant_end(&self, id: AccountId) -> Option<SystemTime> {
        lock(&self.sign_in.grant_ends).get(&id).copied()
    }

    /// Cancels the browser sign-in that waits, if one does.
    pub fn cancel_sign_in(&self) -> bool {
        self.sign_in.cancel()
    }

    pub(super) fn keyring(&self) -> std::result::Result<Arc<dyn Secrets>, SignInError> {
        self.secrets.clone().ok_or_else(|| {
            SignInError::Failed(Error::Invalid("The demo cannot add accounts.".into()))
        })
    }

    /// The name and color of a new Account: `name` (the address when an Account has that
    /// name), and the first color no Account has (or the next one in turn).
    pub(super) fn new_account_look(&self, address: &str, name: &str) -> (String, u8) {
        let accounts = self.accounts();
        let name = if accounts.iter().any(|a| a.name == name) {
            address
        } else {
            name
        };
        let tone = (1..=4)
            .find(|t| accounts.iter().all(|a| a.tone != *t))
            .unwrap_or((accounts.len() % 4) as u8 + 1);
        (name.to_owned(), tone)
    }
}

/// No code panics while it holds one of these locks, so a poisoned lock holds a whole value.
pub(super) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
