//! Aliases that hide the Account's address (docs/adr/0030), as the engine sees them: the hook
//! that puts the real people back in new mail, and the rule for the From of what leaves.

use hyperbox_core::contract::model::{
    Account, AccountId, Address, Identity, MessageBody, MessageId, MessageMeta,
};
use hyperbox_core::contract::query::{Clause, Query, Term};
use hyperbox_core::contract::store::Store;
use hyperbox_core::contract::{BoxFuture, Error, Result};
use rusqlite::{Connection, params};

use crate::queue::{Db as _, json};
use crate::{Engine, Event, OutboxId, OutboxState};

/// Changes the headers of new mail before the engine saves it. The mail is saved also when
/// the names cannot be found: it never fails.
pub trait MailNames: Send + Sync {
    fn translate<'a>(
        &'a self,
        account: AccountId,
        mails: Vec<&'a mut MessageMeta>,
    ) -> BoxFuture<'a, ()>;
}

/// The addresses an alias answers to: its own, and the ones it had.
fn names(identity: &Identity) -> impl Iterator<Item = &str> {
    let former = identity.hosted.iter().flat_map(|h| &h.former);
    std::iter::once(&identity.address.email)
        .chain(former)
        .map(String::as_str)
}

/// The From of a Message the Account sends: `from` when it is the Account's address or one of
/// its identities (as the Account spells it now), and the Account's address when the Message
/// names none. Another address is refused: a Message must never show an address that the
/// person did not choose. The name stays, except from an alias that hides the person.
pub(crate) fn sender(account: &Account, from: Option<Address>) -> Result<Address> {
    let Some(Address { name, email }) = from.filter(|f| !f.email.trim().is_empty()) else {
        return Ok(Address {
            name: None,
            email: account.address.clone(),
        });
    };
    let wanted = email.trim();
    if account.address.eq_ignore_ascii_case(wanted) {
        return Ok(Address {
            name,
            email: account.address.clone(),
        });
    }
    let identity = account
        .identities
        .iter()
        .find(|i| names(i).any(|n| n.eq_ignore_ascii_case(wanted)))
        .ok_or_else(|| Error::Invalid(gone(wanted)))?;
    Ok(Address {
        name: name.filter(|_| identity.hosted.is_none()),
        email: identity.address.email.clone(),
    })
}

fn gone(address: &str) -> String {
    format!("This account no longer has the address {address}. Choose another sender.")
}

/// The address whose domain a new Message-ID gets: a hidden address must not show there.
pub(crate) fn message_id_address<'a>(account: &'a Account, from: &'a Address) -> &'a str {
    let hidden = account
        .identities
        .iter()
        .any(|i| i.hosted.is_some() && i.address.email == from.email);
    if hidden {
        &from.email
    } else {
        &account.address
    }
}

/// The From addresses (in lower case) whose Messages wait in the Outbox: the service still
/// makes these aliases.
pub(crate) fn pending(account: &Account) -> Vec<String> {
    account
        .identities
        .iter()
        .filter(|i| i.hosted.as_ref().is_some_and(|h| h.service_id.is_none()))
        .flat_map(names)
        .map(str::to_ascii_lowercase)
        .collect()
}

/// The SQL test of an Outbox row whose From is in the JSON array `list` (in lower case).
pub(crate) fn from_sql(list: &str) -> String {
    format!(
        "lower(coalesce(json_extract(outbox.draft, '$.from.email'), ''))
             IN (SELECT value FROM json_each({list}))"
    )
}

