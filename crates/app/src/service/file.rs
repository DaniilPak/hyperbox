//! The accounts and sign-ins of a Hyperbox file (docs/adr/0030): what an export reads, and what
//! an import adds. An account that is here keeps everything it has.

use hyperbox_auth::{BOOKING_ACCOUNT, SecretKind};
use hyperbox_core::contract::model::{Account, AccountId};
use hyperbox_core::contract::{Error, Result};
use hyperbox_migrate::file::{AccountRow, Holder, SignIn};
use hyperbox_sync::DEFAULT_POLL;

use super::{Service, adding, free_tone};
use crate::migrate::file::accounts;

/// What became of one account of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Joined {
    /// It is new here.
    Added(AccountId),
    /// It was here already.
    Here(AccountId),
}

impl Joined {
    pub fn id(self) -> AccountId {
        match self {
            Joined::Added(id) | Joined::Here(id) => id,
        }
    }
}

impl Service {
    /// Every sign-in of `list`, and Hyperbox's own booking key, from the keyring.
    pub(crate) async fn sign_ins(&self, list: &[AccountId]) -> Result<Vec<SignIn>> {
        let Some(secrets) = &self.secrets else {
            return Ok(Vec::new());
        };
        let accounts = (list.iter())
            .flat_map(|id| SecretKind::OF_ACCOUNT.map(|kind| (Holder::Account(id.0), *id, kind)));
        let app = (Holder::App, BOOKING_ACCOUNT, SecretKind::BookingKey);
        let mut found = Vec::new();
        for (holder, id, kind) in accounts.chain([app]) {
            if let Some(secret) = secrets.load(id, kind).await? {
                found.push(SignIn {
                    holder,
                    kind: kind.name().to_owned(),
                    secret,
                });
            }
        }
        Ok(found)
    }

    /// Brings one account of a file in. One that is here keeps its servers, sign-in, name,
    /// color and order: it only gets a sender name or signatures it does not have, and the
    /// sign-in when its own is gone from the keyring. A new one is added after the others with
    /// its sign-ins, or without any: then its first sync asks for one.
    pub(crate) async fn join_account(
        &self,
        row: &AccountRow,
        sign_ins: &[SignIn],
    ) -> Result<Joined> {
        let secrets = self
            .secrets
            .clone()
            .ok_or_else(|| Error::Invalid("The demo cannot add accounts.".into()))?;
        if !accounts::usable(row) {
            return Err(Error::Invalid("The address is not valid.".into()));
        }
        let own: Vec<(SecretKind, &str)> = (sign_ins.iter())
            .filter(|s| s.holder == Holder::Account(row.key) && !s.secret.is_empty())
            .filter_map(|s| Some((accounts::secret_kind(&s.kind)?, s.secret.as_str())))
            .collect();
        let _changing = self.account_changes.lock().await;
        let others = self.accounts();
        if let Some(account) = accounts::here(row, &others) {
            let id = account.id;
            let mut filled = account.clone();
            if accounts::fill(&mut filled, row) {
                self.save_accounts(vec![filled]).await?;
            }
            if !own.is_empty() && accounts::same_service(account, row) {
                self.replace_lost_sign_in(id, &own).await?;
            }
            return Ok(Joined::Here(id));
        }

        let tones: Vec<u8> = others.iter().map(|a| a.tone).collect();
        let mut account = accounts::made(row, &others, free_tone(&tones), !own.is_empty());
        if !others.is_empty() {
            self.take_sync_window(&mut account);
        }
        // The first account of an empty Hyperbox starts the file's order.
        let next = crate::account_order::next_position(&others);
        if let Some(position) = next.or(others.is_empty().then_some(0)) {
            account.settings = crate::account_order::with_position(&account.settings, position);
        }
        // Services that this Hyperbox cannot make (a server it does not know) are refused before
        // anything is saved.
        self.backends.build(&account)?;
        let id = self.engine.add_account(adding::pending(&account)).await?;
        let account = Account { id, ..account };
        let mut stored = Ok(());
        for (kind, secret) in &own {
            stored = secrets.store(id, *kind, secret).await;
            if stored.is_err() {
                break;
            }
        }
        let saved = match stored {
            Ok(()) => self.engine.update_account(account.clone()).await,
            Err(e) => Err(e),
        };
        let started = saved.and_then(|()| {
            let session = self.backends.build(&account)?;
            self.engine.start(id, session, DEFAULT_POLL)
        });
        if let Err(e) = started {
            for (kind, _) in &own {
                if let Err(gone) = secrets.delete(id, *kind).await {
                    log::warn!("a sign-in of an account not added stays in the keyring: {gone}");
                }
            }
            if let Err(undo) = self.engine.remove_account(id).await {
                log::warn!("an account that was not added stays until the next start: {undo}");
            }
            return Err(e);
        }
        self.accounts.send_modify(|map| {
            map.insert(id, account);
        });
        Ok(Joined::Added(id))
    }

