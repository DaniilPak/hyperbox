//! Raw RFC 5322 bytes into the contract model.

use std::borrow::Cow;

use hyperbox_core::contract::model::{
    AccountId, Address, AttachmentInfo, Flags, MessageBody, MessageId, MessageMeta, Timestamp,
};
use hyperbox_core::contract::{Error, Result};
use mail_parser::{
    Addr, DateTime, HeaderValue, Message, MessageParser, MessagePart, MimeHeaders, PartType,
};

use crate::automated::{automated, list_post};
use crate::snippet::snippet;

/// Read a server draft for editing, including private recipients and decoded attachment bytes.
pub fn parse_draft(raw: &[u8]) -> Result<hyperbox_core::contract::model::Draft> {
    use hyperbox_core::contract::model::{Draft, DraftAttachment};
    let m = MessageParser::default()
        .parse(raw)
        .filter(|m| !m.parts.is_empty())
        .ok_or_else(|| Error::Parse("Could not read this draft.".into()))?;
    let attachments = attachment_ids(&m)
        .into_iter()
        .filter_map(|id| m.parts.get(id as usize))
        .map(|part| {
            if part.is_encoding_problem
                || matches!(&part.body, PartType::Message(inner) if inner.parts.is_empty())
            {
                return Err(Error::Parse("An attachment could not be decoded.".into()));
            }
            Ok(DraftAttachment {
                name: attachment_name(part),
                mime_type: mime_type(part),
                content_id: part.content_id().map(str::to_owned),
                data: part.contents().to_vec(),
            })
        })
        .collect::<Result<_>>()?;
    Ok(Draft {
        from: Some(sender(&m)),
        reply_to: addresses(m.reply_to()),
        to: addresses(m.to()),
        cc: addresses(m.cc()),
        bcc: addresses(m.bcc()),
        subject: m.subject().unwrap_or_default().into(),
        text: join_bodies(&m, &m.text_body, false)
            .or_else(|| m.body_text(0).map(Cow::into_owned))
            .unwrap_or_default(),
        html: join_bodies(&m, &m.html_body, true),
        in_reply_to: ids(m.in_reply_to()).into_iter().next(),
        references: ids(m.references()),
        attachments,
    })
}

/// A Date header more than this after the server's received time is wrong (a bad clock).
const MAX_CLOCK_SKEW: Timestamp = 24 * 60 * 60;

/// Parses one raw message. `received` is the server's received time (`RemoteMessage::received`):
/// it is the date when the Date header is missing, bad (not after 1970), or more than a day
/// later. Without it,
/// the newest `Received:` header gives the date, else 0.
///
/// The result is not saved yet: `id` is `MessageId(0)`, and `provider_thread`, `flags` and
/// `folders` are empty for the sync engine to fill. Broken MIME gives as much as can be read;
/// only input with no message in it is [`Error::Parse`].
pub fn parse(
    raw: &[u8],
    account: AccountId,
    remote_id: &str,
    received: Option<Timestamp>,
) -> Result<(MessageMeta, MessageBody)> {
    let message = MessageParser::default()
        .parse(raw)
        .filter(|message| !message.parts.is_empty())
        .ok_or_else(|| Error::Parse(format!("{remote_id}: no message headers")))?;
    let headers: Vec<(&str, &str)> = message.headers_raw().collect();
    let body = MessageBody {
        text: join_bodies(&message, &message.text_body, false),
        html: join_bodies(&message, &message.html_body, true),
        missing: false,
    };
    let meta = MessageMeta {
        id: MessageId(0),
        account,
        remote_id: remote_id.to_string(),
        message_id: message.message_id().and_then(clean_id),
        in_reply_to: ids(message.in_reply_to()).into_iter().next(),
        references: ids(message.references()),
        provider_thread: None,
        subject: message.subject().unwrap_or_default().trim().to_string(),
        from: sender(&message),
        reply_to: addresses(message.reply_to()),
        to: addresses(message.to()),
        cc: addresses(message.cc()),
        bcc: addresses(message.bcc()),
        date: date(&message, received),
        snippet: snippet(&body),
        flags: Flags::default(),
        folders: Vec::new(),
        attachments: attachments(&message),
        automated: automated(&headers),
        list_post: list_post(&headers),
        size: raw.len() as u64,
    };
    Ok((meta, body))
}