/// The aliases that `new` does not have any more: their Messages that wait in the Outbox fail,
/// because they can only leave with an address the person did not choose.
pub(crate) fn fail_gone(
    conn: &Connection,
    old: &Account,
    new: &Account,
) -> Result<Vec<(OutboxId, String)>> {
    let kept: Vec<&str> = new.identities.iter().flat_map(names).collect();
    let mut failed = Vec::new();
    let hosted = old.identities.iter().filter(|i| i.hosted.is_some());
    for address in hosted.flat_map(names) {
        if kept.iter().any(|k| k.eq_ignore_ascii_case(address)) {
            continue;
        }
        let text = gone(address);
        let mut stmt = conn
            .prepare(&format!(
                "UPDATE outbox SET state = 'failed', error = ?1, undo_window = 0, held_ms = NULL
                 WHERE account = ?2 AND state = 'queued' AND {} RETURNING id",
                from_sql("?3")
            ))
            .db()?;
        let list = json(&[address.to_ascii_lowercase()])?;
        let ids = stmt
            .query_map(params![text, new.id.0, list], |r| r.get(0).map(OutboxId))
            .db()?
            .collect::<rusqlite::Result<Vec<_>>>()
            .db()?;
        failed.extend(ids.into_iter().map(|id| (id, text.clone())));
    }
    Ok(failed)
}

/// The stored Messages of the Account with an address of `domain`.
fn with_domain(store: &dyn Store, account: AccountId, domain: &str) -> Result<Vec<MessageId>> {
    let mut found = Vec::new();
    for term in [Term::From(domain.into()), Term::To(domain.into())] {
        let clause = |term| Clause {
            negated: false,
            term,
        };
        let query = Query {
            clauses: vec![clause(Term::Account(account)), clause(term)],
        };
        for thread in store.search_ids(&query)? {
            for (meta, _) in store.thread(thread)? {
                if !found.contains(&meta.id) {
                    found.push(meta.id);
                }
            }
        }
    }
    Ok(found)
}

impl Engine {
    /// Puts the real people back in mail that is stored already, for the service's `domain`: a
    /// computer that got the key after the mail, or a service that did not answer when the mail
    /// came.
    pub async fn translate_stored(&self, account: AccountId, domain: &str) -> Result<()> {
        let Some(hook) = self.inner.names.get().cloned() else {
            return Ok(());
        };
        let domain = domain.to_owned();
        let mut metas = self
            .inner
            .db
            .call(move |s| {
                let ids = with_domain(s.store.as_ref(), account, &domain)?;
                ids.into_iter()
                    .map(|id| s.store.message(id).map(|(_, meta, _)| meta))
                    .collect::<Result<Vec<_>>>()
            })
            .await?;
        let before = metas.clone();
        hook.translate(account, metas.iter_mut().collect()).await;
        let changed: Vec<(MessageMeta, MessageBody)> = metas
            .into_iter()
            .zip(before)
            .filter(|(new, old)| {
                (&new.from, &new.to, &new.cc, &new.reply_to)
                    != (&old.from, &old.to, &old.cc, &old.reply_to)
            })
            // A `missing` body never replaces the stored one.
            .map(|(meta, _)| {
                let missing = MessageBody {
                    missing: true,
                    ..MessageBody::default()
                };
                (meta, missing)
            })
            .collect();
        if changed.is_empty() {
            return Ok(());
        }
        self.inner
            .db
            .call(move |s| {
                // Flags and folders as they are now: the service's answer took some time.
                let fresh = changed
                    .into_iter()
                    .filter_map(|(meta, body)| {
                        let (_, now, _) = s.store.message(meta.id).ok()?;
                        let meta = MessageMeta {
                            from: meta.from,
                            to: meta.to,
                            cc: meta.cc,
                            reply_to: meta.reply_to,
                            ..now
                        };
                        Some((meta, body))
                    })
                    .collect::<Vec<_>>();
                s.store.upsert_messages(&fresh).map(|_| ())
            })
            .await?;
        self.emit(Event::ThreadsChanged { account });
        Ok(())
    }

    /// Changes the headers of new mail from now on: call it before the first
    /// [`Engine::start`].
    pub fn set_mail_names(&self, names: std::sync::Arc<dyn MailNames>) {
        let _ = self.inner.names.set(names);
    }

    pub(crate) fn outbox_failed(&self, account: AccountId, failed: Vec<(OutboxId, String)>) {
        for (id, text) in failed {
            self.emit(Event::Outbox {
                id,
                account,
                state: OutboxState::Failed(text),
            });
        }
    }
}
