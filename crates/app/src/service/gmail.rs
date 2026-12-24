//! Gmail Accounts: the Google sign-in (add an Account; sign in again is in module `sign_in`).
//!
//! - Sign-in: [`OAuth::sign_in`] listens on the loopback address; the UI opens the consent
//!   page; the service waits for the redirect, at most [`SIGN_IN_TIMEOUT`], until the person
//!   cancels, or until a newer sign-in replaces it. The granted address comes from the verified
//!   Google identity. A cancel counts until the save starts; a save that fails takes the Account
//!   back.
//! - The Google client comes from the configuration at each sign-in and at launch.
//!
//! [`OAuth::sign_in`]: hyperbox_auth::OAuth::sign_in
//! [`SIGN_IN_TIMEOUT`]: super::SIGN_IN_TIMEOUT

use std::future::Future;

use hyperbox_auth::{Grant, OAuth};
use hyperbox_backends::{SYNC_DAYS, SyncWindow};
use hyperbox_core::contract::model::{
    Account, AccountId, CredentialRef, GrantId, MailSemantics, ProfileId,
};
use hyperbox_imap::setup::gmail_settings;

use super::Service;
#[cfg(test)]
use super::sign_in::{BrowserSignIn, done_text};
use super::sign_in::{SignInError, refused_log};

/// The copy of the steps that are not errors (the Connecting artboard, the F15 toast).
pub const BROWSER_TEXT: &str =
    "Google’s sign-in page is open. Approve access there and you will come straight back here.";
pub const WAITING_TEXT: &str = "Waiting for Google…";

/// A new Gmail Account (id 0 until the store saves it): Gmail over IMAP and SMTP with a Google
/// sign-in, Gmail labels, and the first sync window.
pub(crate) fn google_account(address: String, name: String, tone: u8) -> Account {
    let imap = gmail_settings(&address);
    let (mail, submit) = imap.services(CredentialRef::OAuth {
        grant: GrantId::Mail,
    });
    let mut settings = serde_json::json!({});
    SyncWindow::Days(SYNC_DAYS).apply(&mut settings);
    Account {
        id: AccountId(0),
        address,
        name,
        tone,
        profile: ProfileId::Google,
        identities: Vec::new(),
        mail,
        submit,
        calendar: None,
        semantics: MailSemantics::gmail(),
        settings,
    }
}

/// An Account on the Gmail API, as older Hyperbox versions added them.
#[cfg(test)]
pub(crate) fn gmail_api_account(address: &str, name: &str, tone: u8) -> Account {
    let oauth = CredentialRef::OAuth {
        grant: GrantId::Mail,
    };
    Account {
        mail: hyperbox_core::contract::model::ServiceConfig::new(
            hyperbox_core::contract::model::MailBackend::GmailRest,
            oauth.clone(),
        ),
        submit: hyperbox_core::contract::model::ServiceConfig::new(
            hyperbox_core::contract::model::SubmitBackend::GmailRest,
            oauth,
        ),
        settings: serde_json::json!({}),
        ..google_account(address.into(), name.into(), tone)
    }
}

impl Service {
    /// Adds a Gmail Account: a Google sign-in, the granted address, the refresh token in the
    /// keyring, the Account saved ("Gmail" and the next free color), and its loop started.
    /// `browser` gets the consent page URL once; the UI opens it. `hint`: the address the
    /// person typed, which Google's page offers first; the Account is the one Google returns.
    ///
    /// The sign-in starts in this call, not at the first poll, so a cancel right after it
    /// counts. Until the save, a cancel ends it with `Cancelled`; after that, it has no effect.
    pub fn add_gmail_account(
        &self,
        hint: Option<String>,
        browser: impl FnOnce(&str) + Send,
    ) -> impl Future<Output = std::result::Result<Account, SignInError>> + Send {
        let mut ticket = self.sign_in.begin();
        async move {
            let secrets = self.keyring()?;
            let (oauth, grant, address) = ticket
                .guard(self.google_sign_in(false, None, hint.as_deref(), browser))
                .await?;
            let _changing = self.account_changes.lock().await;
            if self
                .accounts()
                .iter()
                .any(|a| a.address.eq_ignore_ascii_case(&address))
            {
                return Err(SignInError::AlreadyAdded(address));
            }
            ticket.commit()?;
            let (name, tone) = self.new_account_look(&address, "Gmail");
            let account = google_account(address, name, tone);
            self.add_signed_in(account, &secrets, oauth, grant).await
        }
    }

    /// The Google client's ID, which a Workspace admin marks as trusted; empty without a
    /// client. It is in every sign-in link, so it is no secret.
    pub fn google_client_id(&self) -> String {
        self.backends
            .google()
            .map(|google| google.oauth.client_id().to_owned())
            .unwrap_or_default()
    }

    /// Starts a sign-in, gives its page to `browser`, and waits for the grant. The caller's
    /// ticket bounds the wait. `gmail_api`: the Account reads the Gmail API, whose grant has the
    /// legacy Gmail scope. `hint`: the address Google's page offers first.
    pub(super) async fn google_sign_in(
        &self,
        gmail_api: bool,
        expected: Option<&str>,
        hint: Option<&str>,
        browser: impl FnOnce(&str) + Send,
    ) -> std::result::Result<(OAuth, Grant, String), SignInError> {
        let google = self.backends.google()?;
        let mut sign_in = if gmail_api {
            google.oauth.sign_in_for_legacy_gmail().await?
        } else {
            google.oauth.sign_in().await?
        };
        if let Some(address) = hint {
            sign_in = sign_in.hint(address);
        }
        if let Some(address) = expected {
            sign_in = sign_in.expecting(address);
        }
        browser(sign_in.url());
        let grant = sign_in.finish().await.map_err(SignInError::from);
        if let Some(line) = grant.as_ref().err().and_then(|e| refused_log("Google", e)) {
            log::warn!("{line}");
        }
        let grant = grant?;
        let address = google.oauth.verified_email(&grant).await?;
        Ok((google.oauth, grant, address))
    }
}

#[cfg(test)]
pub(super) mod tests {
    //! The Gmail flows against one fake server on 127.0.0.1 (wiremock) that plays Google's
    //! token and userinfo endpoints and the legacy Gmail API. The test reads the consent URL
    //! and calls the loopback listener. Nothing here contacts Google or opens a browser.

