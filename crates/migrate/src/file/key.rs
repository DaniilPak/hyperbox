//! What tells one message from another across computers and servers.

use hyperbox_mime::headers::{message_id, values};
use sha2::{Digest, Sha256};

/// The key of a message in a file, from its header section or from the whole message: the same
/// for a message in a file and for the headers that a server lists. `schema` says how it is
/// made. Only a `raw:` key (a message with no usable field) needs the whole message.
pub fn message_key(raw: &[u8]) -> String {
    if let Some(id) = message_id(raw) {
        return format!("id:{id}");
    }
    let fields = ["Date", "From", "Subject"].map(|name| {
        let value = values(raw, name).into_iter().next().unwrap_or_default();
        value.split_whitespace().collect::<Vec<_>>().join(" ")
    });
    if fields.iter().all(String::is_empty) {
        return format!("raw:{:x}", Sha256::digest(raw));
    }
    format!("sha:{:x}", Sha256::digest(fields.join("\n")))
}
