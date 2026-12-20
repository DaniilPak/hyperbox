//! The transport: the session fetch and the method calls, on the account's `Http`.
//!
//! Limits. Fastmail names no request rate (fastmail.com/dev and its API terms, checked
//! 2026-11-20): it answers 429 and a `rateLimit` SetError. RFC 8620 gives the rest in the
//! session. So this crate keeps:
//! - a token bucket of [`BUDGET`]; a 429 or a 503 with `Retry-After` holds every request of
//!   the account (`Http`'s busy hook), and a 429 halves the rate;
//! - `maxConcurrentRequests` in flight;
//! - `maxCallsInRequest` calls and `maxSizeRequest` bytes per request: [`Api::call`] splits the
//!   calls into as many requests as needed, in order, and stops at the first error.
//!
//! After a 401 one request refreshes the token while the others wait at the account's gate; a
//! second 401 is `Auth`. A password sign-in reads the password for each request and keeps
//! none (docs/adr/0016 D7); its 401 is `Auth` at once, as a new read gives the same password.

use std::sync::{Arc, Mutex, PoisonError};

use hyperbox_core::contract::{Error, Result};
use hyperbox_net::{Answer, Budget, ErrorStatusHook, Gate, Http, Lane, Limiter, Transport};
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest::{Method, StatusCode, Url};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Semaphore;

use crate::SignIn;
use crate::body::fill;
use crate::error;
use crate::session::{CORE, Hosts, MAIL, MAX_CONCURRENT, SUBMISSION, Session};

/// Requests per second: no provider names one, so this stays low.
const BUDGET: Budget = Budget {
    rate: 5.0,
    min_rate: 0.5,
    burst: 10.0,
};
/// The body limit of the session.
const SESSION_LIMIT: usize = 1 << 20;
/// The body limit of an API answer.
const ANSWER_LIMIT: usize = 32 << 20;

/// A request body and its media type.
pub(crate) struct Body {
    pub bytes: Vec<u8>,
    pub kind: &'static str,
}

impl Body {
    fn json(text: String) -> Self {
        Self {
            bytes: text.into_bytes(),
            kind: "application/json",
        }
    }
}

/// What a request is for. A request that sends mail must never be sent twice when the server
/// may have taken it: an answer cut after it went out, or a server error, is
/// `SendUnconfirmed`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Read,
    Send,
}

/// One method call.
#[derive(Debug, Clone)]
pub(crate) struct Call {
    pub name: &'static str,
    pub args: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Answered {
    method_responses: Vec<(String, Value, String)>,
    session_state: Option<String>,
}

/// More tries of a request that met the server's limit on requests in flight.
const IN_FLIGHT_TRIES: usize = 3;

pub(crate) struct Api {
    http: Http,
    sign_in: SignIn,
    gate: Gate,
    /// [`MAX_CONCURRENT`] permits; each request takes enough of them that at most the
    /// session's `maxConcurrentRequests` are in flight.
    slots: Semaphore,
    session_url: Url,
    hosts: Hosts,
    session: Mutex<Option<Arc<Session>>>,
    /// Where requests go instead: a test fake's origin (feature `fake` only).
    route: Option<Url>,
}

impl Api {
    pub(crate) fn new(
        sign_in: SignIn,
        session: &str,
        pinned: &[&str],
        route: Option<Url>,
    ) -> Result<Self> {
        let bad = || Error::Invalid("the JMAP session address is not a pinned HTTPS URL".into());
        let session_url = Url::parse(session).map_err(|_| bad())?;
        let hosts = Hosts::new(&session_url, pinned);
        if !hosts.allows(&session_url) {
            return Err(bad());
        }
        // A fake's local server has no TLS.
        let http = Http::builder()
            .https_only(route.is_none())
            .build(Arc::new(Limiter::new(BUDGET)), ErrorStatusHook(error::busy))
            .map_err(error::from_transport)?;
        Ok(Self {
            http,
            sign_in,
            gate: Gate::default(),
            slots: Semaphore::new(MAX_CONCURRENT),
            session_url,
            hosts,
            session: Mutex::default(),
            route,
        })
    }

    /// The session, read again from the server.
    pub(crate) async fn fetch_session(&self) -> Result<Arc<Session>> {
        self.fetch_session_in(Lane::Sync).await
    }