    use std::future::Future;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use hyperbox_auth::{
        ClientError, Endpoints, GMAIL_SCOPE, GoogleClient, MICROSOFT, MemorySecrets, OAuthClient,
        SecretKind, Secrets,
    };
    use std::collections::HashMap;

    use hyperbox_backends::{Google, Microsoft, signs_in_with_google};
    use hyperbox_core::contract::Error;
    use hyperbox_core::contract::model::{
        Endpoint, MailBackend, Security, ServiceConfig, Smtp, SubmitBackend,
    };
    use hyperbox_core::contract::store::Store;
    use hyperbox_core::contract::{BoxFuture, Result};
    use hyperbox_store::SqliteStore;
    use hyperbox_sync::{AccountState, DEFAULT_POLL};
    use reqwest::Url;
    use serde_json::json;
    use tokio::runtime::Runtime;
    use tokio::sync::oneshot;
    use wiremock::matchers::{body_string_contains, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    const ADDRESS: &str = "someone@example.com";
    const API: &str = "/gmail/v1/users/me";
    const LONG: Duration = Duration::from_secs(60);

    pub(in crate::service) fn ok(body: serde_json::Value) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(body)
    }

    pub(in crate::service) fn revoked() -> ResponseTemplate {
        ResponseTemplate::new(400).set_body_json(json!({
            "error": "invalid_grant",
            "error_description": "Token has been expired or revoked.",
        }))
    }

    fn access(token: &str) -> ResponseTemplate {
        ok(json!({
            "access_token": token,
            "expires_in": 3599,
            "token_type": "Bearer",
            "scope": format!("{GMAIL_SCOPE} openid https://www.googleapis.com/auth/userinfo.email"),
        }))
    }

    /// The token endpoint trades a sign-in code for `refresh_token`.
    async fn code_exchange(server: &MockServer, refresh_token: &str) {
        trade(
            server,
            sign_in_grant("access-signed-in", refresh_token, 3599),
        )
        .await;
    }

    fn sign_in_grant(access_token: &str, refresh_token: &str, lifetime: u64) -> ResponseTemplate {
        ok(json!({
            "access_token": access_token,
            "expires_in": lifetime,
            "refresh_token": refresh_token,
            "token_type": "Bearer",
            "scope": format!("{GMAIL_SCOPE} openid https://www.googleapis.com/auth/userinfo.email"),
        }))
    }

    /// The token endpoint answers the code exchange with `answer`.
    async fn trade(server: &MockServer, answer: ResponseTemplate) {
        Mock::given(method("POST"))
            .and(path("/token"))
            .and(body_string_contains("grant_type=authorization_code"))
            .respond_with(answer)
            .mount(server)
            .await;
    }

    /// A keyring that reads and deletes, but cannot save (locked, or the service is gone).
    struct LockedKeyring(Arc<MemorySecrets>);