/// The text (`html` false) or HTML body parts, joined. A text-only message lists its text part
/// as the HTML body too (and the other way round); only parts of the asked kind count. Named
/// text files after the first body part are attachments, not body.
fn join_bodies(message: &Message<'_>, ids: &[u32], html: bool) -> Option<String> {
    let files = named_text_parts(message, ids);
    let parts: Vec<Cow<'_, str>> = ids
        .iter()
        .filter(|id| !files.contains(id))
        .filter_map(|&id| {
            let part = message.parts.get(id as usize)?;
            match (&part.body, html) {
                (PartType::Text(text), false) => Some(match flowed(part) {
                    Some(delsp) => Cow::Owned(crate::flowed::unflow(text, delsp)),
                    None => Cow::Borrowed(text.as_ref()),
                }),
                (PartType::Html(text), true) => Some(Cow::Borrowed(text.as_ref())),
                _ => None,
            }
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join("\n"))
}

/// `Some(delsp)` for a `text/plain; format=flowed` part (RFC 3676).
fn flowed(part: &MessagePart<'_>) -> Option<bool> {
    let ct = part.content_type()?;
    let is = |name: &str, value: &str| {
        ct.attribute(name)
            .is_some_and(|v| v.trim().eq_ignore_ascii_case(value))
    };
    (ct.ctype().eq_ignore_ascii_case("text")
        && ct
            .subtype()
            .is_some_and(|s| s.eq_ignore_ascii_case("plain"))
        && is("format", "flowed"))
    .then(|| is("delsp", "yes"))
}

/// Text or HTML parts with a file name after the first body part: mail-parser reads an inline
/// text file (`notes.txt` with no `attachment` disposition) as more body text.
fn named_text_parts(message: &Message<'_>, ids: &[u32]) -> Vec<u32> {
    ids.iter()
        .skip(1)
        .copied()
        .filter(|&id| {
            message.parts.get(id as usize).is_some_and(|part| {
                matches!(part.body, PartType::Text(_) | PartType::Html(_))
                    && part.attachment_name().is_some()
            })
        })
        .collect()
}

/// `From`, else `Sender`. A message with neither has an empty address.
fn sender(message: &Message<'_>) -> Address {
    message
        .from()
        .into_iter()
        .chain(message.sender())
        .flat_map(|list| list.iter())
        .find_map(address)
        .unwrap_or(Address {
            name: None,
            email: String::new(),
        })
}

/// Every address in a list or its groups; entries without an address are dropped.
fn addresses(list: Option<&mail_parser::Address<'_>>) -> Vec<Address> {
    list.into_iter()
        .flat_map(|list| list.iter())
        .filter_map(address)
        .collect()
}

fn address(addr: &Addr<'_>) -> Option<Address> {
    let email = addr.address.as_deref()?.trim();
    if email.is_empty() {
        return None;
    }
    let name = addr
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty() && !name.eq_ignore_ascii_case(email))
        .map(String::from);
    Some(Address {
        name,
        email: email.to_string(),
    })
}

/// Message ids from `In-Reply-To` or `References`, without angle brackets, in header order.
fn ids(value: &HeaderValue<'_>) -> Vec<String> {
    match value {
        HeaderValue::Text(id) => clean_id(id).into_iter().collect(),
        HeaderValue::TextList(list) => list.iter().filter_map(|id| clean_id(id)).collect(),
        _ => Vec::new(),
    }
}

fn clean_id(id: &str) -> Option<String> {
    let id = id
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim();
    (!id.is_empty()).then(|| id.to_string())
}

fn date(message: &Message<'_>, received: Option<Timestamp>) -> Timestamp {
    let header = message.date().and_then(timestamp);
    let received = received.filter(|t| *t > 0);
    match (header, received) {
        (Some(date), Some(received)) if date > received.saturating_add(MAX_CLOCK_SKEW) => received,
        (Some(date), _) => date,
        (None, Some(received)) => received,
        // The first Received header is the newest hop (mail-parser's lookup gives the last).
        (None, None) => message
            .headers()
            .iter()
            .find_map(|header| match &header.value {
                HeaderValue::Received(hop) => hop.date.as_ref(),
                _ => None,
            })
            .and_then(timestamp)
            .unwrap_or(0),
    }
}