    pub(crate) async fn fetch_session_in(&self, lane: Lane) -> Result<Arc<Session>> {
        let answer = self
            .send(
                Method::GET,
                &self.session_url,
                None,
                SESSION_LIMIT,
                1,
                lane,
                Purpose::Read,
            )
            .await?;
        let body = self.success(answer).await?;
        let session = Arc::new(Session::parse(&body, &self.hosts)?);
        *self.session.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&session));
        Ok(session)
    }

    /// The last session read, or a new one.
    pub(crate) async fn session(&self) -> Result<Arc<Session>> {
        self.session_in(Lane::Sync).await
    }

    pub(crate) async fn session_in(&self, lane: Lane) -> Result<Arc<Session>> {
        let known = self
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        match known {
            Some(session) => Ok(session),
            None => self.fetch_session_in(lane).await,
        }
    }

    /// Each call's arguments, in order, in [`Lane::Sync`].
    pub(crate) async fn call(&self, calls: &[Call]) -> Result<Vec<Value>> {
        self.call_in(calls, Lane::Sync).await
    }

    /// Each call's arguments, in order. The calls go in as few requests as the session's limits
    /// allow; a call must not refer to the result of another (`#ids`), as they may go in two
    /// requests. The first error stops the rest.
    pub(crate) async fn call_in(&self, calls: &[Call], lane: Lane) -> Result<Vec<Value>> {
        let session = self.session_in(lane).await?;
        let mut out = Vec::with_capacity(calls.len());
        let mut rest = calls;
        while !rest.is_empty() {
            let (body, taken) = batch(rest, &session)?;
            let answer = self
                .send(
                    Method::POST,
                    &session.api,
                    Some(Body::json(body)),
                    ANSWER_LIMIT,
                    session.limits.concurrent,
                    lane,
                    Purpose::Read,
                )
                .await?;
            let answer = self.success(answer).await?;
            let answered: Answered =
                serde_json::from_slice(&answer).map_err(|_| error::unreadable())?;
            if answered.session_state.as_deref() != Some(session.state.as_str()) {
                // The session changed: the next call reads it again.
                *self.session.lock().unwrap_or_else(PoisonError::into_inner) = None;
            }
            for (index, call) in rest[..taken].iter().enumerate() {
                out.push(response(&answered, call, &call_id(index), &self.session)?);
            }
            rest = &rest[taken..];
        }
        Ok(out)
    }

    /// Each call's arguments, in order, from one request that sends mail: the calls may refer
    /// to each other's results (`#id`), so they never split. An answer that may follow a send
    /// is read with care: a cut answer, a server error or an unreadable body is
    /// `SendUnconfirmed`, as is a server failure of `EmailSubmission/set`. Another method error
    /// is the method's own (nothing sent).
    pub(crate) async fn submit(&self, calls: &[Call]) -> Result<Vec<Value>> {
        self.together(calls, Lane::Now, Purpose::Send).await
    }

    /// Each call's arguments, in order, from one request: a call may refer to the result of
    /// an earlier one (`#ids` with `resultOf` [`call_id`]), so one round trip does the work of
    /// several. The first error in call order stops it.
    pub(crate) async fn linked(&self, calls: &[Call], lane: Lane) -> Result<Vec<Value>> {
        self.together(calls, lane, Purpose::Read).await
    }

    async fn together(&self, calls: &[Call], lane: Lane, purpose: Purpose) -> Result<Vec<Value>> {
        let session = self.session_in(lane).await?;
        let (body, taken) = batch(calls, &session)?;
        if taken < calls.len() {
            return Err(error::call_too_large());
        }
        let answer = self
            .send(
                Method::POST,
                &session.api,
                Some(Body::json(body)),
                ANSWER_LIMIT,
                session.limits.concurrent,
                lane,
                purpose,
            )
            .await?;
        let sent = purpose == Purpose::Send;
        if sent && (answer.cut || (answer.status.is_server_error() && answer.busy.is_none())) {
            return Err(Error::SendUnconfirmed);
        }
        let answer = self.success(answer).await?;
        let answered: Answered = serde_json::from_slice(&answer).map_err(|_| {
            if sent {
                Error::SendUnconfirmed
            } else {
                error::unreadable()
            }
        })?;
        if answered.session_state.as_deref() != Some(session.state.as_str()) {
            *self.session.lock().unwrap_or_else(PoisonError::into_inner) = None;
        }
        calls
            .iter()
            .enumerate()
            .map(|(index, call)| {
                match response(&answered, call, &call_id(index), &self.session) {
                    // After `serverFail` or `serverPartialFail` the server's state is undefined
                    // (RFC 8620 §3.6.2): the submission may have gone, so it is never retried.
                    Err(Error::Server { .. }) if sent && call.name == "EmailSubmission/set" => {
                        Err(Error::SendUnconfirmed)
                    }
                    answer => answer,
                }
            })
            .collect()
    }

    /// Uploads `body` (RFC 8620 §6.1) and gives its blob id.
    pub(crate) async fn upload(&self, body: Body) -> Result<String> {
        let session = self.session_in(Lane::Now).await?;
        let url = fill(&session.upload, &[("accountId", &session.account)])?;
        let answer = self
            .send(
                Method::POST,
                &url,
                Some(body),
                SESSION_LIMIT,
                session.limits.concurrent,
                Lane::Now,
                Purpose::Read,
            )
            .await?;
        let answer = self.success(answer).await?;
        let uploaded: Value = serde_json::from_slice(&answer).map_err(|_| error::unreadable())?;
        uploaded["blobId"]
            .as_str()
            .filter(|id| crate::session::is_id(id))
            .map(str::to_owned)
            .ok_or_else(error::unreadable)
    }

    /// Opens a long-lived stream at `url` (the EventSource, RFC 8620 §7.3): the answer with its
    /// body still to read. It goes past the account's rate limit: there is one at a time. A
    /// refused token is dropped and the stream is `Server`, so the next try gets a new one; a
    /// refused password is `Auth`.
    pub(crate) async fn open_stream(&self, url: &Url) -> Result<reqwest::Response> {
        if !self.hosts.allows(url) {
            return Err(error::foreign_host());
        }
        let req = self
            .http
            .request(Method::GET, self.routed(url))
            .header(ACCEPT, "text/event-stream");
        let (req, token) = match &self.sign_in {
            SignIn::Bearer(token) => {
                let access = token.access_token().await?;
                (req.bearer_auth(&access), Some((token, access)))
            }
            SignIn::Password { user, password } => {
                (req.basic_auth(user, Some(password.password().await?)), None)
            }
        };
        let answer = req.send().await.map_err(|err| {
            error::from_transport(Transport::Offline(err.without_url().to_string()))
        })?;
        let status = answer.status();
        if status.is_success() {
            return Ok(answer);
        }
        match (status, token) {
            (StatusCode::UNAUTHORIZED, Some((token, access))) => {
                token.invalidate(&access);
                Err(Error::Server {
                    message: "the JMAP server refused the token: a new one comes next".into(),
                    retry_after: None,
                })
            }
            (StatusCode::UNAUTHORIZED, None) => Err(refused()),
            _ => Err(error::from_status(status, None, b"")),
        }
    }

    /// A blob at `url` (a filled `downloadUrl`), at most `max` bytes: the read stops past
    /// them, and the blob is `Rejected` (the same request gives the same size again). A URL off
    /// the pinned hosts gets no request. A 404 is `Server`: only the Email's own `notFound`
    /// says that a message is gone.
    pub(crate) async fn download(&self, url: &Url, max: usize, lane: Lane) -> Result<Vec<u8>> {
        if !self.hosts.allows(url) {
            return Err(error::foreign_host());
        }
        let session = self.session_in(lane).await?;
        let answer = self
            .send(
                Method::GET,
                url,
                None,
                max,
                session.limits.concurrent,
                lane,
                Purpose::Read,
            )
            .await?;
        if answer.too_large {
            return Err(error::blob_too_large());
        }
        if answer.status == StatusCode::NOT_FOUND {
            return Err(error::blob_missing());
        }
        self.success(answer).await
    }

    async fn success(&self, answer: Answer) -> Result<Vec<u8>> {
        if answer.is_success() {
            return Ok(answer.body);
        }
        if answer.too_large {
            return Err(error::too_large());
        }
        if answer.status == StatusCode::TOO_MANY_REQUESTS {
            self.http.limiter().slow_down().await;
        }
        Err(error::from_status(answer.status, answer.busy, &answer.body))
    }

    /// One request, and once more with a new token after a 401. Every whole answer is `Ok`
    /// whatever its status, except a 401 after the refresh, or after a password.
    #[allow(clippy::too_many_arguments)]
    async fn send(
        &self,
        method: Method,
        url: &Url,
        body: Option<Body>,
        max: usize,
        concurrent: usize,
        lane: Lane,
        purpose: Purpose,
    ) -> Result<Answer> {
        let token = match &self.sign_in {
            SignIn::Bearer(token) => token,
            SignIn::Password { user, password } => {
                let password = password.password().await?;
                let answer = self
                    .attempt(
                        &method,
                        url,
                        body.as_ref(),
                        max,
                        concurrent,
                        (lane, purpose),
                        Auth::Basic(user, &password),
                    )
                    .await?;
                if answer.refresh {
                    return Err(refused());
                }
                return Ok(answer);
            }
        };
        let pass = self.gate.pass().await;
        let mut access = token.access_token().await?;
        for attempt in 0..2 {
            let answer = self
                .attempt(
                    &method,
                    url,
                    body.as_ref(),
                    max,
                    concurrent,
                    (lane, purpose),
                    Auth::Bearer(&access),
                )
                .await?;
            if !answer.refresh {
                return Ok(answer);
            }
            if attempt == 0 {
                access = self
                    .gate
                    .refresh(pass, || token.invalidate(&access), || token.access_token())
                    .await?;
                continue;
            }
            token.invalidate(&access);
        }
        Err(refused())
    }

    #[allow(clippy::too_many_arguments)]
    async fn attempt(
        &self,
        method: &Method,
        url: &Url,
        body: Option<&Body>,
        max: usize,
        concurrent: usize,
        (lane, purpose): (Lane, Purpose),
        auth: Auth<'_>,
    ) -> Result<Answer> {
        self.http.limiter().take(1, lane).await;
        let permits = MAX_CONCURRENT.div_ceil(concurrent.clamp(1, MAX_CONCURRENT));
        let _slots = self
            .slots
            .acquire_many(permits as u32)
            .await
            .expect("the semaphore stays open");
        let mut tries = 0;
        loop {
            let req = self.http.request(method.clone(), self.routed(url));
            let mut req = match auth {
                Auth::Bearer(token) => req.bearer_auth(token),
                Auth::Basic(user, password) => req.basic_auth(user, Some(password)),
            };
            if let Some(body) = body {
                req = req.header(CONTENT_TYPE, body.kind).body(body.bytes.clone());
            }
            let answer = self
                .http
                .send_limited(req, None, max)
                .await
                .map_err(|err| match (purpose, err) {
                    (Purpose::Send, Transport::Cut { .. }) => Error::SendUnconfirmed,
                    (_, err) => error::from_transport(err),
                })?;
            // A 400 that the hook calls busy is the limit on requests in flight: a request-level
            // problem, so the server did none of it, and a submission can go again too. `Http`
            // held the account for its wait already.
            if answer.status == StatusCode::BAD_REQUEST
                && answer.busy.is_some()
                && tries < IN_FLIGHT_TRIES
            {
                tries += 1;
                continue;
            }
            return Ok(answer);
        }
    }

    /// Where the request goes: the server, or a test fake. `Http` sends HTTPS only (not to a
    /// fake) and follows a redirect only on the same origin.
    fn routed(&self, url: &Url) -> Url {
        let Some(route) = &self.route else {
            return url.clone();
        };
        let mut routed = route.clone();
        routed.set_path(url.path());
        routed.set_query(url.query());
        routed
    }
}

