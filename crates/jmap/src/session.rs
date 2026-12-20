//! The JMAP session resource (RFC 8620 §2): the account, the URLs, the limits.
//!
//! The session is the server's JSON, so every part of it is checked before use:
//!
//! - Each URL (`apiUrl`, `downloadUrl`, `uploadUrl`, `eventSourceUrl`) must be HTTPS on a
//!   [`Hosts`] host and its port, with no user name. A session that names a host of another
//!   site would send the credential there; it is refused before any request goes to it.
//! - The limits (`maxCallsInRequest`, `maxObjectsInGet`, `maxSizeRequest`,
//!   `maxConcurrentRequests`) are clamped between 1 and this crate's own maximum: a server
//!   that says "unlimited" does not make a request without a bound.
//! - The mail account id is a JMAP `Id` (RFC 8620 §1.2: 1 to 255 of `A-Za-z0-9-_`), so it can
//!   go into a URL template and a request unescaped.

use reqwest::Url;
use serde::Deserialize;
use serde_json::{Map, Value};

use hyperbox_core::contract::{Error, Result};

use crate::error;

pub const CORE: &str = "urn:ietf:params:jmap:core";
pub const MAIL: &str = "urn:ietf:params:jmap:mail";
pub const SUBMISSION: &str = "urn:ietf:params:jmap:submission";

/// The most method calls this crate puts in one request.
const MAX_CALLS: usize = 16;
/// The most ids in one `/get`.
const MAX_OBJECTS: usize = 500;
/// The largest request body this crate sends.
const MAX_REQUEST: usize = 10 << 20;
/// The most requests in flight for one account.
pub(crate) const MAX_CONCURRENT: usize = 4;

/// Where a credential may go: the provider profile's pinned hosts on the default HTTPS port,
/// or, with none pinned, any host on the session URL's site (registrable domain) and port. A
/// self-hosted server can listen on another port, as its SRV record says, and can name its API
/// on another host of its own domain: Stalwart serves the session on `mail.example.com` and the
/// API on the public URL it was given, `api.example.com`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hosts(Allowed);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Allowed {
    /// These hosts, each on the default port.
    Pinned(Vec<String>),
    /// The session's own host, or a host of its site, on the session's port. `site` is `None`
    /// for an IP address or a public suffix: then only the host itself.
    Origin {
        host: String,
        site: Option<String>,
        port: Option<u16>,
    },
}

impl Hosts {
    /// `pinned`: the provider profile's hosts (Fastmail: `api.fastmail.com` and
    /// `www.fastmailusercontent.com`, the download host). With none, the session's own site.
    pub(crate) fn new(session: &Url, pinned: &[&str]) -> Self {
        if !pinned.is_empty() {
            return Self(Allowed::Pinned(
                pinned.iter().map(|h| h.to_ascii_lowercase()).collect(),
            ));
        }
        Self(Allowed::Origin {
            host: session.host_str().unwrap_or_default().to_owned(),
            site: session.domain().and_then(site),
            port: session.port(),
        })
    }

    /// `url` is HTTPS on one of the hosts and its port, without a user name. A template's
    /// variable never names the host (`https://{accountId}.example.com/`).
    pub(crate) fn allows(&self, url: &Url) -> bool {
        if url.host_str().is_none_or(|h| h.contains(['{', '}', '%'])) {
            return false;
        }
        let host_ok = match &self.0 {
            Allowed::Pinned(hosts) => {
                url.port().is_none()
                    && url
                        .host_str()
                        .is_some_and(|h| hosts.iter().any(|ok| ok == h))
            }
            Allowed::Origin {
                host,
                site: own,
                port,
            } => {
                url.port() == *port
                    && !host.is_empty()
                    && (url.host_str() == Some(host.as_str())
                        || own.is_some() && url.domain().and_then(site) == *own)
            }
        };
        url.scheme() == "https" && host_ok && url.username().is_empty() && url.password().is_none()
    }
}

/// The registrable domain of a host name (`api.example.co.uk` → `example.co.uk`); `None` for a
/// public suffix itself and for a name with a final dot, which only its own host allows.
fn site(domain: &str) -> Option<String> {
    if domain.ends_with('.') {
        return None;
    }
    psl::domain_str(domain).map(str::to_owned)
}