/// The time of the Date header, when it is usable.
pub(crate) fn header_date(raw: &[u8]) -> Option<Timestamp> {
    let value = crate::headers::values(raw, "Date").into_iter().next()?;
    timestamp(&DateTime::parse_rfc822(&value)?)
}

/// A usable date: valid and after 1970 (0 means "unknown" in the contract).
fn timestamp(date: &DateTime) -> Option<Timestamp> {
    Some(date.to_timestamp()).filter(|t| date.is_valid() && *t > 0)
}

/// The decoded bytes of the part at an IMAP part path, as [`parse`] names it in
/// [`AttachmentInfo::part`]; an attached message gives its raw message. `None` for a path
/// that names no part and for a multipart container, which has no bytes of its own.
pub fn part(raw: &[u8], path: &str) -> Option<Vec<u8>> {
    if path.is_empty() {
        return None;
    }
    let message = MessageParser::default().parse(raw)?;
    let id = part_paths(&message).iter().position(|p| p == path)?;
    let part = message.parts.get(id)?;
    (!matches!(part.body, PartType::Multipart(_))).then(|| part.contents().to_vec())
}

/// A part an HTML body can show by `cid:` (see [`content_parts`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentPart {
    /// The Content-ID, without angle brackets.
    pub id: Option<String>,
    /// The file name as sent, without any folder part.
    pub name: Option<String>,
    pub data: Vec<u8>,
}

/// The parts an HTML body can show by `cid:`, with their decoded bytes: every part with a
/// Content-ID, and the images without one (a part the sender gave a new id, or none, keeps its
/// file name). The parts of an attached message count too: a forward's quoted HTML shows its
/// images by the ids they had in the original.
pub fn content_parts(raw: &[u8]) -> Vec<ContentPart> {
    let mut found = Vec::new();
    if let Some(message) = MessageParser::default().parse(raw) {
        collect_content_parts(&message, &mut found);
    }
    found
}

fn collect_content_parts(message: &Message<'_>, found: &mut Vec<ContentPart>) {
    for part in &message.parts {
        match &part.body {
            PartType::Multipart(_) => {}
            PartType::Message(inner) => collect_content_parts(inner, found),
            _ => {
                let id = part
                    .content_id()
                    .map(|id| {
                        id.trim()
                            .trim_start_matches('<')
                            .trim_end_matches('>')
                            .trim()
                    })
                    .filter(|id| !id.is_empty())
                    .map(str::to_string);
                if id.is_none() && !mime_type(part).starts_with("image/") {
                    continue;
                }
                let name = part
                    .attachment_name()
                    .map(|name| {
                        name.rsplit(['/', '\\'])
                            .next()
                            .unwrap_or(name)
                            .trim()
                            .to_string()
                    })
                    .filter(|name| !name.is_empty());
                found.push(ContentPart {
                    id,
                    name,
                    data: part.contents().to_vec(),
                });
            }
        }
    }
}

fn attachment_ids(message: &Message<'_>) -> Vec<u32> {
    let mut ids = message.attachments.clone();
    ids.extend(named_text_parts(message, &message.text_body));
    ids.extend(named_text_parts(message, &message.html_body));
    ids.sort_unstable();
    ids.dedup();
    ids
}

fn attachments(message: &Message<'_>) -> Vec<AttachmentInfo> {
    let paths = part_paths(message);
    attachment_ids(message)
        .into_iter()
        .filter_map(|id| {
            let part = message.parts.get(id as usize)?;
            let disposition = part.content_disposition().map(|d| d.ctype());
            Some(AttachmentInfo {
                name: attachment_name(part),
                mime_type: mime_type(part),
                size: part_size(part),
                part: paths.get(id as usize).cloned().unwrap_or_default(),
                inline: part.content_id().is_some()
                    && !disposition.is_some_and(|d| d.eq_ignore_ascii_case("attachment")),
            })
        })
        .collect()
}