/// The credential of one request.
#[derive(Clone, Copy)]
enum Auth<'a> {
    Bearer(&'a str),
    /// The user name and the password.
    Basic(&'a str, &'a str),
}

fn refused() -> Error {
    Error::Auth("the JMAP server refused the sign-in: sign in again".into())
}

/// The id of the `index`th call of a request: the `resultOf` of a reference to its result.
pub(crate) fn call_id(index: usize) -> String {
    format!("c{index}")
}

/// The body of the next request and how many of `calls` it holds: at most `maxCallsInRequest`
/// calls and `maxSizeRequest` bytes.
fn batch(calls: &[Call], session: &Session) -> Result<(String, usize)> {
    let sends = calls
        .iter()
        .any(|c| c.name.starts_with("Identity/") || c.name.starts_with("EmailSubmission/"));
    let using: &[&str] = if sends {
        &[CORE, MAIL, SUBMISSION]
    } else {
        &[CORE, MAIL]
    };
    let body = |n: usize| {
        let calls: Vec<Value> = calls[..n]
            .iter()
            .enumerate()
            .map(|(i, c)| json!([c.name, c.args, call_id(i)]))
            .collect();
        json!({ "using": using, "methodCalls": calls }).to_string()
    };
    let mut n = calls.len().min(session.limits.calls);
    loop {
        let text = body(n);
        if text.len() <= session.limits.request_bytes {
            return Ok((text, n));
        }
        if n == 1 {
            return Err(error::call_too_large());
        }
        n /= 2;
    }
}

/// The arguments of the first response to `id`; the error a method answered with.
fn response(
    answered: &Answered,
    call: &Call,
    id: &str,
    session: &Mutex<Option<Arc<Session>>>,
) -> Result<Value> {
    let (name, args, _) = answered
        .method_responses
        .iter()
        .find(|(_, _, of)| of == id)
        .ok_or_else(error::unreadable)?;
    if name == "error" {
        let err = error::from_method(args);
        if args.get("type").and_then(Value::as_str) == Some("accountNotFound") {
            *session.lock().unwrap_or_else(PoisonError::into_inner) = None;
        }
        return Err(err);
    }
    if name != call.name || !args.is_object() {
        return Err(error::unreadable());
    }
    Ok(args.clone())
}