/// The request limits of the session, after the clamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Method calls in one request (`maxCallsInRequest`).
    pub calls: usize,
    /// Ids in one `/get` (`maxObjectsInGet`).
    pub objects: usize,
    /// Bytes of one request body (`maxSizeRequest`).
    pub request_bytes: usize,
    /// Requests in flight (`maxConcurrentRequests`).
    pub concurrent: usize,
}

/// A checked session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// The primary mail account (`primaryAccounts["urn:ietf:params:jmap:mail"]`).
    pub account: String,
    /// The account may send (`urn:ietf:params:jmap:submission` in its capabilities).
    pub submission: bool,
    pub api: Url,
    /// URL templates (RFC 6570 level 1): checked with their `{…}` variables in place. A later
    /// slice fills them with percent-encoded values.
    pub download: String,
    pub upload: String,
    pub event_source: String,
    /// The session's state: an API answer with another `sessionState` means the session
    /// changed.
    pub state: String,
    pub limits: Limits,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Wire {
    capabilities: Map<String, Value>,
    accounts: Map<String, Value>,
    primary_accounts: Map<String, Value>,
    api_url: String,
    download_url: String,
    upload_url: String,
    event_source_url: String,
    state: String,
}

impl Session {
    /// The session from the server's JSON, checked against `hosts`.
    pub(crate) fn parse(body: &[u8], hosts: &Hosts) -> Result<Self> {
        let wire: Wire = serde_json::from_slice(body).map_err(|_| error::unreadable())?;
        let core = wire.capabilities.get(CORE).ok_or_else(no_mail)?;
        if !wire.capabilities.contains_key(MAIL) {
            return Err(no_mail());
        }
        let account = wire
            .primary_accounts
            .get(MAIL)
            .and_then(Value::as_str)
            .filter(|id| is_id(id))
            .ok_or_else(no_mail)?
            .to_owned();
        let capabilities = wire
            .accounts
            .get(&account)
            .and_then(|a| a.get("accountCapabilities"))
            .and_then(Value::as_object)
            .ok_or_else(error::unreadable)?;
        if !capabilities.contains_key(MAIL) {
            return Err(no_mail());
        }
        let checked = |url: &str| -> Result<Url> {
            Url::parse(url)
                .ok()
                .filter(|url| hosts.allows(url))
                .ok_or_else(error::foreign_host)
        };
        let api = checked(&wire.api_url)?;
        for template in [&wire.download_url, &wire.upload_url, &wire.event_source_url] {
            checked(template)?;
        }
        let limits = Limits {
            calls: limit(core, "maxCallsInRequest", MAX_CALLS)?,
            objects: limit(core, "maxObjectsInGet", MAX_OBJECTS)?,
            request_bytes: limit(core, "maxSizeRequest", MAX_REQUEST)?,
            concurrent: limit(core, "maxConcurrentRequests", MAX_CONCURRENT)?,
        };
        Ok(Self {
            account,
            submission: capabilities.contains_key(SUBMISSION),
            api,
            download: wire.download_url,
            upload: wire.upload_url,
            event_source: wire.event_source_url,
            state: wire.state,
            limits,
        })
    }
}

/// A limit of the core capability, between 1 and `max`. A number past `u64` (also a float)
/// is clamped; a missing one, a string, zero or less is not a session this crate reads.
fn limit(core: &Value, name: &str, max: usize) -> Result<usize> {
    let value = core.get(name).ok_or_else(error::unreadable)?;
    let n = value
        .as_u64()
        .or_else(|| value.as_f64().filter(|f| *f >= 1.0).map(|f| f as u64))
        .filter(|n| *n >= 1)
        .ok_or_else(error::unreadable)?;
    Ok(usize::try_from(n).unwrap_or(usize::MAX).min(max))
}

/// A JMAP `Id` (RFC 8620 §1.2).
pub(crate) fn is_id(id: &str) -> bool {
    (1..=255).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn no_mail() -> Error {
    Error::Rejected("this server does not offer JMAP mail".into())
}
