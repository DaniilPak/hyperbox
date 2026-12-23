//! The service's answers as what the app does about them (docs/adr/0016 D4). No text here holds
//! a URL, a key or an address.

use hyperbox_core::contract::Error;
use reqwest::StatusCode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// The service cannot be reached: ask again later.
    Offline,
    /// The service is busy or has a problem: ask again, after this many seconds when known.
    Busy(Option<u64>),
    /// The service does not know this device (any more): the inbox check starts again.
    Key,
    /// The service refused this for good.
    Refused(Refusal),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    NameTaken,
    NameReserved,
    NameShort,
    NameCharacters,
    /// Somebody knows the alias: its name stays, and it cannot go away.
    AliasUsed,
    AliasOff,
    /// The code is wrong, old or used.
    Code,
    /// The service cannot check an inbox with this address.
    Address,
    /// The service takes no more new people today.
    Full,
    /// Too many aliases, new people or requests for now.
    TooMany,
    NotFound,
    /// Hyperbox asked for something the service does not know.
    Other,
}

pub type Result<T> = std::result::Result<T, Failure>;

impl Failure {
    /// The same request can work later.
    pub fn retries(self) -> bool {
        matches!(self, Failure::Offline | Failure::Busy(_))
    }

    /// The failure of an answer that is no success. `word`: its `error`.
    pub(crate) fn of(status: StatusCode, word: &str, retry_after: Option<u64>) -> Self {
        use Refusal::*;
        let refusal = match word {
            "key" => return Failure::Key,
            "server" => return Failure::Busy(retry_after),
            "name_taken" => NameTaken,
            "name_reserved" => NameReserved,
            "name_short" => NameShort,
            "name_characters" => NameCharacters,
            "alias_used" => AliasUsed,
            "alias_off" => AliasOff,
            "code" => Code,
            "address" => Address,
            "full" => Full,
            "too_many" => TooMany,
            "not_found" => NotFound,
            _ if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS => {
                return Failure::Busy(retry_after);
            }
            _ => Other,
        };
        Failure::Refused(refusal)
    }
}

/// What the Outbox does with a Message from an alias that could not leave.
impl From<Failure> for Error {
    fn from(failure: Failure) -> Self {
        let rejected = |text: &str| Error::Rejected(text.to_owned());
        match failure {
            Failure::Offline => Error::Offline("Hyperbox cannot reach the alias service.".into()),
            Failure::Busy(retry_after) => Error::Server {
                message: "The alias service is busy.".into(),
                retry_after,
            },
            Failure::Refused(Refusal::TooMany) => Error::Server {
                message: "You wrote to many new people from aliases today.".into(),
                retry_after: Some(60 * 60),
            },
            Failure::Key => {
                rejected("Hyperbox must check your inbox again. Make an alias to start.")
            }
            Failure::Refused(Refusal::AliasOff) => {
                rejected("This alias is off. Turn it on in Settings, or choose another sender.")
            }
            Failure::Refused(Refusal::NotFound) => {
                rejected("This alias is gone. Choose another sender.")
            }
            Failure::Refused(_) => {
                rejected("The alias service refused this message. Choose another sender.")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_answer_maps_to_what_the_app_does() {
        let of = |status: u16, word| Failure::of(StatusCode::from_u16(status).unwrap(), word, None);
        assert_eq!(of(401, "key"), Failure::Key);
        assert_eq!(of(409, "name_taken"), Failure::Refused(Refusal::NameTaken));
        assert_eq!(of(429, "too_many"), Failure::Refused(Refusal::TooMany));
        assert_eq!(of(429, "full"), Failure::Refused(Refusal::Full));
        assert_eq!(of(503, "server"), Failure::Busy(None));
        // A proxy page has no word.
        assert_eq!(of(502, ""), Failure::Busy(None));
        assert_eq!(of(429, ""), Failure::Busy(None));
        assert_eq!(of(418, "teapot"), Failure::Refused(Refusal::Other));
    }

    #[test]
    fn only_a_failure_that_can_pass_is_tried_again() {
        assert!(Error::from(Failure::Offline).is_transient());
        assert!(Error::from(Failure::Busy(None)).is_transient());
        assert!(Error::from(Failure::Refused(Refusal::TooMany)).is_transient());
        for failure in [
            Failure::Key,
            Failure::Refused(Refusal::AliasOff),
            Failure::Refused(Refusal::NotFound),
            Failure::Refused(Refusal::Address),
        ] {
            assert!(!Error::from(failure).is_transient(), "{failure:?}");
        }
    }
}
