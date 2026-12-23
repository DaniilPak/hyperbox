//! The alias service, one method per call. The client keeps no state but the device key; the app
//! keeps the key in the keyring.

use std::sync::Arc;

use reqwest::Method;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{Failure, Result};
use crate::wire::{Request, Wire, segment};

/// A free name, and the address it gives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Name {
    pub name: String,
    pub address: String,
}

/// An inbox check that waits for its code.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Started {
    /// The Message-ID of the code mail starts with it.
    pub id: String,
    /// Only this device has it; the code alone opens nothing.
    pub token: String,
}

impl std::fmt::Debug for Started {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Started").finish_non_exhaustive()
    }
}

/// The inbox is this person's.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finished {
    pub key: String,
    /// The aliases made on other devices.
    pub aliases: Vec<Alias>,
}

impl std::fmt::Debug for Finished {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Finished").finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alias {
    pub id: i64,
    pub address: String,
    pub note: String,
    pub enabled: bool,
    pub used: bool,
    pub last_used: Option<jiff::Timestamp>,
}

/// A person on the other side of an alias.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Contact {
    pub id: i64,
    /// The alias this person knows.
    pub alias: i64,
    /// The address that stands for this person in the inbox.
    pub reply: String,
    pub address: String,
}

#[derive(Clone)]
pub struct Client {
    wire: Arc<dyn Wire>,
    key: Option<Arc<str>>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("has_key", &self.key.is_some())
            .finish_non_exhaustive()
    }
}

impl Client {
    pub fn new(wire: Arc<dyn Wire>) -> Self {
        Self { wire, key: None }
    }

    /// The same service for the person of this key.
    pub fn with_key(&self, key: &str) -> Self {
        Self {
            wire: self.wire.clone(),
            key: Some(key.into()),
        }
    }

    async fn send(&self, method: Method, path: String, body: Option<Value>) -> Result<Vec<u8>> {
        let reply = self
            .wire
            .send(Request {
                method,
                path,
                body: body.map(|b| b.to_string().into_bytes()),
                key: self.key.clone(),
            })
            .await?;
        if reply.status.is_success() {
            return Ok(reply.body);
        }
        #[derive(Deserialize)]
        struct Word {
            error: String,
        }
        let word = serde_json::from_slice::<Word>(&reply.body).map_or(String::new(), |w| w.error);
        Err(Failure::of(reply.status, &word, reply.retry_after))
    }

    async fn call<T: DeserializeOwned>(
        &self,
        method: Method,
        path: String,
        body: Option<Value>,
    ) -> Result<T> {
        let body = self.send(method, path, body).await?;
        serde_json::from_slice(&body).map_err(|_| Failure::Busy(None))
    }

    /// A name that nobody has. No key is needed: the setup shows it first.
    pub async fn suggest(&self) -> Result<Name> {
        self.call(Method::GET, "/v1/names".into(), None).await
    }

    /// The name as the service writes it, when the person can have it.
    pub async fn check_name(&self, name: &str) -> Result<Name> {
        self.call(Method::GET, format!("/v1/names/{}", segment(name)), None)
            .await
    }

    /// Sends the code mail to `address`.
    pub async fn start_check(&self, address: &str) -> Result<Started> {
        let body = json!({ "address": address });
        self.call(Method::POST, "/v1/inbox".into(), Some(body))
            .await
    }

    pub async fn finish_check(&self, check: &Started, code: &str) -> Result<Finished> {
        let path = format!("/v1/inbox/{}/code", segment(&check.id));
        let body = json!({ "token": check.token, "code": code });
        self.call(Method::POST, path, Some(body)).await
    }

    /// The service forgets this device's key.
    pub async fn forget_device(&self) -> Result<()> {
        self.send(Method::DELETE, "/v1/device".into(), None)
            .await
            .map(drop)
    }

    pub async fn aliases(&self) -> Result<Vec<Alias>> {
        self.call(Method::GET, "/v1/aliases".into(), None).await
    }

    /// Without a `name` the service picks one. The same name again gives the same alias, so a
    /// lost answer can be asked for again.
    pub async fn make(&self, name: Option<&str>, note: &str) -> Result<Alias> {
        let body = json!({ "name": name, "note": note });
        self.call(Method::POST, "/v1/aliases".into(), Some(body))
            .await
    }

    pub async fn rename(&self, id: i64, name: &str) -> Result<Alias> {
        self.change(id, json!({ "name": name })).await
    }

    pub async fn set_note(&self, id: i64, note: &str) -> Result<Alias> {
        self.change(id, json!({ "note": note })).await
    }

    pub async fn set_enabled(&self, id: i64, enabled: bool) -> Result<Alias> {
        self.change(id, json!({ "enabled": enabled })).await
    }

    async fn change(&self, id: i64, change: Value) -> Result<Alias> {
        self.call(Method::PATCH, format!("/v1/aliases/{id}"), Some(change))
            .await
    }

    /// Takes back an alias that nobody knows.
    pub async fn remove(&self, id: i64) -> Result<()> {
        self.send(Method::DELETE, format!("/v1/aliases/{id}"), None)
            .await
            .map(drop)
    }

    /// The addresses to write to, so `people` see the alias.
    pub async fn write_to(&self, id: i64, people: &[String]) -> Result<Vec<Contact>> {
        let body = json!({ "addresses": people });
        self.call(Method::POST, format!("/v1/aliases/{id}/people"), Some(body))
            .await
    }

    /// The contacts with a higher id than `after`, oldest first, a page at a time.
    pub async fn people(&self, after: i64) -> Result<Vec<Contact>> {
        self.call(Method::GET, format!("/v1/people?after={after}"), None)
            .await
    }
}
