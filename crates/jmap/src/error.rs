//! JMAP failures to the contract's [`Error`], sorted by what the app does about them.
//!
//! | The server says | Error |
//! | --- | --- |
//! | HTTP 401, also after one token refresh | `Auth`: sign in again |
//! | HTTP 403 (the token does not open JMAP: a scope is missing) | `Auth` |
//! | HTTP 429 | `Server` with `retry_after` (30 s when the server names no time) |
//! | a `limit` on requests in flight (`maxConcurrentRequests`, `maxConcurrentUpload`) | `Server` with `retry_after` 1 s: the account's other clients (another computer, a phone) count too |
//! | HTTP 5xx | `Server`, `retry_after` from `Retry-After` |
//! | HTTP 404 | `NotFound` |
//! | a request-level problem (RFC 8620 §3.6.1: `unknownCapability`, `notJSON`, `notRequest`, `limit`), another 4xx, a 3xx (never followed) | `Rejected`: the same request fails again |
//! | method `cannotCalculateChanges`, `anchorNotFound` | `CursorExpired`: sync again from the start |
//! | method `serverUnavailable`, `serverFail`, `serverPartialFail`, `stateMismatch` | `Server`: a later try can work |
//! | method `accountNotFound` | `Server`: the next try reads the session again |
//! | any other method error (`invalidArguments`, `forbidden`, `requestTooLarge`, …) | `Rejected` |
//! | no connection, an answer that was cut | `Offline` |
//! | a body that is not JMAP's JSON, longer than the limit; a session URL on another host | `Server` |
//!
//! A busy answer holds every request of the account (`Http`'s busy hook). No text holds a URL,
//! an id, a token or the server's `description` (it can name the account); only the HTTP
//! status and the JMAP error type, when it is a plain name.

use hyperbox_core::contract::Error;
use hyperbox_net::Transport;
use hyperbox_net::http::retry_after;
use reqwest::StatusCode;
use reqwest::header::HeaderMap;
use serde_json::Value;

/// Seconds to wait after a 429 without `Retry-After`.
const BUSY_WAIT: u64 = 30;
/// Seconds to wait after a limit on requests in flight: one of them ends soon.
const IN_FLIGHT_WAIT: u64 = 1;

/// The `ResponseHook`: the seconds to wait after a "too much, slow down" answer.
pub(crate) fn busy(status: StatusCode, headers: &HeaderMap, body: &[u8]) -> Option<u64> {
    match status {
        StatusCode::TOO_MANY_REQUESTS => retry_after(headers).or(Some(BUSY_WAIT)),
        s if s.is_server_error() => retry_after(headers),
        StatusCode::BAD_REQUEST if in_flight_limit(body) => Some(IN_FLIGHT_WAIT),
        _ => None,
    }
}

/// The answer is RFC 8620's `limit` problem for requests in flight (§3.6.1): the same request
/// works when fewer are in flight. Stalwart counts every client of the account.
fn in_flight_limit(body: &[u8]) -> bool {
    let Ok(problem) = serde_json::from_slice::<Value>(body) else {
        return false;
    };
    problem.get("type").and_then(Value::as_str) == Some("urn:ietf:params:jmap:error:limit")
        && matches!(
            problem.get("limit").and_then(Value::as_str),
            Some("maxConcurrentRequests" | "maxConcurrentUpload")
        )
}

/// The error for an HTTP answer that is not a success.
pub(crate) fn from_status(status: StatusCode, busy: Option<u64>, body: &[u8]) -> Error {
    let kind = serde_json::from_slice::<Value>(body).ok().and_then(|v| {
        v.get("type")
            .and_then(Value::as_str)
            .and_then(plain)
            .map(str::to_owned)
    });
    let message = match kind {
        Some(kind) => format!("the JMAP server answered {status} ({kind})"),
        None => format!("the JMAP server answered {status}"),
    };
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Error::Auth(message),
        StatusCode::NOT_FOUND => Error::NotFound(message),
        _ if busy.is_some() => Error::Server {
            message,
            retry_after: busy,
        },
        s if s.is_server_error() => Error::Server {
            message,
            retry_after: None,
        },
        _ => Error::Rejected(message),
    }
}

/// The error for a method response `["error", {"type": …}, id]` (RFC 8620 §3.6.2, RFC 8621).
pub(crate) fn from_method(args: &Value) -> Error {
    let kind = args.get("type").and_then(Value::as_str).unwrap_or("");
    let message = match plain(kind) {
        Some(kind) => format!("the JMAP server refused a request ({kind})"),
        None => "the JMAP server refused a request".to_owned(),
    };
    match kind {
        "cannotCalculateChanges" | "anchorNotFound" => Error::CursorExpired(message),
        "serverUnavailable" | "serverFail" | "serverPartialFail" | "stateMismatch"
        | "accountNotFound" => Error::Server {
            message,
            retry_after: None,
        },
        _ => Error::Rejected(message),
    }
}

/// A JMAP error type with its `urn:ietf:params:jmap:error:` prefix taken off, only when it is
/// a plain name: it is shown, so it holds nothing the server chose freely.
fn plain(kind: &str) -> Option<&str> {
    let kind = kind
        .strip_prefix("urn:ietf:params:jmap:error:")
        .unwrap_or(kind);
    let is_plain =
        (1..=64).contains(&kind.len()) && kind.bytes().all(|b| b.is_ascii_alphanumeric());
    is_plain.then_some(kind)
}

/// A request without a whole answer. The transport's text holds no URL.
pub(crate) fn from_transport(err: Transport) -> Error {
    match err {
        Transport::Invalid(text) => Error::Invalid(format!("bad JMAP request: {text}")),
        Transport::Offline(text) | Transport::Cut { message: text, .. } => {
            Error::Offline(format!("the JMAP server is not reachable: {text}"))
        }
    }
}

