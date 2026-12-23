//! An in-memory alias service behind the same [`Wire`] as the real one, for the demo, the
//! captures and tests. It keeps every change in memory and sends nothing.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use hyperbox_core::contract::BoxFuture;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

use crate::client::{Alias, Contact};
use crate::error::{Failure, Result};
use crate::wire::{Reply, Request, Wire};

/// The demo's aliases end with this; nobody owns it.
pub const DOMAIN: &str = "alias.example";
/// The key the demo gives after the inbox check.
pub const KEY: &str = "demo-key";
const NAMES: [&str; 6] = [
    "sleepy.otter42",
    "lucky.maple31",
    "brave.comet75",
    "cozy.lantern18",
    "misty.falcon63",
    "golden.fern27",
];

#[derive(Default)]
struct State {
    unreachable: bool,
    broken: bool,
    named: usize,
    next: i64,
    /// Check id → its code, until it is used.
    checks: BTreeMap<String, String>,
    aliases: Vec<Alias>,
    contacts: Vec<Contact>,
    log: Vec<String>,
}

#[derive(Default)]
pub struct DemoService {
    state: Mutex<State>,
}

impl DemoService {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A service that knows these aliases already.
    pub fn with_aliases(aliases: Vec<Alias>) -> Self {
        let service = Self::default();
        service.state().next = aliases.iter().map(|a| a.id).max().unwrap_or(0);
        service.state().aliases = aliases;
        service
    }

    /// Whether each call fails as offline.
    pub fn set_reachable(&self, reachable: bool) {
        self.state().unreachable = !reachable;
    }

    /// Whether each call fails as a server problem.
    pub fn set_broken(&self, broken: bool) {
        self.state().broken = broken;
    }

    /// The Message-ID of the mail that a check sent, as it comes to the inbox.
    pub fn code_mail(&self, check: &str) -> Option<String> {
        let state = self.state();
        let code = state.checks.get(check)?;
        Some(format!("{check}.{code}@{DOMAIN}"))
    }

    /// Mail from `address` came to the alias `id`: gives the reply address it shows.
    pub fn mail_from(&self, id: i64, address: &str) -> String {
        self.state().contact(id, address).reply
    }

    /// The calls so far: method and path.
    pub fn log(&self) -> Vec<String> {
        self.state().log.clone()
    }
}

impl State {
    fn id(&mut self) -> i64 {
        self.next += 1;
        self.next
    }

    fn contact(&mut self, alias: i64, address: &str) -> Contact {
        if let Some(a) = self.aliases.iter_mut().find(|a| a.id == alias) {
            a.used = true;
        }
        let known = |c: &&Contact| c.alias == alias && c.address.eq_ignore_ascii_case(address);
        if let Some(contact) = self.contacts.iter().find(known) {
            return contact.clone();
        }
        let id = self.id();
        let contact = Contact {
            id,
            alias,
            reply: format!("reply{id}@{DOMAIN}"),
            address: address.to_owned(),
        };
        self.contacts.push(contact.clone());
        contact
    }

