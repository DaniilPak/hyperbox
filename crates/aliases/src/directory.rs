//! What each Account knows about its aliases while Hyperbox runs. The aliases come from the
//! Account record, the key from the keyring, and the people from the service when a Message
//! names one that is not known yet.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use hyperbox_core::contract::model::{Account, AccountId, MessageMeta};
use hyperbox_core::contract::source::{MailSubmission, SentCopy};
use hyperbox_core::contract::{BoxFuture, Error, Result};
use tokio::sync::oneshot;

use crate::client::{Client, Contact, Started};
use crate::error::{Failure, Refusal};
use crate::mail::{self, People, Person};

/// New mail does not wait longer than this for the service: it then shows the service's own
/// addresses, and [`Directory::translate`] can put the people in later.
const LEARN_LIMIT: Duration = Duration::from_secs(3);
/// After a failed read of the people, new mail does not wait for the service this long.
const REST: Duration = Duration::from_secs(30);

pub struct Directory {
    client: Client,
    accounts: Mutex<HashMap<AccountId, Known>>,
    /// One read of the people at a time.
    learning: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct Known {
    own: String,
    aliases: Vec<Alias>,
    /// The domains of its aliases, also of an alias that is gone.
    domains: Vec<String>,
    key: Option<String>,
    people: People,
    /// The newest contact it read.
    newest: i64,
    /// Addresses in the service's domain that are nobody's reply address.
    strangers: HashSet<String>,
    /// The last read of the people failed then: some stored mail shows the service's addresses.
    behind: Option<Instant>,
    check: Option<Check>,
}

#[derive(Clone)]
struct Alias {
    id: Option<i64>,
    address: String,
    former: Vec<String>,
    enabled: bool,
}

impl Alias {
    fn has(&self, address: &str) -> bool {
        std::iter::once(&self.address)
            .chain(&self.former)
            .any(|a| a.eq_ignore_ascii_case(address))
    }
}

/// An inbox check that waits for its mail.
struct Check {
    id: String,
    code: oneshot::Sender<String>,
}

impl Directory {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            accounts: Mutex::default(),
            learning: tokio::sync::Mutex::default(),
        }
    }

    /// The service without a key.
    pub fn client(&self) -> &Client {
        &self.client
    }

    fn accounts(&self) -> MutexGuard<'_, HashMap<AccountId, Known>> {
        self.accounts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes the aliases of the Account record as it is now.
    pub fn set_account(&self, account: &Account) {
        let mut accounts = self.accounts();
        let known = accounts.entry(account.id).or_default();
        known.own = account.address.clone();
        known.aliases = account
            .identities
            .iter()
            .filter_map(|i| {
                let hosted = i.hosted.as_ref()?;
                Some(Alias {
                    id: hosted.service_id,
                    address: i.address.email.clone(),
                    former: hosted.former.clone(),
                    enabled: hosted.enabled,
                })
            })
            .collect();
        for alias in &known.aliases {
            let domain = mail::domain(&alias.address);
            if !known.domains.contains(&domain) {
                known.domains.push(domain);
            }
        }
    }

    pub fn set_key(&self, account: AccountId, key: Option<String>) {
        self.accounts().entry(account).or_default().key = key;
    }

    pub fn has_key(&self, account: AccountId) -> bool {
        self.accounts()
            .get(&account)
            .is_some_and(|k| k.key.is_some())
    }

    /// The service for this Account's person.
    pub fn person(&self, account: AccountId) -> crate::Result<Client> {
        match self.accounts().get(&account).and_then(|k| k.key.as_deref()) {
            Some(key) => Ok(self.client.with_key(key)),
            None => Err(Failure::Key),
        }
    }

    pub fn forget(&self, account: AccountId) {
        self.accounts().remove(&account);
    }

    /// Gives the code of `check` when its mail comes to the Account. A newer check ends an older
    /// one.
    pub fn expect(&self, account: AccountId, check: &Started) -> oneshot::Receiver<String> {
        let (code, received) = oneshot::channel();
        self.accounts().entry(account).or_default().check = Some(Check {
            id: check.id.clone(),
            code,
        });
        received
    }

    /// Reads the code of a check mail from its Message-ID (`<check>.<code>@<domain>`). Only a
    /// check that this Account started here counts.
    pub fn take_code(&self, account: AccountId, message_id: &str) -> bool {
        let mut accounts = self.accounts();
        let Some(known) = accounts.get_mut(&account) else {
            return false;
        };
        let code = known.check.as_ref().and_then(|check| {
            let (local, _) = message_id.rsplit_once('@')?;
            local.strip_prefix(&check.id)?.strip_prefix('.')
        });
        let Some(code) = code.filter(|c| !c.is_empty()).map(str::to_owned) else {
            return false;
        };
        if let Some(check) = known.check.take() {
            let _ = check.code.send(code);
        }
        true
    }

    /// Makes new mail of the Account look as if no service were between the people: each reply
    /// address becomes the person it stands for. The code mail of a running check gives its
    /// code, and counts as read: Hyperbox read it.
    pub async fn translate(&self, account: AccountId, mut mails: Vec<&mut MessageMeta>) {
        let waits = |k: &Known| k.check.is_some() || !k.domains.is_empty();
        if !self.accounts().get(&account).is_some_and(waits) {
            return;
        }
        for meta in &mut mails {
            if let Some(id) = meta.message_id.clone()
                && self.take_code(account, &id)
            {
                meta.flags.seen = true;
            }
        }
        let mut wanted = Vec::new();
        for meta in &mut mails {
            wanted.extend(mail::addresses(meta).map(|a| a.email.trim().to_ascii_lowercase()));
        }
        self.learn_soon(account, &wanted).await;
        let accounts = self.accounts();
        let Some(known) = accounts.get(&account) else {
            return;
        };
        let alias = |id: i64| {
            let alias = known.aliases.iter().find(|a| a.id == Some(id))?;
            Some(alias.address.clone())
        };
        for meta in &mut mails {
            mail::from_service(meta, &known.own, &known.people, alias);
        }
    }

    /// [`Directory::learn`] for mail that must not wait long, nor fail.
    async fn learn_soon(&self, account: AccountId, addresses: &[String]) {
        let rests = |k: &Known| k.behind.is_some_and(|at| at.elapsed() < REST);
        if !self.unknown(account, addresses) || self.accounts().get(&account).is_some_and(rests) {
            return;
        }
        let learned = tokio::time::timeout(LEARN_LIMIT, self.learn(account, addresses)).await;
        let failed = !matches!(learned, Ok(Ok(())));
        if failed {
            log::warn!(
                "account {}: the people behind an alias are not known",
                account.0
            );
        }
        if let Some(known) = self.accounts().get_mut(&account) {
            known.behind = failed.then(Instant::now);
        }
    }

    /// The service's domains of an Account whose stored mail still shows its addresses, when it
    /// is time to try again; empty otherwise.
    pub fn behind(&self, account: AccountId) -> Vec<String> {
        let accounts = self.accounts();
        match accounts.get(&account) {
            Some(k) if k.behind.is_some_and(|at| at.elapsed() >= REST) => k.domains.clone(),
            _ => Vec::new(),
        }
    }

    /// The domains of the Account's aliases.
    pub fn domains(&self, account: AccountId) -> Vec<String> {
        let accounts = self.accounts();
        accounts
            .get(&account)
            .map_or(Vec::new(), |k| k.domains.clone())
    }

    /// Whether an address (in lower case) is one of the service that is nobody known here.
    fn unknown(&self, account: AccountId, addresses: &[String]) -> bool {
        let accounts = self.accounts();
        accounts.get(&account).is_some_and(|known| {
            addresses.iter().any(|a| {
                known.domains.contains(&mail::domain(a))
                    && !known.people.contains_key(a)
                    && !known.strangers.contains(a)
                    && !known.aliases.iter().any(|alias| alias.has(a))
            })
        })
    }

    /// Reads the contacts that are newer than the known ones, until it knows `addresses`.
    async fn learn(&self, account: AccountId, addresses: &[String]) -> crate::Result<()> {
        let _one = self.learning.lock().await;
        while self.unknown(account, addresses) {
            let client = self.person(account)?;
            let after = self.accounts().get(&account).map_or(0, |k| k.newest);
            let page = client.people(after).await?;
            if page.is_empty() {
                if let Some(known) = self.accounts().get_mut(&account) {
                    let nobody = |a: &&String| known.domains.contains(&mail::domain(a));
                    let nobody: Vec<_> = addresses.iter().filter(nobody).cloned().collect();
                    known.strangers.extend(nobody);
                }
                break;
            }
            self.remember(account, &page, true);
        }
        Ok(())
    }

    fn remember(&self, account: AccountId, contacts: &[Contact], in_order: bool) {
        let mut accounts = self.accounts();
        let Some(known) = accounts.get_mut(&account) else {
            return;
        };
        for contact in contacts {
            if in_order {
                known.newest = known.newest.max(contact.id);
            }
            known.strangers.remove(&contact.reply.to_ascii_lowercase());
            known.people.insert(
                contact.reply.to_ascii_lowercase(),
                Person {
                    address: contact.address.clone(),
                    alias: contact.alias,
                },
            );
        }
    }

    /// Sends the Account's mail: from an alias through the service, from any other address with
    /// `inner` as it is.
    pub fn submission(
        self: &Arc<Self>,
        account: &Account,
        inner: Arc<dyn MailSubmission>,
    ) -> Arc<dyn MailSubmission> {
        self.set_account(account);
        Arc::new(Submission {
            directory: Arc::clone(self),
            account: account.id,
            inner,
        })
    }

    /// The Message as it leaves, when it is from an alias.
    async fn outgoing(&self, account: AccountId, raw: &[u8]) -> Result<Option<Vec<u8>>> {
        let from = hyperbox_mime::headers::from_address(raw).unwrap_or_default();
        let (own, alias) = {
            let accounts = self.accounts();
            let Some(known) = accounts.get(&account) else {
                return Ok(None);
            };
            if from.eq_ignore_ascii_case(&known.own) {
                return Ok(None);
            }
            match known.aliases.iter().find(|a| a.has(&from)) {
                Some(alias) => (known.own.clone(), alias.clone()),
                // An alias that is gone must not leave as a false sender.
                None if known.domains.contains(&mail::domain(&from)) => {
                    return Err(Failure::Refused(Refusal::NotFound).into());
                }
                None => return Ok(None),
            }
        };
        let Some(id) = alias.id else {
            return Err(Error::Server {
                message: "Hyperbox still makes this alias.".into(),
                retry_after: None,
            });
        };
        if !alias.enabled {
            return Err(Failure::Refused(Refusal::AliasOff).into());
        }
        let people = mail::recipients(raw);
        // An answer to mail that Hyperbox could not translate goes to a reply address already.
        self.learn(account, &people).await?;
        let (replies, people): (Vec<_>, Vec<_>) = {
            let accounts = self.accounts();
            let known = accounts.get(&account);
            people
                .into_iter()
                .partition(|p| known.is_some_and(|k| k.people.contains_key(p)))
        };
        let mut to: HashMap<String, String> = replies.into_iter().map(|r| (r.clone(), r)).collect();
        if !people.is_empty() {
            let contacts = self.person(account)?.write_to(id, &people).await?;
            self.remember(account, &contacts, false);
            to.extend(
                contacts
                    .into_iter()
                    .map(|c| (c.address.to_ascii_lowercase(), c.reply)),
            );
        }
        mail::to_service(raw, &own, &to)
            .map(Some)
            .ok_or_else(|| Failure::Busy(None).into())
    }
}

struct Submission {
    directory: Arc<Directory>,
    account: AccountId,
    inner: Arc<dyn MailSubmission>,
}

impl MailSubmission for Submission {
    fn send<'a>(
        &'a self,
        raw: &'a [u8],
        thread: Option<&'a str>,
    ) -> BoxFuture<'a, Result<SentCopy>> {
        Box::pin(async move {
            match self.directory.outgoing(self.account, raw).await? {
                Some(raw) => self.inner.send(&raw, thread).await,
                None => self.inner.send(raw, thread).await,
            }
        })
    }
}

#[cfg(test)]
mod tests;