/// Decoded bytes. A forwarded message counts its raw bytes, from the part offsets:
/// `MessagePart::len` indexes `parts[0]` of the inner message, which a cut message lacks.
fn part_size(part: &MessagePart<'_>) -> u64 {
    match part.body {
        PartType::Message(_) => u64::from(part.offset_end.saturating_sub(part.offset_body)),
        _ => part.len() as u64,
    }
}

/// The file name as sent, without any folder part; a forwarded message is named by its subject.
fn attachment_name(part: &MessagePart<'_>) -> String {
    let sent = part
        .attachment_name()
        .map(|name| name.rsplit(['/', '\\']).next().unwrap_or(name))
        .map(|name| name.chars().filter(|c| !c.is_control()).collect::<String>())
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());
    if let Some(name) = sent {
        return name;
    }
    match &part.body {
        // mail-parser's header getters index `parts[0]`: check that a cut message has one.
        PartType::Message(inner) => match inner
            .parts
            .first()
            .and_then(|_| inner.subject())
            .map(str::trim)
        {
            Some(subject) if !subject.is_empty() => format!("{subject}.eml"),
            _ => "message.eml".into(),
        },
        _ => "attachment".into(),
    }
}

fn mime_type(part: &MessagePart<'_>) -> String {
    if let Some(ct) = part.content_type()
        && let Some(sub) = ct.subtype()
    {
        return format!("{}/{}", ct.ctype(), sub).to_ascii_lowercase();
    }
    match part.body {
        PartType::Text(_) => "text/plain",
        PartType::Html(_) => "text/html",
        PartType::Message(_) => "message/rfc822",
        _ => "application/octet-stream",
    }
    .into()
}

/// The IMAP part path (RFC 3501 section numbers) of each part, by part index: "1" for the body
/// of a single-part message, "2.1" for the first child of the second part. Multipart
/// containers of the top level have "". Iterative, so deep nesting cannot overflow the stack.
fn part_paths(message: &Message<'_>) -> Vec<String> {
    let mut paths = vec![String::new(); message.parts.len()];
    let mut stack: Vec<(u32, String)> = Vec::new();
    match message.parts.first().map(|root| &root.body) {
        Some(PartType::Multipart(children)) => push_children(&mut stack, 0, children, ""),
        Some(_) => paths[0] = "1".into(),
        None => {}
    }
    while let Some((id, path)) = stack.pop() {
        let Some(part) = message.parts.get(id as usize) else {
            continue;
        };
        if let PartType::Multipart(children) = &part.body {
            push_children(&mut stack, id, children, &path);
        }
        paths[id as usize] = path;
    }
    paths
}

/// Children always come after their parent in `parts`; the check keeps a bad tree finite.
fn push_children(stack: &mut Vec<(u32, String)>, parent: u32, children: &[u32], prefix: &str) {
    for (n, &child) in children.iter().enumerate().filter(|(_, c)| **c > parent) {
        let path = match prefix {
            "" => (n + 1).to_string(),
            _ => format!("{prefix}.{}", n + 1),
        };
        stack.push((child, path));
    }
}

#[cfg(test)]
mod draft_tests {
    use super::*;

    #[test]
    fn editable_server_draft_keeps_bcc_named_parts_and_inline_images() {
        let raw = concat!(
            "From: Agent <author@example.org>\r\nBcc: blind@example.org\r\n",
            "In-Reply-To: <thread@example.org>\r\nReferences: <thread@example.org>\r\n",
            "Content-Type: multipart/mixed; boundary=x\r\n\r\n",
            "--x\r\nContent-Type: text/html\r\n\r\n<p>Hello</p>\r\n",
            "--x\r\nContent-Type: image/png\r\nContent-ID: <logo>\r\n",
            "Content-Disposition: inline; filename=logo.png\r\nContent-Transfer-Encoding: base64\r\n\r\nAQIA\r\n",
            "--x\r\nContent-Type: text/plain;name=note.txt\r\n",
            "Content-Disposition: attachment;filename=note.txt\r\n\r\nprivate note\r\n--x--\r\n"
        );
        let draft = parse_draft(raw.as_bytes()).unwrap();
        assert_eq!(draft.bcc[0].email, "blind@example.org");
        assert_eq!(draft.in_reply_to.as_deref(), Some("thread@example.org"));
        assert!(draft.html.unwrap().contains("<p>Hello</p>"));
        assert_eq!(draft.attachments.len(), 2);
        assert_eq!(
            (
                &draft.attachments[0].data,
                draft.attachments[0].content_id.as_deref()
            ),
            (&vec![1, 2, 0], Some("logo"))
        );
        assert_eq!(draft.attachments[1].name, "note.txt");
        assert!(String::from_utf8_lossy(&draft.attachments[1].data).contains("private note"));
    }
}

