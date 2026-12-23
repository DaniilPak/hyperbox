//! Under the client: one request to the service and its answer. [`HttpWire`] sends it over HTTPS
//! through `hyperbox-net` (rustls, same-origin redirects only, timeouts); the in-memory
//! [`crate::DemoService`] answers it in the demo, the captures and tests.

use std::sync::Arc;

use hyperbox_core::contract::BoxFuture;
use hyperbox_net::http::retry_after;
use hyperbox_net::{Budget, Http, Lane, Limiter, Transport};
use reqwest::header::{CONTENT_TYPE, HeaderMap};
use reqwest::{Method, StatusCode};
use url::Url;

use crate::error::{Failure, Refusal, Result};

const DEFAULT_URL: &str = env!("HYPERBOX_ALIASES_URL");

/// Where the service is. A debug build takes `HYPERBOX_ALIASES_URL` from its environment.
pub fn base_url() -> String {
    std::env::var("HYPERBOX_ALIASES_URL")
        .ok()
        .filter(|v| cfg!(debug_assertions) && !v.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_URL.to_owned())
}

/// One call. Its parts that come from outside are already encoded.
#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    pub method: Method,
    pub path: String,
    /// JSON.
    pub body: Option<Vec<u8>>,
    /// The device key.
    pub key: Option<Arc<str>>,
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Request")
            .field("method", &self.method)
            .finish_non_exhaustive()
    }
}

/// A whole answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub status: StatusCode,
    pub body: Vec<u8>,
    /// Seconds from `Retry-After`.
    pub retry_after: Option<u64>,
}

pub trait Wire: Send + Sync {
    fn send(&self, request: Request) -> BoxFuture<'_, Result<Reply>>;
}

/// The service over HTTPS.
pub struct HttpWire {
    base: String,
    http: Http,
}

/// The service takes 120 requests a minute from one network address.
const BUDGET: Budget = Budget {
    rate: 1.5,
    min_rate: 0.5,
    burst: 20.0,
};
const MAX_ANSWER: usize = 1 << 20;

impl HttpWire {
    pub fn new(base: &str) -> Result<Self> {
        Self::build(base, true)
    }

    /// A local test server without TLS: only for tests.
    pub fn insecure_for_tests(base: &str) -> Result<Self> {
        Self::build(base, false)
    }

    fn build(base: &str, https_only: bool) -> Result<Self> {
        let invalid = Failure::Refused(Refusal::Other);
        Url::parse(base).map_err(|_| invalid)?;
        let mut builder = Http::builder().https_only(https_only);
        if !https_only {
            builder = builder.without_timeouts();
        }
        let http = builder
            .build(Arc::new(Limiter::new(BUDGET)), busy)
            .map_err(|_| invalid)?;
        Ok(Self {
            base: base.trim_end_matches('/').to_owned(),
            http,
        })
    }

    async fn call(&self, request: Request) -> Result<Reply> {
        let url = Url::parse(&format!("{}{}", self.base, request.path))
            .map_err(|_| Failure::Refused(Refusal::Other))?;
        self.http.limiter().take(1, Lane::Now).await;
        let mut builder = self.http.request(request.method, url);
        if let Some(key) = &request.key {
            builder = builder.bearer_auth(key);
        }
        if let Some(body) = request.body {
            builder = builder.header(CONTENT_TYPE, "application/json").body(body);
        }
        let answer = self
            .http
            .send_limited(builder, None, MAX_ANSWER)
            .await
            .map_err(|e| match e {
                Transport::Invalid(_) => Failure::Refused(Refusal::Other),
                Transport::Offline(_) | Transport::Cut { .. } => Failure::Offline,
            })?;
        if answer.too_large || answer.cut {
            return Err(Failure::Offline);
        }
        Ok(Reply {
            status: answer.status,
            retry_after: answer.busy.or_else(|| retry_after(&answer.headers)),
            body: answer.body,
        })
    }
}

/// A 503 holds the next calls. The service's own 429 is about one kind of call only.
fn busy(status: StatusCode, headers: &HeaderMap, _: &[u8]) -> Option<u64> {
    (status == StatusCode::SERVICE_UNAVAILABLE).then(|| retry_after(headers).unwrap_or(10))
}

impl Wire for HttpWire {
    fn send(&self, request: Request) -> BoxFuture<'_, Result<Reply>> {
        Box::pin(self.call(request))
    }
}

/// One path segment: nothing in it can change the path.
pub(crate) fn segment(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    for byte in id.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_segment_cannot_leave_its_place_in_the_path() {
        assert_eq!(segment("../x"), "%2E%2E%2Fx");
        assert_eq!(segment("a?b#c d"), "a%3Fb%23c%20d");
    }

    #[tokio::test]
    async fn plain_http_is_refused_outside_tests() {
        let wire = HttpWire::new("http://aliases.example.com").unwrap();
        let request = Request {
            method: Method::GET,
            path: "/v1/aliases".into(),
            body: None,
            key: Some("secret".into()),
        };
        assert!(!format!("{request:?}").contains("secret"));
        assert_eq!(
            wire.send(request).await,
            Err(Failure::Refused(Refusal::Other))
        );
    }
}
