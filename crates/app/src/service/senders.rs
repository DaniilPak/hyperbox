//! What the account page saves about sending: the name people see, the aliases and the
//! signatures (`compose::sender` keeps them in the Account). Gmail's own list of send-as
//! addresses fills them for a Google Account.

use hyperbox_core::contract::model::{Account, AccountId};
use hyperbox_core::contract::{Error, Result};

use super::Service;
use crate::compose::rich::Rich;
use crate::compose::sender::{self, EditorSignature};

/// What Gmail's send-as list gives for one address.
pub(crate) struct Imported {
    pub address: String,
    pub name: String,
    pub primary: bool,
    pub signature: String,
}

/// Fills in what the person has not set: the name of the Account's own address, the aliases
/// with their names, and the signatures. Nothing the person set changes. Gives the number of
/// signatures it set.
pub(crate) fn import(account: &mut Account, list: &[Imported]) -> usize {
    let mut signatures = 0;
    for entry in list {
        let own = entry.primary || entry.address.eq_ignore_ascii_case(&account.address);
        if own {
            if sender::sender_name(account).is_none() {
                sender::set_sender_name(account, &entry.name);
            }
        } else {
            let known = sender::addresses(account)
                .into_iter()
                .find(|a| a.email.eq_ignore_ascii_case(&entry.address));
            match known {
                Some(a) if a.name.is_some() => {}
                _ => {
                    if sender::save_identity(account, &entry.address, &entry.name).is_err() {
                        continue;
                    }
                }
            }
        }
        let address = if own {
            account.address.clone()
        } else {
            entry.address.clone()
        };
        if sender::stored_signature(account, &address).is_none() {
            let html = Rich::parse(&entry.signature).editor_html();
            // An empty one is not saved.
            let _ = sender::set_signature(
                account,
                &address,
                EditorSignature {
                    html,
                    for_new: true,
                    for_replies: true,
                    above_quote: true,
                },
            );
            if sender::stored_signature(account, &address).is_some() {
                signatures += 1;
            }
        }
    }
    signatures
}

impl Service {
    /// Changes one Account with `change` and saves it, one change at a time.
    pub(super) async fn change_account(
        &self,
        id: AccountId,
        change: impl FnOnce(&mut Account) -> std::result::Result<(), String>,
    ) -> Result<()> {
        let _changing = self.account_changes.lock().await;
        let mut account = self
            .account(id)
            .ok_or_else(|| Error::NotFound("This account is removed.".into()))?;
        change(&mut account).map_err(Error::Invalid)?;
        self.save_accounts(vec![account]).await
    }

    /// Saves the name people see with the Account's own address; empty removes it.
    pub async fn set_sender_name(&self, id: AccountId, name: &str) -> Result<()> {
        self.change_account(id, |a| {
            sender::set_sender_name(a, name);
            Ok(())
        })
        .await
    }

    /// Adds the alias `email` with `name`, or renames it.
    pub async fn save_identity(&self, id: AccountId, email: &str, name: &str) -> Result<()> {
        self.change_account(id, |a| sender::save_identity(a, email, name))
            .await
    }

    /// Removes the alias `email` and its signature.
    pub async fn remove_identity(&self, id: AccountId, email: &str) -> Result<()> {
        self.change_account(id, |a| {
            sender::remove_identity(a, email);
            Ok(())
        })
        .await
    }

    /// Saves the stored signature of the Account's address `email`, of either form, as it is
    /// (an Undo, a signature an agent made).
    pub async fn save_stored_signature(
        &self,
        id: AccountId,
        email: &str,
        stored: serde_json::Value,
    ) -> Result<()> {
        self.change_account(id, |a| sender::set_stored_signature(a, email, stored))
            .await
    }

    /// Removes the signature of the Account's address `email`.
    pub async fn remove_signature(&self, id: AccountId, email: &str) -> Result<()> {
        self.change_account(id, |a| sender::remove_signature(a, email))
            .await
    }