    /// The name as the service writes it, or its word for why it cannot be a name.
    fn name(&self, name: &str) -> std::result::Result<String, &'static str> {
        let name = name.trim().to_ascii_lowercase();
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-');
        if !name.chars().all(plain) || name.starts_with('.') || name.ends_with('.') {
            return Err("name_characters");
        }
        if name.len() < 4 {
            return Err("name_short");
        }
        if ["support", "billing", "hyperbox"].contains(&name.as_str()) {
            return Err("name_reserved");
        }
        let taken = self.aliases.iter().any(|a| local(&a.address) == name);
        if taken || name == "taken" {
            return Err("name_taken");
        }
        Ok(name)
    }

    fn suggest(&mut self) -> String {
        loop {
            let name = NAMES[self.named % NAMES.len()];
            let round = self.named / NAMES.len();
            self.named += 1;
            let name = match round {
                0 => name.to_owned(),
                n => format!("{name}{n}"),
            };
            if self.name(&name).is_ok() {
                return name;
            }
        }
    }

    fn answer(&mut self, request: &Request) -> std::result::Result<Value, &'static str> {
        let body: Value = request
            .body
            .as_deref()
            .map_or(Ok(Value::Null), serde_json::from_slice)
            .map_err(|_| "request")?;
        let text = |key: &str| body.get(key).and_then(Value::as_str);
        let (path, query) = request.path.split_once('?').unwrap_or((&request.path, ""));
        let parts: Vec<&str> = path.trim_start_matches("/v1/").split('/').collect();
        let method = request.method.as_str();
        match (method, parts.as_slice()) {
            ("GET", ["names"]) => {
                let name = self.suggest();
                return Ok(json!({ "address": format!("{name}@{DOMAIN}"), "name": name }));
            }
            ("POST", ["inbox"]) => {
                let id = format!("check{}", self.id());
                self.checks.insert(id.clone(), format!("code-{id}"));
                return Ok(json!({ "id": id, "token": "token" }));
            }
            ("POST", ["inbox", id, "code"]) => {
                if self.checks.get(*id).map(String::as_str) != text("code") {
                    return Err("code");
                }
                self.checks.remove(*id);
                return Ok(json!({ "key": KEY, "aliases": self.aliases }));
            }
            _ => {}
        }
        if request.key.as_deref() != Some(KEY) {
            return Err("key");
        }
        match (method, parts.as_slice()) {
            ("GET", ["names", name]) => {
                let name = self.name(&decoded(name))?;
                Ok(json!({ "address": format!("{name}@{DOMAIN}"), "name": name }))
            }
            ("DELETE", ["device"]) => Ok(Value::Null),
            ("GET", ["aliases"]) => Ok(json!(self.aliases)),
            ("POST", ["aliases"]) => {
                let mine = |a: &&Alias| Some(local(&a.address)) == text("name");
                if let Some(alias) = self.aliases.iter().find(mine) {
                    return Ok(json!(alias));
                }
                let name = match text("name") {
                    Some(name) => self.name(name)?,
                    None => self.suggest(),
                };
                let alias = Alias {
                    id: self.id(),
                    address: format!("{name}@{DOMAIN}"),
                    note: text("note").unwrap_or_default().to_owned(),
                    enabled: true,
                    used: false,
                    last_used: None,
                };
                self.aliases.insert(0, alias.clone());
                Ok(json!(alias))
            }
            ("GET", ["people"]) => {
                let after: i64 = query
                    .strip_prefix("after=")
                    .and_then(|a| a.parse().ok())
                    .unwrap_or(0);
                Ok(json!(
                    self.contacts
                        .iter()
                        .filter(|c| c.id > after)
                        .collect::<Vec<_>>()
                ))
            }
            (_, ["aliases", id, rest @ ..]) => {
                let id: i64 = id.parse().map_err(|_| "not_found")?;
                let at = self
                    .aliases
                    .iter()
                    .position(|a| a.id == id)
                    .ok_or("not_found")?;
                self.on_alias(method, at, rest, &body)
            }
            _ => Err("not_found"),
        }
    }

    fn on_alias(
        &mut self,
        method: &str,
        at: usize,
        rest: &[&str],
        body: &Value,
    ) -> std::result::Result<Value, &'static str> {
        let text = |key: &str| body.get(key).and_then(Value::as_str);
        match (method, rest) {
            ("PATCH", []) => {
                if let Some(name) = text("name")
                    && local(&self.aliases[at].address) != name
                {
                    if self.aliases[at].used {
                        return Err("alias_used");
                    }
                    self.aliases[at].address = format!("{}@{DOMAIN}", self.name(name)?);
                }
                let alias = &mut self.aliases[at];
                if let Some(note) = text("note") {
                    alias.note = note.trim().to_owned();
                }
                if let Some(enabled) = body.get("enabled").and_then(Value::as_bool) {
                    alias.enabled = enabled;
                }
                Ok(json!(alias))
            }
            ("DELETE", []) => {
                if self.aliases[at].used {
                    return Err("alias_used");
                }
                self.aliases.remove(at);
                Ok(Value::Null)
            }
            ("POST", ["people"]) => {
                let Alias { id, enabled, .. } = self.aliases[at];
                if !enabled {
                    return Err("alias_off");
                }
                let people = body["addresses"].as_array().ok_or("request")?;
                let contacts: Vec<Contact> = people
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|address| self.contact(id, address))
                    .collect();
                Ok(json!(contacts))
            }
            _ => Err("not_found"),
        }
    }
}

fn local(address: &str) -> &str {
    address.split('@').next().unwrap_or_default()
}

fn decoded(segment: &str) -> String {
    let mut out = Vec::new();
    let mut bytes = segment.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let hex: Vec<u8> = bytes.by_ref().take(2).collect();
            let byte = std::str::from_utf8(&hex)
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok());
            out.push(byte.unwrap_or(b'?'));
        } else {
            out.push(b);
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Wire for DemoService {
    fn send(&self, request: Request) -> BoxFuture<'_, Result<Reply>> {
        let mut state = self.state();
        state
            .log
            .push(format!("{} {}", request.method, request.path));
        let answer = if state.unreachable {
            Err(Failure::Offline)
        } else if state.broken {
            Err(Failure::Busy(None))
        } else {
            let created = request.method == Method::POST;
            let (status, value) = match state.answer(&request) {
                Ok(value) if created => (StatusCode::CREATED, value),
                Ok(value) => (StatusCode::OK, value),
                Err(word) => (StatusCode::CONFLICT, json!({ "error": word })),
            };
            Ok(Reply {
                status,
                body: value.to_string().into_bytes(),
                retry_after: None,
            })
        };
        Box::pin(std::future::ready(answer))
    }
}