    /// Stores `own` for the account `id` when the keyring has no sign-in of it at all. A keyring
    /// that does not answer changes nothing.
    async fn replace_lost_sign_in(&self, id: AccountId, own: &[(SecretKind, &str)]) -> Result<()> {
        let Some(secrets) = &self.secrets else {
            return Ok(());
        };
        for kind in SecretKind::OF_ACCOUNT {
            if secrets.load(id, kind).await?.is_some() {
                return Ok(());
            }
        }
        for (kind, secret) in own {
            secrets.store(id, *kind, secret).await?;
        }
        self.engine.wake(id);
        Ok(())
    }

    /// Runs `work` in the service's runtime.
    #[cfg(test)]
    pub(crate) fn block_on<R>(&self, work: impl Future<Output = R>) -> R {
        self.runtime.block_on(work)
    }

    /// The account's calendars, on a connection beside its sync.
    pub(crate) fn calendar_source(
        &self,
        account: &Account,
    ) -> Option<std::sync::Arc<dyn hyperbox_core::contract::calendar::CalendarSource>> {
        self.backends.calendar(account)
    }

    /// Keeps the booking key of a file, when booking is not set up here, and gives it back.
    pub(crate) async fn join_booking(&self, sign_ins: &[SignIn]) -> Result<Option<String>> {
        let Some(secrets) = &self.secrets else {
            return Ok(None);
        };
        let kind = SecretKind::BookingKey;
        let key = (sign_ins.iter())
            .find(|s| s.holder == Holder::App && s.kind == kind.name() && !s.secret.is_empty());
        let Some(key) = key else {
            return Ok(None);
        };
        if secrets.load(BOOKING_ACCOUNT, kind).await?.is_some() {
            return Ok(None);
        }
        secrets.store(BOOKING_ACCOUNT, kind, &key.secret).await?;
        Ok(Some(key.secret.clone()))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use hyperbox_auth::{MemorySecrets, Secrets};
    use hyperbox_core::contract::BoxFuture;

    use super::*;
    use crate::service::tests::{imap_account, real_service};

    fn row(key: i64, address: &str, name: &str) -> AccountRow {
        let account = Account {
            id: AccountId(key),
            address: address.into(),
            name: name.into(),
            ..imap_account()
        };
        accounts::row(&account, false)
    }

    fn password(key: i64, secret: &str) -> SignIn {
        SignIn {
            holder: Holder::Account(key),
            kind: "password".into(),
            secret: secret.into(),
        }
    }

    fn open(dir: &Path) -> (Service, Arc<MemorySecrets>) {
        let secrets = Arc::new(MemorySecrets::new());
        (real_service(dir, secrets.clone()), secrets)
    }

    #[test]
    fn accounts_come_in_with_their_order_and_sign_ins_once() {
        let dir = tempfile::tempdir().unwrap();
        let (s, secrets) = open(dir.path());
        let file = [
            row(9, "zoe@example.com", "Zoe"),
            row(4, "ana@example.com", "Ana"),
        ];
        let sign_ins = [password(9, "z"), password(4, "a")];
        s.runtime.block_on(async {
            for round in 0..2 {
                for row in &file {
                    let joined = s.join_account(row, &sign_ins).await.unwrap();
                    assert_eq!(matches!(joined, Joined::Added(_)), round == 0);
                }
                let names: Vec<_> = s.accounts().into_iter().map(|a| a.name).collect();
                assert_eq!(names, ["Zoe", "Ana"], "in the file's order");
            }
            for (at, secret) in ["z", "a"].iter().enumerate() {
                let id = s.accounts()[at].id;
                let kept = secrets.load(id, SecretKind::Password).await.unwrap();
                assert_eq!(kept.as_deref(), Some(*secret));
            }
            s.engine.shutdown().await;
        });
    }

    /// The owner's rule: what is here is never changed or doubled.
    #[test]
    fn an_account_that_is_here_keeps_all_it_has() {
        let dir = tempfile::tempdir().unwrap();
        let (s, secrets) = open(dir.path());
        s.runtime.block_on(async {
            let first = row(1, "ana@example.com", "Ana");
            let id = s
                .join_account(&first, &[password(1, "mine")])
                .await
                .unwrap()
                .id();
            s.set_sender_name(id, "Ana B").await.unwrap();
            let before = s.accounts();

            let mut other = row(7, "ANA@example.com", "Another name");
            other.tone = 9;
            other.sender_name = Some("Somebody".into());
            other.choices.insert("sync_days".into(), 365.into());
            let joined = s.join_account(&other, &[password(7, "theirs")]).await;
            assert_eq!(joined.unwrap(), Joined::Here(id));
            assert_eq!(s.accounts(), before);
            let stored = s.engine.read(|store| store.accounts()).await.unwrap();
            assert_eq!(stored, before);
            let kept = secrets.load(id, SecretKind::Password).await.unwrap();
            assert_eq!(kept.as_deref(), Some("mine"));

            // The sign-in is gone from the keyring: the file's one replaces it.
            secrets.delete(id, SecretKind::Password).await.unwrap();
            let same = row(7, "ana@example.com", "Ana");
            s.join_account(&same, &[password(7, "theirs")])
                .await
                .unwrap();
            let kept = secrets.load(id, SecretKind::Password).await.unwrap();
            assert_eq!(kept.as_deref(), Some("theirs"));
            s.engine.shutdown().await;
        });
    }

    #[test]
    fn a_booking_key_comes_in_only_when_there_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let (s, secrets) = open(dir.path());
        let key = |secret: &str| SignIn {
            holder: Holder::App,
            kind: SecretKind::BookingKey.name().into(),
            secret: secret.into(),
        };
        s.runtime.block_on(async {
            let one = s.join_booking(&[key("one")]).await.unwrap();
            assert_eq!(one.as_deref(), Some("one"));
            assert_eq!(s.join_booking(&[key("two")]).await.unwrap(), None);
            let kept = secrets.load(BOOKING_ACCOUNT, SecretKind::BookingKey);
            assert_eq!(kept.await.unwrap().as_deref(), Some("one"));
            let out = s.sign_ins(&[]).await.unwrap();
            assert_eq!(out, [key("one")]);
        });
    }