    /// Sets where the signature of `email` goes (Settings › the account › Signature).
    pub async fn set_signature_switches(
        &self,
        id: AccountId,
        email: &str,
        for_replies: bool,
        above_quote: bool,
    ) -> Result<()> {
        self.change_account(id, |a| {
            sender::set_signature_switches(a, email, for_replies, above_quote)
        })
        .await
    }

    /// Saves the designed signature of the Account's address `email` (its stored form with its
    /// mail HTML, from the signature window).
    pub async fn save_designed_signature(
        &self,
        id: AccountId,
        email: &str,
        stored: serde_json::Value,
    ) -> Result<()> {
        self.change_account(id, |a| sender::set_designed_signature(a, email, stored))
            .await
    }

    /// The text of the last messages the Account sent from `email`, newest first, for the
    /// sent-mail finder (`hyperbox_signature::sent::find`).
    pub async fn sent_bodies(
        &self,
        id: AccountId,
        email: &str,
        limit: usize,
    ) -> Result<Vec<String>> {
        use hyperbox_core::contract::model::FolderRole;
        use hyperbox_core::contract::query::{FolderRef, Query, Term};
        use hyperbox_core::contract::store::Page;
        let email = email.trim().to_lowercase();
        self.read(move |store| {
            let query = Query::default()
                .and(Term::Account(id))
                .and(Term::In(FolderRef::Role(FolderRole::Sent)))
                .and(Term::From(email.clone()));
            let page = Page {
                before: None,
                limit: limit as u32,
            };
            let mut bodies = Vec::new();
            for row in store.threads(&query, page)? {
                for (meta, body) in store.thread(row.id)?.into_iter().rev() {
                    if !meta.from.email.eq_ignore_ascii_case(&email) || body.missing {
                        continue;
                    }
                    let text = match (&body.text, &body.html) {
                        (Some(text), _) => text.clone(),
                        (None, Some(html)) => hyperbox_store::html_to_plain(html),
                        (None, None) => continue,
                    };
                    bodies.push(text);
                    break;
                }
                if bodies.len() >= limit {
                    break;
                }
            }
            Ok(bodies)
        })
        .await
    }