#[cfg(test)]
mod content_part_tests {
    use super::*;

    /// An Outlook reply: its HTML shows `image001.png` by `cid:`, and it forwards a message whose
    /// own quoted HTML shows an image of that message.
    const REPLY: &str = concat!(
        "From: Lina <lina@example.com>\r\nSubject: RE: Plan\r\n",
        "Content-Type: multipart/mixed; boundary=m\r\n\r\n",
        "--m\r\nContent-Type: multipart/related; boundary=r\r\n\r\n",
        "--r\r\nContent-Type: text/html\r\n\r\n",
        "<p>See below</p><img src=\"cid:image001.png@01DB1234.56789AB0\" alt=\"image001.png\">\r\n",
        "--r\r\nContent-Type: image/png; name=\"image001.png\"\r\n",
        "Content-ID: <image001.png@01DB1234.56789AB0>\r\n",
        "Content-Disposition: inline; filename=\"image001.png\"\r\n",
        "Content-Transfer-Encoding: base64\r\n\r\niVBORw0K\r\n",
        "--r--\r\n",
        "--m\r\nContent-Type: message/rfc822\r\n\r\n",
        "From: Karim <karim@example.com>\r\nSubject: Plan\r\n",
        "Content-Type: multipart/related; boundary=i\r\n\r\n",
        "--i\r\nContent-Type: text/html\r\n\r\n<img src=\"cid:chart@example.com\">\r\n",
        "--i\r\nContent-Type: image/gif\r\nContent-ID:  < chart@example.com > \r\n",
        "Content-Transfer-Encoding: base64\r\n\r\nR0lGODlh\r\n",
        "--i--\r\n",
        "--m--\r\n"
    );

    #[test]
    fn every_part_with_a_content_id_is_found_in_forwards_too() {
        let parts = content_parts(REPLY.as_bytes());
        let ids: Vec<_> = parts.iter().map(|p| p.id.as_deref()).collect();
        assert_eq!(
            ids,
            [
                Some("image001.png@01DB1234.56789AB0"),
                Some("chart@example.com")
            ]
        );
        assert_eq!(parts[0].name.as_deref(), Some("image001.png"));
        assert_eq!(parts[1].name, None);
        assert!(parts[0].data.starts_with(b"\x89PNG"));
        assert!(parts[1].data.starts_with(b"GIF89a"));
    }

    #[test]
    fn an_image_without_an_id_counts_by_its_name_and_other_files_do_not() {
        let raw = concat!(
            "Content-Type: multipart/mixed; boundary=m\r\n\r\n",
            "--m\r\nContent-Type: text/html\r\n\r\n<p>Hi</p>\r\n",
            "--m\r\nContent-Type: image/jpeg; name=\"photo.jpg\"\r\n",
            "Content-Disposition: attachment; filename=\"C:\\\\Users\\\\photo.jpg\"\r\n\r\njpeg\r\n",
            "--m\r\nContent-Type: application/pdf; name=\"plan.pdf\"\r\n\r\n%PDF\r\n",
            "--m--\r\n"
        );
        let parts = content_parts(raw.as_bytes());
        assert_eq!(parts.len(), 1, "{parts:?}");
        assert_eq!(parts[0].id, None);
        assert_eq!(parts[0].name.as_deref(), Some("photo.jpg"));
    }

    #[test]
    fn broken_input_finds_nothing_and_never_panics() {
        for raw in [
            &b""[..],
            b"\r\n\r\n",
            b"Content-ID: <x>\r\n\r\nbody",
            &REPLY.as_bytes()[..400],
        ] {
            let _ = content_parts(raw);
        }
        assert!(content_parts(b"Subject: hi\r\n\r\nplain").is_empty());
    }
}