    impl Secrets for LockedKeyring {
        fn store<'a>(
            &'a self,
            _: AccountId,
            _: SecretKind,
            _: &'a str,
        ) -> BoxFuture<'a, Result<()>> {
            Box::pin(async { Err(Error::Storage("the keyring is locked".into())) })
        }

        fn load(
            &self,
            account: AccountId,
            kind: SecretKind,
        ) -> BoxFuture<'_, Result<Option<String>>> {
            self.0.load(account, kind)
        }

        fn delete(&self, account: AccountId, kind: SecretKind) -> BoxFuture<'_, Result<()>> {
            self.0.delete(account, kind)
        }
    }

    /// The token endpoint answers a refresh of `refresh_token` with `answer`.
    async fn refresh(server: &MockServer, refresh_token: &str, answer: ResponseTemplate) {
        Mock::given(method("POST"))
            .and(path("/token"))
            .and(body_string_contains("grant_type=refresh_token"))
            .and(body_string_contains(format!(
                "refresh_token={refresh_token}"
            )))
            .respond_with(answer)
            .mount(server)
            .await;
    }

    async fn userinfo(server: &MockServer, address: &str) {
        verified_address(server, "access-signed-in", address).await;
    }

    async fn verified_address(server: &MockServer, token: &str, address: &str) {
        Mock::given(method("GET"))
            .and(path("/userinfo"))
            .and(wiremock::matchers::header(
                "Authorization",
                format!("Bearer {token}"),
            ))
            .respond_with(ok(json!({ "email": address, "email_verified": true })))
            .mount(server)
            .await;
    }

    /// Legacy REST accounts still read their saved mailbox at launch.
    async fn empty_mailbox(server: &MockServer) {
        Mock::given(method("GET"))
            .and(path(format!("{API}/profile")))
            .respond_with(ok(json!({ "emailAddress": ADDRESS, "historyId": "100" })))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{API}/labels")))
            .respond_with(ok(json!({
                "labels": [{ "id": "INBOX", "name": "INBOX", "type": "system" }]
            })))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{API}/messages")))
            .respond_with(ok(json!({ "resultSizeEstimate": 0 })))
            .mount(server)
            .await;
    }

    fn google(server: &MockServer) -> Google {
        let client =
            GoogleClient::new("fake-id.apps.example.com", Some("fake-secret".into())).unwrap();
        let endpoints = Endpoints {
            authorize: Url::parse("https://accounts.example.com/o/oauth2/auth").unwrap(),
            token: Url::parse(&format!("{}/token", server.uri())).unwrap(),
            userinfo: Url::parse(&format!("{}/userinfo", server.uri())).unwrap(),
            revoke: Some(Url::parse(&format!("{}/revoke", server.uri())).unwrap()),
        };
        Google {
            oauth: OAuth::new(client, endpoints).unwrap(),
            api: server.uri(),
        }
    }

    /// The fake client id of the Hyperbox Entra app.
    pub(in crate::service) const MICROSOFT_CLIENT: &str = "00000000-0000-0000-0000-00000000c11e";

    /// Microsoft on the same fake server, its token endpoint at `/microsoft/token`.
    fn microsoft(server: &MockServer) -> Microsoft {
        let client = OAuthClient::new(&MICROSOFT, MICROSOFT_CLIENT, None).unwrap();
        let endpoints = Endpoints {
            authorize: Url::parse("https://accounts.example.com/common/oauth2/v2.0/authorize")
                .unwrap(),
            token: Url::parse(&format!("{}/microsoft/token", server.uri())).unwrap(),
            userinfo: Url::parse(&format!("{}/microsoft/userinfo", server.uri())).unwrap(),
            revoke: None,
        };
        Microsoft {
            oauth: OAuth::new(client, endpoints).unwrap(),
        }
    }

    #[test]
    fn the_sync_window_is_the_setting_or_14_days() {
        let with = |settings: serde_json::Value| Account {
            settings,
            ..gmail_api_account("me@example.com", "Me", 1)
        };
        assert_eq!(SyncWindow::of(&with(json!({}))), SyncWindow::Days(14));
        assert_eq!(
            SyncWindow::of(&with(json!({ "sync_days": 30 }))),
            SyncWindow::Days(30)
        );
        assert_eq!(
            SyncWindow::of(&with(json!({ "sync_days": "all" }))),
            SyncWindow::All
        );
        for bad in [
            json!({ "sync_days": 0 }),
            json!({ "sync_days": "x" }),
            json!(null),
        ] {
            assert_eq!(SyncWindow::of(&with(bad)), SyncWindow::Days(SYNC_DAYS));
        }
    }

    #[test]
    fn a_saved_sync_window_reads_back() {
        for window in [SyncWindow::Days(90), SyncWindow::All] {
            let mut account = gmail_api_account("me@example.com", "Me", 1);
            account.settings = json!(null);
            window.apply(&mut account.settings);
            assert_eq!(SyncWindow::of(&account), window);
            assert_eq!(SyncWindow::parse(&window.text()), Some(window));
        }
        for bad in ["", "0", "-3", "forever"] {
            assert_eq!(SyncWindow::parse(bad), None);
        }
    }

    /// A real-mode service in a temporary folder, with a fake Google and Microsoft and
    /// MemorySecrets.
    pub(in crate::service) struct Test {
        pub service: Service,
        pub server: MockServer,
        pub secrets: Arc<MemorySecrets>,
        pub dir: PathBuf,
    }

    impl Test {
        /// `before` mounts the fake answers and saves Accounts before the launch.
        pub fn start(
            name: &str,
            timeout: Duration,
            before: impl FnOnce(&Runtime, &MockServer, &Path, &Arc<MemorySecrets>),
        ) -> Self {
            Self::start_with(name, timeout, |secrets| secrets, before)
        }

        /// [`Test::start`] with the service's keyring made from the MemorySecrets.
        fn start_with(
            name: &str,
            timeout: Duration,
            keyring: fn(Arc<MemorySecrets>) -> Arc<dyn Secrets>,
            before: impl FnOnce(&Runtime, &MockServer, &Path, &Arc<MemorySecrets>),
        ) -> Self {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let dir = std::env::temp_dir()
                .join(format!("hyperbox-gmail-test-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let server = runtime.block_on(async {
                let server = MockServer::start().await;
                empty_mailbox(&server).await;
                server
            });
            let secrets = Arc::new(MemorySecrets::new());
            before(&runtime, &server, &dir, &secrets);
            let keyring = keyring(Arc::clone(&secrets));
            let parts = runtime
                .block_on(Service::open_real_with(
                    &dir,
                    keyring,
                    Some(google(&server)),
                    Some(microsoft(&server)),
                    true,
                ))
                .unwrap();
            let service = Service {
                runtime,
                engine: parts.engine,
                reads: parts.reads,
                accounts: tokio::sync::watch::Sender::new(parts.accounts),
                account_changes: Default::default(),
                changes: Default::default(),
                secrets: parts.secrets,
                keyring: None,
                sign_in: BrowserSignIn::with(timeout),
                backends: parts.backends,
                calendar_epoch: Default::default(),
                now: None,
            };
            Self {
                service,
                server,
                secrets,
                dir,
            }
        }

        pub fn block_on<F: Future>(&self, work: F) -> F::Output {
            self.service.runtime.block_on(work)
        }

        pub fn refresh_token(&self, id: AccountId) -> Option<String> {
            self.block_on(self.secrets.load(id, SecretKind::RefreshToken))
                .unwrap()
        }

        /// Waits until the Account's loop reports a state that `want` accepts.
        pub fn wait_for(&self, id: AccountId, want: impl Fn(&AccountState) -> bool) {
            for _ in 0..500 {
                if self
                    .service
                    .engine
                    .account_state(id)
                    .is_some_and(|s| want(&s))
                {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!(
                "account {}: last state {:?}",
                id.0,
                self.service.engine.account_state(id)
            );
        }

        fn token_requests(&self) -> usize {
            self.block_on(self.server.received_requests())
                .unwrap()
                .iter()
                .filter(|r| r.url.path() == "/token")
                .count()
        }
    }

    impl Drop for Test {
        fn drop(&mut self) {
            self.service
                .runtime
                .block_on(self.service.engine.shutdown());
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// Saves an Account in the store before the launch, with this refresh token in the keyring.
    pub(in crate::service) fn save(
        runtime: &Runtime,
        dir: &Path,
        secrets: &MemorySecrets,
        account: Account,
        refresh_token: Option<&str>,
    ) -> AccountId {
        let mut store = SqliteStore::open(dir.join("mail.sqlite")).unwrap();
        let id = store.add_account(&account).unwrap();
        if let Some(token) = refresh_token {
            runtime
                .block_on(secrets.store(id, SecretKind::RefreshToken, token))
                .unwrap();
        }
        id
    }

    /// The UI side: `open` gets the consent URL as the service gives it.
    pub(in crate::service) fn opener() -> (impl FnOnce(&str) + Send, oneshot::Receiver<String>) {
        let (url, opened) = oneshot::channel();
        let open = move |consent: &str| {
            let _ = url.send(consent.to_owned());
        };
        (open, opened)
    }

    /// The browser after the consent page: it comes back to the loopback address with this
    /// sign-in's `state` and `params`. Returns the page's status.
    pub(in crate::service) async fn browser(
        opened: oneshot::Receiver<String>,
        params: &str,
    ) -> u16 {
        browser_page(opened, params).await.0
    }

    /// [`browser`], and the page the loopback answered with.
    pub(in crate::service) async fn browser_page(
        opened: oneshot::Receiver<String>,
        params: &str,
    ) -> (u16, String) {
        let consent = Url::parse(&opened.await.unwrap()).unwrap();
        assert_eq!(consent.host_str(), Some("accounts.example.com"));
        let query: HashMap<String, String> = consent.query_pairs().into_owned().collect();
        let back = format!(
            "{}/?state={}&{params}",
            query["redirect_uri"], query["state"]
        );
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let response = client.get(back).send().await.unwrap();
        (response.status().as_u16(), response.text().await.unwrap())
    }

    #[test]
    fn google_sign_in_adds_an_imap_account_and_uses_its_refresh_token() {
        let mut first = AccountId(0);
        let test = Test::start("add", LONG, |rt, server, dir, secrets| {
            // An Account already has the name "Gmail" and the first color.
            let old = gmail_api_account("old@example.com", "Gmail", 1);
            first = save(rt, dir, secrets, old, None);
            rt.block_on(async {
                // Expire the first access token before IMAP login. A refused refresh must
                // ask for sign-in without opening a mail connection.
                trade(server, sign_in_grant("access-signed-in", "refresh-1", 30)).await;
                userinfo(server, ADDRESS).await;
                refresh(server, "refresh-1", revoked()).await;
            });
        });
        let s = &test.service;

        let (open, opened) = opener();
        let (added, status) = test.block_on(async {
            tokio::join!(
                s.add_gmail_account(None, open),
                browser(opened, "code=fake")
            )
        });
        assert_eq!(status, 200);
        let account = added.unwrap();

        assert!(signs_in_with_google(&account));
        assert_eq!(account.semantics, MailSemantics::gmail());
        let oauth = CredentialRef::OAuth {
            grant: GrantId::Mail,
        };
        let endpoint = |host: &str, port| Endpoint {
            host: host.into(),
            port,
            security: Security::Tls,
            user: ADDRESS.into(),
        };
        assert_eq!(
            account.mail,
            ServiceConfig::new(
                MailBackend::Imap(endpoint("imap.gmail.com", 993)),
                oauth.clone()
            )
        );
        assert_eq!(
            account.submit,
            ServiceConfig::new(
                SubmitBackend::Smtp(Smtp {
                    endpoint: endpoint("smtp.gmail.com", 465),
                    saves_sent: true,
                }),
                oauth
            )
        );
        assert_eq!(
            account.settings,
            json!({"sync_days": SYNC_DAYS}),
            "preferences only"
        );
        assert_eq!(account.address, ADDRESS);
        assert_eq!((account.name.as_str(), account.tone), (ADDRESS, 2));
        assert_ne!(account.id, first);
        assert_eq!(s.account(account.id), Some(account.clone()));
        assert_eq!(s.accounts().len(), 2);
        assert_eq!(test.refresh_token(account.id).as_deref(), Some("refresh-1"));
        assert_eq!(done_text(&account, false), format!("{ADDRESS} added"));
        test.wait_for(account.id, |s| *s == AccountState::SignInNeeded);
        assert_eq!(test.token_requests(), 2);
        assert!(
            test.block_on(test.server.received_requests())
                .unwrap()
                .iter()
                .all(|r| !r.url.path().starts_with("/gmail/"))
        );

        // Saved in the store, with the grant in the keyring only.
        let saved = test
            .block_on(s.engine.read(|store| store.accounts()))
            .unwrap();
        assert!(saved.iter().any(|a| a.address == ADDRESS));
        let stored = std::fs::read(test.dir.join("mail.sqlite")).unwrap();
        assert!(!stored.windows(9).any(|w| w == b"refresh-1"));
    }

    #[test]
    fn two_google_sign_ins_keep_separate_credentials_after_restart() {
        let identities = [
            ("one", "first@example.com", "access-one", "refresh-one"),
            ("two", "second@example.com", "access-two", "refresh-two"),
        ];
        let test = Test::start("two-google-accounts", LONG, |rt, server, _, _| {
            rt.block_on(async {
                for (code, address, token, grant) in identities {
                    Mock::given(method("POST"))
                        .and(path("/token"))
                        .and(body_string_contains(format!("code={code}")))
                        .respond_with(sign_in_grant(token, grant, 30))
                        .expect(1)
                        .mount(server)
                        .await;
                    verified_address(server, token, address).await;
                    // Stop before a mail connection. Each loop must use its own grant.
                    refresh(server, grant, revoked()).await;
                }
            });
        });

        let mut added = Vec::new();
        for (code, address, _, grant) in identities {
            let (open, opened) = opener();
            let params = format!("code={code}");
            let (account, status) = test.block_on(async {
                tokio::join!(
                    test.service.add_gmail_account(None, open),
                    browser(opened, &params)
                )
            });
            assert_eq!(status, 200);
            let account = account.unwrap();
            assert_eq!(account.address, address);
            assert!(
                matches!(&account.mail.backend, MailBackend::Imap(e) if e.user == address),
                "{address}"
            );
            assert_eq!(test.refresh_token(account.id).as_deref(), Some(grant));
            test.wait_for(account.id, |s| *s == AccountState::SignInNeeded);
            added.push(account);
        }
        assert_ne!(added[0].id, added[1].id);
        assert_eq!(test.token_requests(), 4);

        test.block_on(async {
            test.service.engine.shutdown().await;
            let restored = Service::open_real_with(
                &test.dir,
                test.secrets.clone(),
                Some(google(&test.server)),
                None,
                false,
            )
            .await
            .unwrap();
            assert_eq!(restored.accounts.len(), 2);
            let credentials = restored.secrets.as_ref().unwrap();
            for (account, (_, _, _, grant)) in added.iter().zip(identities) {
                assert_eq!(restored.accounts.get(&account.id), Some(account));
                let saved = credentials
                    .load(account.id, SecretKind::RefreshToken)
                    .await
                    .unwrap();
                assert_eq!(saved.as_deref(), Some(grant));
            }
            restored.engine.shutdown().await;
        });
    }

    #[test]
    fn a_saved_gmail_account_syncs_at_launch() {
        let mut id = AccountId(0);
        let test = Test::start("launch", LONG, |rt, server, dir, secrets| {
            let account = gmail_api_account(ADDRESS, "Gmail", 1);
            id = save(rt, dir, secrets, account, Some("saved"));
            rt.block_on(async {
                refresh(server, "saved", access("access-1")).await;
                userinfo(server, ADDRESS).await;
            });
        });

        test.wait_for(id, |s| *s == AccountState::Idle);
        assert_eq!(test.token_requests(), 1);
    }

    #[test]
    fn no_saved_grant_needs_sign_in() {
        let mut id = AccountId(0);
        let test = Test::start("no-grant", LONG, |rt, _, dir, secrets| {
            id = save(
                rt,
                dir,
                secrets,
                gmail_api_account(ADDRESS, "Gmail", 1),
                None,
            );
        });

        test.wait_for(id, |s| *s == AccountState::SignInNeeded);
        assert_eq!(test.token_requests(), 0);
    }

    /// Google ends a Testing app's grant after 7 days: the Account needs sign-in, and a sign-in
    /// with the same Google Account resumes it with the new grant.
    #[test]
    fn an_expired_grant_needs_sign_in_and_reconnect_resumes() {
        let mut id = AccountId(0);
        let test = Test::start("expired", LONG, |rt, server, dir, secrets| {
            id = save(
                rt,
                dir,
                secrets,
                gmail_api_account(ADDRESS, "Gmail", 1),
                Some("old"),
            );
            rt.block_on(async {
                refresh(server, "old", revoked()).await;
                code_exchange(server, "new").await;
                userinfo(server, "SomeOne@Example.com").await;
            });
        });
        let s = &test.service;
        test.wait_for(id, |s| *s == AccountState::SignInNeeded);

        let (open, opened) = opener();
        let (again, _) = test
            .block_on(async { tokio::join!(s.reconnect(id, open), browser(opened, "code=fake")) });
        let account = again.unwrap();

        assert_eq!(done_text(&account, true), "Gmail is signed in again");
        assert_eq!(test.refresh_token(id).as_deref(), Some("new"));
        test.wait_for(id, |s| *s == AccountState::Idle);
        // The old grant was tried once and the code traded once; the new grant needed no
        // refresh.
        assert_eq!(test.token_requests(), 2);
    }

    #[test]
    fn a_sign_in_with_another_google_account_is_refused() {
        let mut id = AccountId(0);
        let test = Test::start("wrong", LONG, |rt, server, dir, secrets| {
            id = save(
                rt,
                dir,
                secrets,
                google_account(ADDRESS.into(), "Gmail".into(), 1),
                Some("old"),
            );
            rt.block_on(async {
                refresh(server, "old", revoked()).await;
                code_exchange(server, "other").await;
                userinfo(server, "other@example.com").await;
            });
        });
        let s = &test.service;
        test.wait_for(id, |s| *s == AccountState::SignInNeeded);

        let (open, opened) = opener();
        let (again, (status, page)) = test.block_on(async {
            tokio::join!(s.reconnect(id, open), browser_page(opened, "code=fake"))
        });
        // The browser waited for the address check and says it too.
        assert_eq!(status, 400);
        assert!(
            page.contains(
                "You signed in as other@example.com. Go back to Hyperbox and choose \
                 someone@example.com on the Google page."
            ),
            "{page}"
        );

        match again {
            Err(e @ SignInError::WrongAccount { .. }) => {
                assert_eq!(e.state(), "wrongAccount");
                assert_eq!(
                    e.text(),
                    "You signed in as other@example.com. Sign in with someone@example.com to \
                     fix this account."
                );
            }
            other => panic!("expected WrongAccount, got {other:?}"),
        }
        assert_eq!(test.refresh_token(id).as_deref(), Some("old"));
        assert_eq!(s.engine.account_state(id), Some(AccountState::SignInNeeded));
    }

    #[test]
    fn the_same_account_twice_is_refused() {
        let mut id = AccountId(0);
        let test = Test::start("twice", LONG, |rt, server, dir, secrets| {
            let account = gmail_api_account(ADDRESS, "Gmail", 1);
            id = save(rt, dir, secrets, account, Some("saved"));
            rt.block_on(async {
                refresh(server, "saved", access("access-1")).await;
                code_exchange(server, "second").await;
                userinfo(server, ADDRESS).await;
            });
        });
        let s = &test.service;

        let (open, opened) = opener();
        let (added, _) = test.block_on(async {
            tokio::join!(
                s.add_gmail_account(None, open),
                browser(opened, "code=fake")
            )
        });

        let err = added.unwrap_err();
        assert!(matches!(err, SignInError::AlreadyAdded(_)), "{err:?}");
        assert_eq!(err.state(), "duplicate");
        assert_eq!(err.text(), "This account is already in Hyperbox.");
        assert_eq!(s.accounts().len(), 1);
        assert_eq!(test.refresh_token(id).as_deref(), Some("saved"));
    }

    #[test]
    fn an_unverified_email_adds_nothing() {
        let test = Test::start("unverified", LONG, |rt, server, _, _| {
            rt.block_on(async {
                code_exchange(server, "refresh").await;
                Mock::given(method("GET"))
                    .and(path("/userinfo"))
                    .respond_with(ok(json!({"email": ADDRESS, "email_verified": false})))
                    .mount(server)
                    .await;
            });
        });
        let (open, opened) = opener();
        let (added, _) = test.block_on(async {
            tokio::join!(
                test.service.add_gmail_account(None, open),
                browser(opened, "code=fake")
            )
        });
        assert!(matches!(
            added,
            Err(SignInError::Failed(Error::Rejected(_)))
        ));
        assert!(test.service.accounts().is_empty());
        assert_eq!(test.refresh_token(AccountId(1)), None);
    }

    #[test]
    fn access_denied_adds_nothing() {
        let test = Test::start("denied", LONG, |_, _, _, _| {});
        let s = &test.service;

        let (open, opened) = opener();
        let (added, status) = test.block_on(async {
            tokio::join!(
                s.add_gmail_account(None, open),
                browser(opened, "error=access_denied")
            )
        });

        assert_eq!(status, 400);
        let err = added.unwrap_err();
        assert_eq!(err.state(), "denied");
        assert!(s.accounts().is_empty());
        assert_eq!(test.token_requests(), 0);
    }

    /// A Workspace admin's block is its own state: the page shows the client ID for the admin.
    #[test]
    fn an_admin_block_is_refused_admin() {
        let test = Test::start("admin", LONG, |_, _, _, _| {});
        let s = &test.service;
        let (open, opened) = opener();
        let (added, _) = test.block_on(async {
            tokio::join!(
                s.add_gmail_account(None, open),
                browser(opened, "error=admin_policy_enforced")
            )
        });
        assert_eq!(added.unwrap_err().state(), "refusedAdmin");
        assert!(s.accounts().is_empty());
    }

    /// The typed address goes to Google's page as the hint; the Account is the address Google
    /// returns, and Google's end of the grant (an app in Testing) is kept for the setup.
    #[test]
    fn the_hint_goes_to_google_and_the_grant_end_is_kept() {
        let test = Test::start("hint", LONG, |rt, server, _, _| {
            rt.block_on(async {
                let grant = ok(json!({
                    "access_token": "access-signed-in",
                    "expires_in": 3599,
                    "refresh_token": "refresh-1",
                    "refresh_token_expires_in": 604_799,
                    "token_type": "Bearer",
                    "scope": format!("{GMAIL_SCOPE} openid https://www.googleapis.com/auth/userinfo.email"),
                }));
                trade(server, grant).await;
                userinfo(server, ADDRESS).await;
            });
        });
        let s = &test.service;
        let (open, opened) = opener();
        let (url_tx, url_rx) = oneshot::channel();
        let open = move |url: &str| {
            let _ = url_tx.send(url.to_owned());
            open(url)
        };
        let (added, _) = test.block_on(async {
            tokio::join!(
                s.add_gmail_account(Some("typed@example.com".into()), open),
                browser(opened, "code=fake")
            )
        });
        let account = added.unwrap();
        // Google returned another account than the hint: that one is added.
        assert_eq!(account.address, ADDRESS);
        let url = Url::parse(&test.block_on(url_rx).unwrap()).unwrap();
        assert!(
            url.query_pairs()
                .any(|(k, v)| k == "login_hint" && v == "typed@example.com"),
            "{url}"
        );
        let end = s.grant_end(account.id).expect("the grant's end");
        let days = end
            .duration_since(std::time::SystemTime::now())
            .unwrap()
            .as_secs()
            / 86_400;
        assert_eq!(days, 6);
    }

    /// The grant cannot go to the keyring: the Account is taken back, from memory and from the
    /// store, so a restart does not show an Account that can only ask to sign in.
    #[test]
    fn a_failed_keyring_save_adds_nothing() {
        let keyring =
            |secrets: Arc<MemorySecrets>| -> Arc<dyn Secrets> { Arc::new(LockedKeyring(secrets)) };
        let test = Test::start_with("locked", LONG, keyring, |rt, server, _, _| {
            rt.block_on(async {
                code_exchange(server, "refresh-1").await;
                userinfo(server, ADDRESS).await;
            });
        });
        let s = &test.service;

        let (open, opened) = opener();
        let (added, _) = test.block_on(async {
            tokio::join!(
                s.add_gmail_account(None, open),
                browser(opened, "code=fake")
            )
        });

        let err = added.unwrap_err();
        assert!(
            matches!(&err, SignInError::Keyring(Error::Storage(m)) if m.contains("locked")),
            "{err:?}"
        );
        assert!(s.accounts().is_empty());
        let saved = test
            .block_on(s.engine.read(|store| store.accounts()))
            .unwrap();
        assert!(saved.is_empty(), "{saved:?}");
    }

    /// A wrong client secret: Google refuses the client at the code exchange. That is a setup
    /// problem, not a refusal by the person, so the UI must not say "allow access".
    #[test]
    fn a_refused_client_is_bad_client_not_denied() {
        let test = Test::start("bad-client", LONG, |rt, server, _, _| {
            let refused = ResponseTemplate::new(401).set_body_json(json!({
                "error": "invalid_client",
                "error_description": "Unauthorized client 1234-trace for app 9876.apps.example.com",
            }));
            rt.block_on(trade(server, refused));
        });
        let s = &test.service;

        let (open, opened) = opener();
        let (added, _) = test.block_on(async {
            tokio::join!(
                s.add_gmail_account(None, open),
                browser(opened, "code=fake")
            )
        });

        let err = added.unwrap_err();
        assert!(matches!(err, SignInError::BadClient(_)), "{err:?}");
        assert_eq!(err.state(), "badClient");
        assert!(
            err.text().contains("HYPERBOX_GOOGLE_CLIENT_SECRET"),
            "{err}"
        );
        let log = refused_log("Google", &err).unwrap();
        assert_eq!(
            log,
            "Google sign-in refused: Google answered 401 Unauthorized: invalid_client"
        );
        let shown = format!("{log} {} {err:?}", err.details());
        assert!(
            !shown.contains("trace") && !shown.contains("9876"),
            "{shown}"
        );
        assert!(s.accounts().is_empty());
    }

    /// Google lets the person untick Gmail access: that is a refusal.
    #[test]
    fn a_grant_without_gmail_access_is_partial() {
        let test = Test::start("no-scope", LONG, |rt, server, _, _| {
            let without_gmail = ok(json!({
                "access_token": "access-signed-in",
                "expires_in": 3599,
                "refresh_token": "refresh-1",
                "token_type": "Bearer",
                "scope": "openid https://www.googleapis.com/auth/userinfo.email",
            }));
            rt.block_on(trade(server, without_gmail));
        });
        let s = &test.service;

        let (open, opened) = opener();
        let (added, _) = test.block_on(async {
            tokio::join!(
                s.add_gmail_account(None, open),
                browser(opened, "code=fake")
            )
        });

        let err = added.unwrap_err();
        assert_eq!(err.state(), "partial", "{err:?}");
        assert!(s.accounts().is_empty());
    }

    /// The browser came back and Google gave the grant; the person cancels while Hyperbox reads
    /// the address. Nothing is saved, so the UI's `cancelled` is true.
    #[test]
    fn a_cancel_after_the_grant_saves_nothing() {
        let test = Test::start("cancel-late", LONG, |rt, server, _, _| {
            rt.block_on(async {
                code_exchange(server, "refresh-1").await;
                Mock::given(method("GET"))
                    .and(path("/userinfo"))
                    .respond_with(
                        ok(json!({ "email": ADDRESS, "email_verified": true }))
                            .set_delay(Duration::from_secs(5)),
                    )
                    .mount(server)
                    .await;
            });
        });
        let s = &test.service;

        let (open, opened) = opener();
        let ((added, ended), cancelled) = test.block_on(async {
            let sign_in = async { (s.add_gmail_account(None, open).await, Instant::now()) };
            tokio::join!(sign_in, async {
                browser(opened, "code=fake").await;
                while !test
                    .server
                    .received_requests()
                    .await
                    .unwrap()
                    .iter()
                    .any(|r| r.url.path().ends_with("/userinfo"))
                {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                assert!(s.cancel_sign_in());
                Instant::now()
            })
        });

        assert!(matches!(added, Err(SignInError::Cancelled)), "{added:?}");
        // At once: the sign-in does not wait for Google's slow answer.
        assert!(ended - cancelled < Duration::from_secs(2));
        assert!(s.accounts().is_empty());
        let saved = test
            .block_on(s.engine.read(|store| store.accounts()))
            .unwrap();
        assert!(saved.is_empty(), "{saved:?}");
    }

    /// The sign-in starts in the call: a cancel before the work first runs counts, and the
    /// browser does not open.
    #[test]
    fn a_cancel_before_the_first_poll_counts() {
        let test = Test::start("cancel-early", LONG, |_, _, _, _| {});
        let s = &test.service;

        let (open, opened) = opener();
        let sign_in = s.add_gmail_account(None, open);
        assert!(s.cancel_sign_in());
        let added = test.block_on(sign_in);

        assert!(matches!(added, Err(SignInError::Cancelled)), "{added:?}");
        assert!(test.block_on(opened).is_err(), "the browser opened");
    }

    /// The grant is in the keyring but the loop cannot start: the Account is taken back, with
    /// its grant, so a restart does not show an Account the UI called failed.
    #[test]
    fn a_failed_start_after_the_save_adds_nothing() {
        let test = Test::start("start-fails", LONG, |rt, server, _, _| {
            rt.block_on(async {
                code_exchange(server, "refresh-1").await;
                userinfo(server, ADDRESS).await;
            });
        });
        let s = &test.service;
        // The first Account of an empty store gets id 1: a loop that runs for it already
        // makes the start fail.
        let next = AccountId(1);
        let squatter = gmail_api_account("other@example.com", "Other", 1);
        let squatter = Account {
            id: next,
            ..squatter
        };
        let session = s.backends.build(&squatter).unwrap();
        s.engine.start(next, session, DEFAULT_POLL).unwrap();

        let (open, opened) = opener();
        let (added, _) = test.block_on(async {
            tokio::join!(
                s.add_gmail_account(None, open),
                browser(opened, "code=fake")
            )
        });

        let err = added.unwrap_err();
        assert!(
            matches!(&err, SignInError::Failed(Error::Invalid(m)) if m.contains("syncs already")),
            "{err:?}"
        );
        assert!(s.accounts().is_empty());
        let saved = test
            .block_on(s.engine.read(|store| store.accounts()))
            .unwrap();
        assert!(saved.is_empty(), "{saved:?}");
        assert_eq!(test.refresh_token(next), None);
    }

    #[test]
    fn a_sign_in_times_out() {
        let test = Test::start("timeout", Duration::from_millis(200), |_, _, _, _| {});
        let (open, _opened) = opener();

        let err = test
            .block_on(test.service.add_gmail_account(None, open))
            .unwrap_err();

        assert!(matches!(err, SignInError::TimedOut), "{err:?}");
        assert_eq!(err.state(), "timedOut");
        assert!(test.service.accounts().is_empty());
    }

    #[test]
    fn cancel_ends_the_sign_in_and_a_new_one_replaces_the_old() {
        let test = Test::start("cancel", LONG, |_, _, _, _| {});
        let s = &test.service;
        assert!(!s.cancel_sign_in(), "no sign-in waits yet");

        let (open, opened) = opener();
        let (first, second) = test.block_on(async {
            tokio::join!(s.add_gmail_account(None, open), async {
                opened.await.unwrap();
                // A second sign-in replaces the first; a cancel then ends the second.
                let (open, opened) = opener();
                let (second, ()) = tokio::join!(s.add_gmail_account(None, open), async {
                    opened.await.unwrap();
                    assert!(s.cancel_sign_in());
                });
                second
            })
        });

        assert!(matches!(first, Err(SignInError::Replaced)), "{first:?}");
        assert!(matches!(second, Err(SignInError::Cancelled)), "{second:?}");
        assert!(!s.cancel_sign_in(), "nothing waits after the end");
        assert!(s.accounts().is_empty());
    }

    #[test]
    fn every_error_has_a_state_and_a_next_step() {
        let file = PathBuf::from("/home/me/.config/hyperbox/google.env");
        let cases = [
            (
                SignInError::NotSetUp(ClientError::NotSetUp { file: file.clone() }),
                "noClient",
                "Put the Hyperbox Google client in /home/me/.config/hyperbox/google.env",
            ),
            (
                SignInError::NotSetUp(ClientError::Exposed {
                    file: file.clone(),
                    mode: 0o644,
                }),
                "noClient",
                "Run chmod 600 on it",
            ),
            (
                SignInError::NotSetUp(ClientError::Unreadable {
                    file,
                    reason: "permission denied".into(),
                }),
                "noClient",
                "Fix the file",
            ),
            (
                SignInError::Denied("access_denied".into()),
                "denied",
                "allow access to Gmail",
            ),
            (
                SignInError::AdminPolicy("admin_policy_enforced".into()),
                "refusedAdmin",
                "The admin of your Google Workspace blocks apps",
            ),
            (
                SignInError::NotGranted("no gmail".into()),
                "partial",
                "check “Select all”",
            ),
            (
                SignInError::BadClient("invalid_client".into()),
                "badClient",
                "Check HYPERBOX_GOOGLE_CLIENT_ID and HYPERBOX_GOOGLE_CLIENT_SECRET",
            ),
            (
                SignInError::Failed(Error::Auth("401 from the profile".into())),
                "failed",
                "could not finish",
            ),
            (
                SignInError::TimedOut,
                "timedOut",
                "If Google said “Access blocked”",
            ),
            (SignInError::Cancelled, "cancelled", "cancelled"),
            (
                SignInError::Failed(Error::Offline("no route".into())),
                "offline",
                "You are offline. Connect to the internet.",
            ),
            (
                SignInError::Keyring(Error::Storage("the keyring failed: locked".into())),
                "keyring",
                "no keyring is running",
            ),
        ];
        for (error, state, text) in cases {
            assert_eq!(error.state(), state, "{error:?}");
            assert!(error.text().contains(text), "{}", error.text());
        }
        // The raw error is never the sentence; it waits behind "Details".
        let failed = SignInError::Failed(Error::Auth("401 from the profile".into()));
        assert_eq!(
            failed.text(),
            "Hyperbox could not finish the sign-in. Try again."
        );
        assert!(failed.details().contains("401 from the profile"));
        let keyring = SignInError::Keyring(Error::Storage("the keyring failed: locked".into()));
        assert!(keyring.details().contains("locked"));
        assert!(SignInError::TimedOut.details().is_empty());
    }

    /// The fake revocation endpoint: it answers `status` after `delay` and notes each request's
    /// body.
    struct RevokeEndpoint {
        status: u16,
        delay: Duration,
        seen: Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl wiremock::Respond for RevokeEndpoint {
        fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
            let body = String::from_utf8_lossy(&request.body).into_owned();
            self.seen.lock().unwrap().push(body);
            ResponseTemplate::new(self.status)
                .set_body_json(json!({ "error": "invalid_token" }))
                .set_delay(self.delay)
        }
    }

    /// Removes a saved Gmail Account (mail grant `saved`, calendar grant `calendar`) while the
    /// revocation endpoint answers `status` after `delay`.
    fn remove_with_revoke(name: &str, status: u16, delay: Duration) -> Removal {
        let account = Arc::new(std::sync::Mutex::new(AccountId(0)));
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let test = Test::start(name, LONG, |rt, server, dir, secrets| {
            let id = save(
                rt,
                dir,
                secrets,
                gmail_api_account(ADDRESS, "Gmail", 1),
                Some("saved"),
            );
            *account.lock().unwrap() = id;
            rt.block_on(async {
                secrets
                    .store(id, SecretKind::CalendarRefreshToken, "calendar")
                    .await
                    .unwrap();
                refresh(server, "saved", access("access-1")).await;
                userinfo(server, ADDRESS).await;
                Mock::given(method("POST"))
                    .and(path("/revoke"))
                    .respond_with(RevokeEndpoint {
                        status,
                        delay,
                        seen: Arc::clone(&seen),
                    })
                    .mount(server)
                    .await;
            });
        });
        let id = *account.lock().unwrap();
        test.wait_for(id, |s| *s == AccountState::Idle);
        let started = Instant::now();
        let removed = test.block_on(test.service.remove_account(id));
        let took = started.elapsed();
        Removal {
            seen,
            removed,
            took,
            test,
            id,
        }
    }

    struct Removal {
        seen: Arc<std::sync::Mutex<Vec<String>>>,
        removed: Result<()>,
        took: Duration,
        test: Test,
        id: AccountId,
    }

    impl Removal {
        /// The revoke request bodies, once `count` came (the requests run in the background).
        fn revoked(&self, count: usize) -> Vec<String> {
            let until = Instant::now() + Duration::from_secs(5);
            loop {
                let mut seen = self.seen.lock().unwrap().clone();
                if seen.len() >= count || Instant::now() > until {
                    seen.sort();
                    return seen;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    #[test]
    fn removing_a_google_account_revokes_its_grants() {
        let removal = remove_with_revoke("revoke", 200, Duration::ZERO);
        removal.removed.as_ref().unwrap();
        // Each grant goes as a form body, never in the URL.
        assert_eq!(removal.revoked(2), vec!["token=calendar", "token=saved"]);
        assert!(removal.test.service.account(removal.id).is_none());
        assert_eq!(removal.test.refresh_token(removal.id), None);
    }

    #[test]
    fn a_refused_revoke_still_removes_the_account() {
        let removal = remove_with_revoke("revoke-refused", 400, Duration::ZERO);
        removal.removed.as_ref().unwrap();
        assert_eq!(removal.revoked(2).len(), 2);
        assert!(removal.test.service.accounts().is_empty());
        assert_eq!(removal.test.refresh_token(removal.id), None);
        let calendar = removal.test.block_on(
            removal
                .test
                .secrets
                .load(removal.id, SecretKind::CalendarRefreshToken),
        );
        assert_eq!(calendar.unwrap(), None);
    }

    /// Google that does not answer never holds the removal back: the revokes run in the
    /// background.
    #[test]
    fn a_slow_revoke_does_not_hold_the_removal() {
        let removal = remove_with_revoke("revoke-slow", 200, Duration::from_secs(20));
        removal.removed.as_ref().unwrap();
        assert!(removal.took < Duration::from_secs(3), "{:?}", removal.took);
        assert!(removal.test.service.account(removal.id).is_none());
        assert_eq!(removal.revoked(2).len(), 2);
    }

    /// Google out of reach: the error says so, with neither the token nor the address.
    #[test]
    fn an_unreachable_revoke_endpoint_is_offline_and_names_nothing() {
        let mut endpoints = Endpoints::google();
        // Port 9 (discard) has no listener on a test machine.
        endpoints.revoke = Some(Url::parse("http://127.0.0.1:9/revoke").unwrap());
        let runtime = Runtime::new().unwrap();
        let err = runtime
            .block_on(hyperbox_auth::revoke_token(
                &endpoints,
                "Google",
                "secret-grant",
            ))
            .unwrap_err();
        assert!(matches!(err, Error::Offline(_)), "{err:?}");
        let text = err.to_string();
        assert!(
            !text.contains("secret-grant") && !text.contains("127.0.0.1"),
            "{text}"
        );
    }
}