    /// A keyring that is locked: it loads nothing and stores nothing.
    struct Locked;

    impl Secrets for Locked {
        fn store<'a>(
            &'a self,
            _: AccountId,
            _: SecretKind,
            _: &'a str,
        ) -> BoxFuture<'a, Result<()>> {
            Box::pin(async { Err(Error::Storage("locked".into())) })
        }
        fn load(&self, _: AccountId, _: SecretKind) -> BoxFuture<'_, Result<Option<String>>> {
            Box::pin(async { Err(Error::Storage("locked".into())) })
        }
        fn delete(&self, _: AccountId, _: SecretKind) -> BoxFuture<'_, Result<()>> {
            Box::pin(async { Ok(()) })
        }
    }

    #[test]
    fn a_keyring_that_refuses_leaves_no_half_account() {
        let dir = tempfile::tempdir().unwrap();
        let s = real_service(dir.path(), Arc::new(Locked));
        s.runtime.block_on(async {
            let row = row(1, "ana@example.com", "Ana");
            assert!(s.join_account(&row, &[password(1, "x")]).await.is_err());
            assert!(s.accounts().is_empty());
            let stored = s.engine.read(|store| store.accounts()).await.unwrap();
            assert!(stored.is_empty());
            s.engine.shutdown().await;
        });
    }

    /// The system keyring, with every id moved to `self.1`: far from the accounts that the
    /// person's own dev profile has.
    struct Far(hyperbox_auth::SystemSecrets, i64);

    impl Secrets for Far {
        fn store<'a>(
            &'a self,
            id: AccountId,
            kind: SecretKind,
            secret: &'a str,
        ) -> BoxFuture<'a, Result<()>> {
            self.0.store(AccountId(id.0 + self.1), kind, secret)
        }
        fn load(&self, id: AccountId, kind: SecretKind) -> BoxFuture<'_, Result<Option<String>>> {
            self.0.load(AccountId(id.0 + self.1), kind)
        }
        fn delete(&self, id: AccountId, kind: SecretKind) -> BoxFuture<'_, Result<()>> {
            self.0.delete(AccountId(id.0 + self.1), kind)
        }
    }

    /// Sign-ins go out of the system keyring and into it again, as from one computer to
    /// another. Ignored: it writes to the person's keyring, under the dev profile's app ID. Run
    /// it by hand: `cargo test -p hyperbox --lib system_keyring -- --ignored`.
    #[test]
    #[ignore]
    fn sign_ins_go_through_the_system_keyring() {
        let far = |s: &Service, by: i64| {
            let system = s.runtime.block_on(hyperbox_auth::SystemSecrets::connect());
            Arc::new(Far(system.unwrap(), by))
        };
        let (from_dir, to_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let mut from = open(from_dir.path()).0;
        let mut to = open(to_dir.path()).0;
        let (old, new) = (far(&from, 9_990_000), far(&to, 9_980_000));
        from.secrets = Some(old.clone());
        to.secrets = Some(new.clone());
        // As long as a Microsoft token: the Windows keyring keeps it in parts.
        let long = "not-a-real-token".repeat(400);
        let rows = [
            row(1, "ana@example.com", "Ana"),
            row(2, "zoe@example.com", "Zoe"),
        ];
        let file = from.runtime.block_on(async {
            let made = [password(1, "not-a-real-password"), password(2, &long)];
            for row in &rows {
                from.join_account(row, &made).await.unwrap();
            }
            let ids: Vec<_> = from.accounts().iter().map(|a| a.id).collect();
            let file = from.sign_ins(&ids).await.unwrap();
            for id in ids {
                old.delete(id, SecretKind::Password).await.unwrap();
            }
            from.engine.shutdown().await;
            file
        });
        let arrived = to.runtime.block_on(async {
            for row in &rows {
                to.join_account(row, &file).await.unwrap();
            }
            let mut arrived = Vec::new();
            for account in to.accounts() {
                arrived.push(new.load(account.id, SecretKind::Password).await.unwrap());
                new.delete(account.id, SecretKind::Password).await.unwrap();
                let left = new.load(account.id, SecretKind::Password).await.unwrap();
                assert_eq!(left, None, "nothing stays in the keyring");
            }
            to.engine.shutdown().await;
            arrived
        });
        assert_eq!(arrived, [Some("not-a-real-password".into()), Some(long)]);
    }
}
