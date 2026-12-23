//! The header fields of the mail that goes through the alias service. The service swaps the
//! address of each person for one of its own (a reply address), so Hyperbox puts these in a
//! Message that leaves from an alias, and takes them out of a Message that comes in.

use std::collections::HashMap;

use hyperbox_core::contract::model::{Address, MessageMeta};
use hyperbox_mime::headers;

/// Who a reply address stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Person {
    pub address: String,
    /// The service's id of the alias this person knows.
    pub alias: i64,
}

/// Reply address (lowercase) → the person.
pub(crate) type People = HashMap<String, Person>;

/// The part after the @, in lower case.
pub(crate) fn domain(address: &str) -> String {
    address
        .rsplit_once('@')
        .map_or(String::new(), |(_, d)| d.trim().to_ascii_lowercase())
}

/// Every person a Message goes to, each once, in lower case.
pub(crate) fn recipients(raw: &[u8]) -> Vec<String> {
    headers::envelope(raw)
        .1
        .iter()
        .map(|a| a.to_ascii_lowercase())
        .collect()
}

/// The Message as it goes to the service: from the person's own inbox `own`, to the reply
/// address of each recipient. A recipient that `replies` does not know gives `None`: a Message
/// never goes to a real address this way.
///
/// The names stay out. The service writes the header that the other people see.
pub(crate) fn to_service(
    raw: &[u8],
    own: &str,
    replies: &HashMap<String, String>,
) -> Option<Vec<u8>> {
    let mut head = format!("From: {own}\r\n");
    for field in ["To", "Cc", "Bcc"] {
        let people = headers::addresses(raw, field)
            .iter()
            .map(|a| replies.get(&a.to_ascii_lowercase()).map(String::as_str))
            .collect::<Option<Vec<_>>>()?;
        if !people.is_empty() {
            head.push_str(&format!("{field}: {}\r\n", people.join(",\r\n ")));
        }
    }
    let rest = headers::without(raw, &["From", "Sender", "Reply-To", "To", "Cc", "Bcc"]);
    let mut out = head.into_bytes();
    out.extend_from_slice(&rest);
    Some(out)
}

/// Every address of a Message.
pub(crate) fn addresses(meta: &mut MessageMeta) -> impl Iterator<Item = &mut Address> {
    std::iter::once(&mut meta.from)
        .chain(&mut meta.reply_to)
        .chain(&mut meta.to)
        .chain(&mut meta.cc)
        .chain(&mut meta.bcc)
}

/// Puts the real people back. A Message that the person sent through the service (`own` in the
/// From, a reply address in the To) is from its alias again.
pub(crate) fn from_service(
    meta: &mut MessageMeta,
    own: &str,
    people: &People,
    alias: impl Fn(i64) -> Option<String>,
) {
    let mut knows = None;
    for (n, address) in addresses(meta).enumerate() {
        let Some(person) = people.get(&address.email.trim().to_ascii_lowercase()) else {
            continue;
        };
        if n > 0 {
            knows.get_or_insert(person.alias);
        }
        address.name = address.name.take().and_then(|n| real_name(&n));
        address.email = person.address.clone();
    }
    if meta.from.email.trim().eq_ignore_ascii_case(own)
        && let Some(email) = knows.and_then(alias)
    {
        meta.from = Address { name: None, email };
    }
}