fn server(message: &str) -> Error {
    Error::Server {
        message: message.into(),
        retry_after: None,
    }
}

/// A success answer whose body is not the JSON JMAP documents.
pub(crate) fn unreadable() -> Error {
    server("the JMAP server sent an answer this app cannot read")
}

/// An answer longer than this crate reads.
pub(crate) fn too_large() -> Error {
    server("the JMAP server sent an answer that is too large")
}

/// The session names a URL off the pinned hosts: the token never goes there.
pub(crate) fn foreign_host() -> Error {
    server("the JMAP session names a server at another address")
}

/// A message larger than this crate reads.
pub(crate) fn blob_too_large() -> Error {
    Error::Rejected("this message is larger than 64 MB, the most this app reads".into())
}

/// A blob of an Email that the server still lists: a later try can work.
pub(crate) fn blob_missing() -> Error {
    server("the JMAP server did not give the message's content")
}

/// One method call is larger than the server takes in a request: it cannot be split.
pub(crate) fn call_too_large() -> Error {
    Error::Rejected("a JMAP request is larger than the server takes".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn method_errors_map_to_what_the_app_does() {
        let kind = |t: &str| from_method(&json!({ "type": t }));
        for t in ["cannotCalculateChanges", "anchorNotFound"] {
            assert!(matches!(kind(t), Error::CursorExpired(_)), "{t}");
        }
        for t in [
            "serverUnavailable",
            "serverFail",
            "serverPartialFail",
            "stateMismatch",
            "accountNotFound",
        ] {
            assert!(matches!(kind(t), Error::Server { .. }), "{t}");
        }
        for t in [
            "invalidArguments",
            "unknownMethod",
            "forbidden",
            "requestTooLarge",
            "invalidResultReference",
            "accountReadOnly",
            "somethingNew",
            "",
        ] {
            assert!(matches!(kind(t), Error::Rejected(_)), "{t}");
        }
        assert!(matches!(from_method(&json!([])), Error::Rejected(_)));
    }

    /// Stalwart's answer past `maxConcurrentRequests` (a real one): the account waits a second
    /// and tries again; any other limit is the request's own and fails again.
    #[test]
    fn a_limit_on_requests_in_flight_is_busy_not_rejected() {
        let headers = HeaderMap::new();
        let in_flight = br#"{"type":"urn:ietf:params:jmap:error:limit","status":400,"detail":"The request exceeds the maximum number of concurrent requests.","limit":"maxConcurrentRequests"}"#;
        let wait = busy(StatusCode::BAD_REQUEST, &headers, in_flight);
        assert_eq!(wait, Some(1));
        assert!(matches!(
            from_status(StatusCode::BAD_REQUEST, wait, in_flight),
            Error::Server {
                retry_after: Some(1),
                ..
            }
        ));
        let upload =
            br#"{"type":"urn:ietf:params:jmap:error:limit","limit":"maxConcurrentUpload"}"#;
        assert_eq!(busy(StatusCode::BAD_REQUEST, &headers, upload), Some(1));
        for body in [
            &br#"{"type":"urn:ietf:params:jmap:error:limit","limit":"maxSizeRequest"}"#[..],
            br#"{"type":"urn:ietf:params:jmap:error:limit","limit":"maxCallsInRequest"}"#,
            br#"{"type":"urn:ietf:params:jmap:error:notRequest","limit":"maxConcurrentRequests"}"#,
            br#"{"type":"urn:ietf:params:jmap:error:limit"}"#,
            b"not json",
            b"",
        ] {
            assert_eq!(busy(StatusCode::BAD_REQUEST, &headers, body), None);
        }
        assert_eq!(busy(StatusCode::FORBIDDEN, &headers, in_flight), None);
    }

    #[test]
    fn http_errors_map_to_what_the_app_does() {
        let limit = br#"{"type":"urn:ietf:params:jmap:error:limit","limit":"maxSizeRequest"}"#;
        let err = from_status(StatusCode::BAD_REQUEST, None, limit);
        assert_eq!(
            err,
            Error::Rejected("the JMAP server answered 400 Bad Request (limit)".into())
        );
        assert!(matches!(
            from_status(StatusCode::FORBIDDEN, None, b""),
            Error::Auth(_)
        ));
        assert!(matches!(
            from_status(StatusCode::UNAUTHORIZED, None, b""),
            Error::Auth(_)
        ));
        assert!(matches!(
            from_status(StatusCode::NOT_FOUND, None, b""),
            Error::NotFound(_)
        ));
        assert_eq!(
            from_status(StatusCode::TOO_MANY_REQUESTS, Some(7), b""),
            Error::Server {
                message: "the JMAP server answered 429 Too Many Requests".into(),
                retry_after: Some(7)
            }
        );
        assert!(matches!(
            from_status(StatusCode::BAD_GATEWAY, None, b""),
            Error::Server {
                retry_after: None,
                ..
            }
        ));
        assert!(matches!(
            from_status(StatusCode::MOVED_PERMANENTLY, None, b""),
            Error::Rejected(_)
        ));
    }

    #[test]
    fn the_server_text_never_reaches_an_error() {
        let free = json!({
            "type": "urn:ietf:params:jmap:error:lina@example.com https://evil.example/",
            "description": "account lina@example.com"
        });
        let text = from_method(&free).to_string();
        assert!(!text.contains("lina") && !text.contains("evil"), "{text}");
        let body = free.to_string();
        let text = from_status(StatusCode::BAD_REQUEST, None, body.as_bytes()).to_string();
        assert!(!text.contains("lina") && !text.contains("evil"), "{text}");
    }
}
