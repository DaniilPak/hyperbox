//! The one move of each existing Microsoft Account on IMAP to Microsoft Graph
//! (docs/adr/0016): the engine lists the Graph mail while IMAP syncs
//! (`Engine::list_for_move`), then switches in one step (`Engine::switch_to_graph`), and the
//! Account's loop starts again on Graph.
//!
//! - Offline or a server fault: the list tries again after a back-off, from its last page.
//! - IMAP work that must go first (queued actions, a send, draft copies): the switch tries
//!   again later; IMAP sends that work in the meantime.
//! - Refused for good (no consent for Graph mail on a grant from before the move to Graph, a mailbox off
//!   Exchange Online): the Account stays on IMAP and syncs as before; the reason goes to the
//!   log, and the move tries again after the next "Sign in again" (which asks for
//!   `Mail.ReadWrite`) or the next start. No screen shows it yet (no artboard).

use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use hyperbox_core::contract::model::{Account, AccountId};
use hyperbox_core::contract::source::{MailSource, RemoteFolder};
use hyperbox_core::contract::{BoxFuture, Error, Result};
use hyperbox_graph::GraphMail;
use hyperbox_sync::{DEFAULT_POLL, KeyListing, KeyPage, MessageKey, Switched};

use super::Service;

/// The first wait after a failed page or a switch that must wait; it doubles up to `LONGEST`.
const FIRST_WAIT: Duration = Duration::from_secs(60);
const LONGEST: Duration = Duration::from_secs(60 * 60);

/// The Graph side of the move: `GraphMail`'s folders and its narrow message list.
pub(super) struct GraphKeys(pub(super) GraphMail);

impl KeyListing for GraphKeys {
    fn folders(&self) -> BoxFuture<'_, Result<Vec<RemoteFolder>>> {
        self.0.folders()
    }

    fn keys<'a>(&'a self, from: Option<&'a str>) -> BoxFuture<'a, Result<KeyPage>> {
        Box::pin(async move {
            let page = self.0.message_keys(from).await?;
            Ok(KeyPage {
                keys: page
                    .keys
                    .into_iter()
                    .map(|k| MessageKey {
                        remote_id: k.remote_id,
                        message_id: k.message_id,
                        folder: k.folder,
                    })
                    .collect(),
                next: page.next,
            })
        })
    }
}

/// The Accounts whose move runs: one move per Account.
static MOVING: Mutex<BTreeSet<AccountId>> = Mutex::new(BTreeSet::new());

/// A new sign-in of a Microsoft Account still on IMAP asks for `Mail.ReadWrite`: the
/// consent its move waited for. The move starts again, unless one runs.
pub(super) fn after_sign_in(account: &Account) {
    if hyperbox_backends::moves_to_graph(account) && super::moves_run() {
        super::service().start_move(account.id);
    }
}

impl Service {
    /// Starts the move of every saved Microsoft Account still on IMAP.
    pub(super) fn start_moves(&'static self) {
        for account in self.accounts() {
            if hyperbox_backends::moves_to_graph(&account) {
                self.start_move(account.id);
            }
        }
    }

    fn start_move(&'static self, id: AccountId) {
        let moving = || MOVING.lock().unwrap_or_else(PoisonError::into_inner);
        if !moving().insert(id) {
            return;
        }
        self.spawn(async move {
            match self.move_to_graph(id).await {
                Ok(()) => log::info!("account {} is on Microsoft Graph", id.0),
                Err(e) => log::warn!("account {} stays on IMAP for now: {e}", id.0),
            }
            moving().remove(&id);
        });
    }

    async fn move_to_graph(&self, id: AccountId) -> Result<()> {
        let mut wait = FIRST_WAIT;
        loop {
            let Some(account) = self.account(id) else {
                return Ok(());
            };
            let listing = GraphKeys(self.backends.graph_move(&account)?);
            match self.engine.list_for_move(id, &listing).await {
                Ok(()) => break,
                Err(e) if e.is_transient() => {
                    tokio::time::sleep(wait).await;
                    wait = (wait * 2).min(LONGEST);
                }
                Err(e) => return Err(e),
            }
        }
        let Some((account, _changing)) = self.switch_account_to_graph(id).await? else {
            return Ok(());
        };
        let session = self.session(&account)?;
        self.engine.start(id, session, DEFAULT_POLL)
    }

