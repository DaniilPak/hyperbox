//! Where Account secrets live: the [`Secrets`] trait and an in-memory store for tests
//! ([`MemorySecrets`]). The system keyrings are `secret_service.rs` (Linux), `keychain.rs`
//! (macOS) and `credentials.rs` (Windows).

use std::collections::HashMap;
use std::sync::Mutex;

use hyperbox_core::contract::model::{AccountId, GrantId};
use hyperbox_core::contract::{BoxFuture, Error, Result};

/// What a secret is for. An Account has at most one secret of each kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecretKind {
    /// The Google OAuth refresh token of a Gmail Account.
    RefreshToken,
    /// The Google refresh token for the account’s read-only calendar connection.
    CalendarRefreshToken,
    /// Separate Google grant for saving calendar events.
    CalendarWriteRefreshToken,
    /// The id of the OAuth client that issued [`SecretKind::CalendarRefreshToken`] (not a
    /// secret; it is kept beside the grant, see [`crate::grants`]).
    CalendarRefreshTokenClient,
    /// The id of the OAuth client that issued [`SecretKind::CalendarWriteRefreshToken`].
    CalendarWriteRefreshTokenClient,
    /// The password of an IMAP Account, for IMAP and SMTP.
    Password,
    /// A password for the calendar only (contract v13): an app password scoped to one service.
    CalendarPassword,
    /// The booking service's API key. It belongs to the install,
    /// not to an Account: the app keeps it under [`BOOKING_ACCOUNT`].
    BookingKey,
    /// This install's key for the signature image host. It belongs to the install: the app
    /// keeps it under [`INSTALL_SECRETS`].
    ImageHostKey,
}

/// The id the booking key is kept under: no Account has it (store ids start at 1).
pub const BOOKING_ACCOUNT: AccountId = AccountId(0);
/// The id the install's own secrets are kept under (the booking key's too).
pub const INSTALL_SECRETS: AccountId = BOOKING_ACCOUNT;

impl From<GrantId> for SecretKind {
    fn from(grant: GrantId) -> Self {
        match grant {
            GrantId::Mail => SecretKind::RefreshToken,
            GrantId::CalendarRead => SecretKind::CalendarRefreshToken,
            GrantId::CalendarWrite => SecretKind::CalendarWriteRefreshToken,
        }
    }
}

impl SecretKind {
    /// Every kind that belongs to an Account.
    pub const OF_ACCOUNT: [SecretKind; 7] = [
        SecretKind::Password,
        SecretKind::CalendarPassword,
        SecretKind::RefreshToken,
        SecretKind::CalendarRefreshToken,
        SecretKind::CalendarWriteRefreshToken,
        SecretKind::CalendarRefreshTokenClient,
        SecretKind::CalendarWriteRefreshTokenClient,
    ];

    /// The name in the keyring's attributes and in a Hyperbox file. Never change one: stored
    /// secrets use it.
    pub fn name(self) -> &'static str {
        match self {
            SecretKind::RefreshToken => "refresh-token",
            SecretKind::CalendarRefreshToken => "calendar-refresh-token",
            SecretKind::CalendarWriteRefreshToken => "calendar-write-refresh-token",
            SecretKind::CalendarRefreshTokenClient => "calendar-refresh-token-client",
            SecretKind::CalendarWriteRefreshTokenClient => "calendar-write-refresh-token-client",
            SecretKind::Password => "password",
            SecretKind::CalendarPassword => "calendar-password",
            SecretKind::BookingKey => "booking-api-key",
            SecretKind::ImageHostKey => "image-host-key",
        }
    }
}

/// Account secrets, found by Account and kind. Failures are [`Error::Storage`].
pub trait Secrets: Send + Sync {
    /// Saves `secret`, in place of the one this Account has of this kind.
    fn store<'a>(
        &'a self,
        account: AccountId,
        kind: SecretKind,
        secret: &'a str,
    ) -> BoxFuture<'a, Result<()>>;

    /// `None` when there is none.
    fn load(&self, account: AccountId, kind: SecretKind) -> BoxFuture<'_, Result<Option<String>>>;

    /// Removes it. Removing a secret that is not there is not an error.
    fn delete(&self, account: AccountId, kind: SecretKind) -> BoxFuture<'_, Result<()>>;
}

/// Secrets in memory, for tests and for code that must not touch the keyring.
#[derive(Default)]
pub struct MemorySecrets {
    secrets: Mutex<HashMap<(AccountId, SecretKind), String>>,
}

impl MemorySecrets {
    pub fn new() -> Self {
        Self::default()
    }

    fn with<T>(
        &self,
        f: impl FnOnce(&mut HashMap<(AccountId, SecretKind), String>) -> T,
    ) -> Result<T> {
        let mut secrets = self
            .secrets
            .lock()
            .map_err(|_| Error::Storage("the in-memory secrets are poisoned".into()))?;
        Ok(f(&mut secrets))
    }
}

impl Secrets for MemorySecrets {
    fn store<'a>(
        &'a self,
        account: AccountId,
        kind: SecretKind,
        secret: &'a str,
    ) -> BoxFuture<'a, Result<()>> {
        let result = self.with(|s| {
            s.insert((account, kind), secret.to_owned());
        });
        Box::pin(std::future::ready(result))
    }

    fn load(&self, account: AccountId, kind: SecretKind) -> BoxFuture<'_, Result<Option<String>>> {
        let result = self.with(|s| s.get(&(account, kind)).cloned());
        Box::pin(std::future::ready(result))
    }

    fn delete(&self, account: AccountId, kind: SecretKind) -> BoxFuture<'_, Result<()>> {
        let result = self.with(|s| {
            s.remove(&(account, kind));
        });
        Box::pin(std::future::ready(result))
    }
}