/// The service writes `Lina Khan - lina at example.com`, or only `lina at example.com`.
fn real_name(shown: &str) -> Option<String> {
    let is_address = |s: &str| {
        s.rsplit_once(" at ")
            .is_some_and(|(local, domain)| !local.contains(' ') && domain.contains('.'))
    };
    if is_address(shown) {
        return None;
    }
    let name = match shown.rsplit_once(" - ") {
        Some((name, address)) if is_address(address) => name,
        _ => shown,
    };
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use hyperbox_core::contract::model::AccountId;

    use super::*;

    const RAW: &str = "From: Sam Field <city.flats@alias.example>\r\n\
        To: Lina <Lina@example.com>,\r\n office@example.org\r\n\
        Bcc: boss@example.net\r\n\
        Reply-To: sam@example.com\r\n\
        Subject: The flat\r\n\
        Message-ID: <1@alias.example>\r\n\
        \r\n\
        To: this is the body\r\n";

    fn replies() -> HashMap<String, String> {
        [
            ("lina@example.com", "aa@alias.example"),
            ("office@example.org", "bb@alias.example"),
            ("boss@example.net", "cc@alias.example"),
        ]
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
        .into()
    }

    #[test]
    fn a_message_from_an_alias_goes_only_to_the_service() {
        let out = to_service(RAW.as_bytes(), "sam@example.com", &replies()).unwrap();
        let text = String::from_utf8(out.clone()).unwrap();
        assert!(text.starts_with("From: sam@example.com\r\nTo: aa@alias.example,\r\n bb@alias"));
        assert!(
            !text.contains("Sam Field") && !text.contains("Reply-To"),
            "{text}"
        );
        assert!(text.ends_with("\r\n\r\nTo: this is the body\r\n"));
        assert!(text.contains("Message-ID: <1@alias.example>"));
        let (from, to) = headers::envelope(&out);
        assert_eq!(from.as_deref(), Some("sam@example.com"));
        assert_eq!(
            to,
            ["aa@alias.example", "bb@alias.example", "cc@alias.example"]
        );
    }

    #[test]
    fn a_person_without_a_reply_address_stops_the_message() {
        for person in ["lina@example.com", "boss@example.net"] {
            let mut replies = replies();
            replies.remove(person);
            assert_eq!(
                to_service(RAW.as_bytes(), "sam@example.com", &replies),
                None
            );
        }
    }

    fn meta(raw: &str) -> MessageMeta {
        hyperbox_mime::parse(raw.as_bytes(), AccountId(1), "r", None)
            .unwrap()
            .0
    }

    fn people() -> People {
        [
            ("aa@alias.example", "lina@example.com"),
            ("bb@alias.example", "office@example.org"),
        ]
        .map(|(reply, address)| {
            let person = Person {
                address: address.into(),
                alias: 7,
            };
            (reply.to_owned(), person)
        })
        .into()
    }

    fn alias(id: i64) -> Option<String> {
        (id == 7).then(|| "city.flats@alias.example".to_owned())
    }

    #[test]
    fn a_message_that_comes_in_shows_the_real_people() {
        let mut meta = meta(
            "From: \"Lina Khan - lina at example.com\" <AA@alias.example>\r\n\
             To: city.flats@alias.example\r\n\
             Cc: \"office at example.org\" <bb@alias.example>\r\n\r\nHello",
        );
        from_service(&mut meta, "sam@example.com", &people(), alias);
        assert_eq!(meta.from.name.as_deref(), Some("Lina Khan"));
        assert_eq!(meta.from.email, "lina@example.com");
        assert_eq!(meta.to[0].email, "city.flats@alias.example");
        assert_eq!(
            (meta.cc[0].name.as_deref(), meta.cc[0].email.as_str()),
            (None, "office@example.org")
        );
    }

    #[test]
    fn the_providers_sent_copy_is_from_the_alias_again() {
        let mut meta = meta("From: Sam@example.com\r\nTo: aa@alias.example\r\n\r\nHello");
        from_service(&mut meta, "sam@example.com", &people(), alias);
        assert_eq!(meta.from.email, "city.flats@alias.example");
        assert_eq!(meta.to[0].email, "lina@example.com");
    }

    #[test]
    fn a_stranger_cannot_pretend_to_be_a_person() {
        let raw = "From: \"Bank - help at bank.example\" <zz@alias.example>\r\n\
                   To: sam@example.com\r\n\r\nHello";
        let mut meta = meta(raw);
        let before = meta.clone();
        from_service(&mut meta, "sam@example.com", &people(), alias);
        assert_eq!(meta, before);
    }

    #[test]
    fn the_name_of_a_person_keeps_its_own_dashes() {
        assert_eq!(
            real_name("A - B - a at b.example").as_deref(),
            Some("A - B")
        );
        assert_eq!(real_name("Shop - Berlin").as_deref(), Some("Shop - Berlin"));
        assert_eq!(real_name("Meet at noon").as_deref(), Some("Meet at noon"));
        assert_eq!(real_name("a at b.example"), None);
    }
}