    /// Switches `id` from IMAP to Graph and publishes the updated Account under one continuous
    /// `account_changes` lock so concurrent `save_accounts` writers (such as `reorder_accounts`)
    /// cannot read stale pre-Graph state and overwrite the migrated Account back to IMAP.
    async fn switch_account_to_graph(
        &self,
        id: AccountId,
    ) -> Result<Option<(Account, tokio::sync::MutexGuard<'_, ()>)>> {
        let mut wait = FIRST_WAIT;
        let changing = loop {
            let changing = self.account_changes.lock().await;
            if !self.has_account(id) {
                return Ok(None);
            }
            match self.engine.switch_to_graph(id).await? {
                Switched::Done => break changing,
                Switched::Waits(what) => {
                    drop(changing);
                    log::info!("account {}: the move to Graph waits for {what}", id.0);
                    tokio::time::sleep(wait).await;
                    wait = (wait * 2).min(LONGEST);
                }
            }
        };
        let account = self
            .engine
            .read(move |s| s.accounts())
            .await?
            .into_iter()
            .find(|a| a.id == id)
            .ok_or_else(|| Error::NotFound(format!("account {}", id.0)))?;
        self.accounts.send_modify(|map| {
            map.insert(id, account.clone());
        });
        Ok(Some((account, changing)))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use hyperbox_auth::MemorySecrets;
    use hyperbox_conformance::gmail::FakeToken;
    use hyperbox_conformance::graph_mail::{FakeGraphMail, INBOX, TOKEN};
    use hyperbox_core::contract::model::{MailBackend, ProfileId, SubmitBackend};
    use hyperbox_graph::MailboxLimit;
    use hyperbox_imap::ImapSettings;

    use super::*;

    /// The adapter gives the engine Graph's folders and its keys, Message-ID without brackets.
    #[tokio::test]
    async fn graph_keys_list_folders_and_messages() {
        let fake = FakeGraphMail::start().await;
        fake.deliver(INBOX, "g1", "Gate", "2026-11-09T09:00:00Z");
        let mail =
            GraphMail::routed(FakeToken::new(TOKEN), &fake.uri(), &MailboxLimit::new()).unwrap();
        let keys = GraphKeys(mail);
        assert!(
            keys.folders()
                .await
                .unwrap()
                .iter()
                .any(|f| f.remote_id == INBOX)
        );
        let page = keys.keys(None).await.unwrap();
        assert!(page.keys.contains(&MessageKey {
            remote_id: "g1".into(),
            message_id: Some("g1@example.com".into()),
            folder: INBOX.into(),
        }));
    }

    /// A `reorder_accounts` call queued on `account_changes` while `switch_to_graph` runs must
    /// wait until the migrated Graph Account is published to `self.accounts`; otherwise the
    /// reorder clones stale pre-Graph state and overwrites the Account back to IMAP.
    #[test]
    fn concurrent_reorder_cannot_overwrite_migrated_graph_account() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(MemorySecrets::new());
        let service = Arc::new(super::super::tests::real_service(dir.path(), secrets));
        let settings = ImapSettings::from_account(&super::super::tests::imap_account()).unwrap();

        let (ms_id, other_id) = service.runtime.block_on(async {
            let ms = service
                .add_imap_account(
                    "ms@example.com",
                    "Microsoft",
                    ProfileId::Microsoft,
                    settings.clone(),
                    "pw-ms".into(),
                    None,
                    None,
                )
                .await
                .unwrap();
            let other = service
                .add_imap_account(
                    "other@example.com",
                    "Other",
                    ProfileId::Generic,
                    settings,
                    "pw-other".into(),
                    None,
                    None,
                )
                .await
                .unwrap();

            let fake = FakeGraphMail::start().await;
            fake.deliver(INBOX, "g1", "Hello", "2026-11-09T09:00:00Z");
            let mail = GraphMail::routed(FakeToken::new(TOKEN), &fake.uri(), &MailboxLimit::new())
                .unwrap();
            let keys = GraphKeys(mail);
            service.engine.list_for_move(ms.id, &keys).await.unwrap();

            // Hold `account_changes` so the Graph switch and the reorder queue deterministically
            // in FIFO order before either runs.
            let gate = service.account_changes.lock().await;

            let move_ready = Arc::new(tokio::sync::Notify::new());
            let move_service = Arc::clone(&service);
            let move_ready_task = Arc::clone(&move_ready);
            let move_task = tokio::spawn(async move {
                move_ready_task.notify_one();
                move_service
                    .switch_account_to_graph(ms.id)
                    .await
                    .map(|opt| opt.map(|(account, _guard)| account))
            });
            move_ready.notified().await;
            tokio::time::sleep(Duration::from_millis(20)).await;

            let reorder_ready = Arc::new(tokio::sync::Notify::new());
            let reorder_service = Arc::clone(&service);
            let reorder_ready_task = Arc::clone(&reorder_ready);
            let reorder_task = tokio::spawn(async move {
                reorder_ready_task.notify_one();
                reorder_service.reorder_accounts(&[other.id, ms.id]).await
            });
            reorder_ready.notified().await;
            tokio::time::sleep(Duration::from_millis(20)).await;

            drop(gate);

            let (moved, reordered) = tokio::join!(move_task, reorder_task);
            let switched = moved.unwrap().unwrap().expect("account stayed present");
            reordered.unwrap().unwrap();

            assert_eq!(switched.mail.backend, MailBackend::Graph);
            assert_eq!(switched.submit.backend, SubmitBackend::Graph);

            let live_ms = service.account(ms.id).unwrap();
            assert_eq!(live_ms.mail.backend, MailBackend::Graph);
            assert_eq!(live_ms.submit.backend, SubmitBackend::Graph);

            let stored = service.engine.read(|s| s.accounts()).await.unwrap();
            let stored_ms = stored.iter().find(|a| a.id == ms.id).unwrap();
            assert_eq!(stored_ms.mail.backend, MailBackend::Graph);
            assert_eq!(stored_ms.submit.backend, SubmitBackend::Graph);

            let order: Vec<AccountId> = service.accounts().into_iter().map(|a| a.id).collect();
            assert_eq!(order, vec![other.id, ms.id]);

            service.engine.shutdown().await;
            (ms.id, other.id)
        });
        assert_ne!(ms_id, other_id);
        drop(service);
    }
}