    /// This install's key for the image host (`hbi_` and 32 random bytes in base64url), made on
    /// first use and kept in the keyring.
    pub async fn image_host_key(&self) -> Result<String> {
        use base64::Engine;
        use hyperbox_auth::{INSTALL_SECRETS, SecretKind};
        let secrets = self
            .secrets
            .clone()
            .ok_or_else(|| Error::Storage("Hyperbox has no keyring here.".into()))?;
        if let Some(key) = secrets
            .load(INSTALL_SECRETS, SecretKind::ImageHostKey)
            .await?
        {
            return Ok(key);
        }
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes)
            .map_err(|_| Error::Storage("Hyperbox could not make a key.".into()))?;
        let key = format!(
            "hbi_{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
        );
        secrets
            .store(INSTALL_SECRETS, SecretKind::ImageHostKey, &key)
            .await?;
        Ok(key)
    }

    /// Reads Gmail's send-as addresses of a Google Account and fills in what is not set.
    pub async fn import_gmail_identities(&self, id: AccountId) -> Result<()> {
        let account = self
            .account(id)
            .ok_or_else(|| Error::NotFound("This account is removed.".into()))?;
        let list: Vec<Imported> = self
            .backends
            .gmail_send_as(&account)
            .await?
            .into_iter()
            .map(|s| Imported {
                address: s.address,
                name: s.name,
                primary: s.primary,
                signature: s.signature,
            })
            .collect();
        let mut signatures = 0;
        self.change_account(id, |a| {
            signatures = import(a, &list);
            Ok(())
        })
        .await?;
        // Gmail's signatures count as made in Hyperbox: the snapshot's count includes them.
        for _ in 0..signatures {
            crate::analytics::used(
                hyperbox_analytics::Feature::SignatureCreate,
                hyperbox_analytics::Via::Import,
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::Mode;

    fn entry(address: &str, name: &str, primary: bool, signature: &str) -> Imported {
        Imported {
            address: address.into(),
            name: name.into(),
            primary,
            signature: signature.into(),
        }
    }

    #[test]
    fn gmail_fills_in_only_what_the_person_did_not_set() {
        let mut account = hyperbox_demo::demo_accounts().remove(0);
        account.address = "me@example.com".into();
        sender::save_identity(&mut account, "sales@example.com", "Sales desk").unwrap();
        let list = [
            entry("me@example.com", "Hossam Ahmed", true, "<p>Hossam</p>"),
            entry("help@example.com", "Support", false, ""),
            entry(
                "sales@example.com",
                "Sales",
                false,
                "<div>Sales <b>team</b></div>",
            ),
        ];
        // The empty one is not a signature.
        assert_eq!(import(&mut account, &list), 2);
        assert_eq!(
            sender::sender_name(&account).as_deref(),
            Some("Hossam Ahmed")
        );
        let names: Vec<_> = sender::addresses(&account)
            .into_iter()
            .map(|a| (a.email, a.name.unwrap_or_default()))
            .collect();
        assert_eq!(
            names,
            [
                ("me@example.com".to_string(), "Hossam Ahmed".to_string()),
                ("sales@example.com".into(), "Sales desk".into()),
                ("help@example.com".into(), "Support".into()),
            ]
        );
        assert!(sender::signature(&account, "help@example.com").is_none());
        let sales = sender::signature(&account, "sales@example.com").unwrap();
        assert!(sales.html.contains("<b>team</b>"), "{}", sales.html);

        // A second import changes nothing the person has.
        sender::set_sender_name(&mut account, "Hossam");
        assert_eq!(import(&mut account, &list), 0);
        assert_eq!(sender::sender_name(&account).as_deref(), Some("Hossam"));
        assert_eq!(account.identities.len(), 2);
    }

    #[test]
    fn the_account_page_saves_the_name_aliases_and_signatures() {
        let service = Service::start(&Mode::Demo).unwrap();
        let first = service.accounts()[0].clone();
        service
            .runtime
            .block_on(service.set_sender_name(first.id, " Hossam Ahmed "))
            .unwrap();
        service
            .runtime
            .block_on(service.save_identity(first.id, "help@example.com", "Support"))
            .unwrap();
        service
            .runtime
            .block_on(service.save_stored_signature(
                first.id,
                "help@example.com",
                serde_json::json!({"html": "<p>Support team</p>", "forNew": false}),
            ))
            .unwrap();
        service
            .runtime
            .block_on(service.set_signature_switches(first.id, "help@example.com", false, true))
            .unwrap();
        assert!(matches!(
            service.runtime.block_on(service.set_signature_switches(
                first.id,
                "me@example.org",
                true,
                true
            )),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            service
                .runtime
                .block_on(service.save_identity(first.id, "nobody", "")),
            Err(Error::Invalid(_))
        ));

        let stored = service
            .runtime
            .block_on(service.engine.read(|s| s.accounts()))
            .unwrap()
            .into_iter()
            .find(|a| a.id == first.id)
            .unwrap();
        assert_eq!(stored.settings["demo"], true, "other preferences stay");
        assert_eq!(
            sender::from(&stored, Some("HELP@example.com"))
                .name
                .as_deref(),
            Some("Support")
        );
        assert_eq!(
            sender::from(&stored, None).name.as_deref(),
            Some("Hossam Ahmed")
        );
        let help = sender::signature(&stored, "help@example.com").unwrap();
        assert!(!help.for_new && !help.for_replies && help.above_quote);
        assert_eq!(
            help.design,
            hyperbox_signature::Design::Custom,
            "the first form reads as Custom"
        );

        service
            .runtime
            .block_on(service.remove_identity(first.id, "help@example.com"))
            .unwrap();
        let account = service.account(first.id).unwrap();
        assert!(account.identities.is_empty());
        assert!(sender::signature(&account, "help@example.com").is_none());
    }
}
