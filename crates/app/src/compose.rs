//! Compose, reply and forward, without Qt: what the composer opens with, the Draft that
//! goes to the Outbox, and the people the To field suggests. The bridge (`composer.rs`) reads the
//! store, runs these functions and talks to the sync engine.
//!
//! Reply rules: a reply goes to the Reply-To addresses, else to the sender; a reply to your own
//! Message goes to its recipients again. Reply all adds the other To and Cc recipients as Cc.
//! Your own addresses (every Account's address and aliases) are never recipients. Subjects get one
//! "Re: " or "Fwd: ".
//! A reply quotes the original text under an attribution line and carries In-Reply-To and
//! References; a forward has the original under a "Forwarded message" header and no threading.
//! The quote waits folded under the person's text; folded, the HTML part carries the person's
//! formatted text (`rich`), then the quote: an HTML original with its layout and without active
//! content, else the original's text. Unfolded (`quote_in_text`), the quote is in the editor as
//! the person's text (`quote`), which they can trim or delete, and the body adds none. Images the
//! composition sends as parts of their own (`inline_files`: pasted ones, the original's) are the
//! only ones its HTML shows. Plain text mode sends the text part only. A signature in the person's text gets the "-- " line in the text part only;
//! one placed after the quote is added here to both parts.

pub mod checks;
mod contacts;
mod html_quote;
pub(crate) mod rich;
pub mod sender;
pub mod snippets;

pub use contacts::{Contacts, Person};

use std::collections::HashSet;

use hyperbox_core::contract::model::{Address, Draft, MessageBody, MessageMeta, Timestamp};
use serde::{Deserialize, Serialize};

use rich::{QUOTE_STYLE, Rich, escape};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    New,
    Reply,
    ReplyAll,
    /// A reply to the mailing list the original came through (`MessageMeta::list_post`).
    ReplyList,
    Forward,
}

impl Kind {
    pub fn parse(text: &str) -> Option<Kind> {
        serde_json::from_value(serde_json::Value::String(text.into())).ok()
    }

    /// A reply of any kind: it threads with the original and quotes it.
    pub fn is_reply(self) -> bool {
        matches!(self, Kind::Reply | Kind::ReplyAll | Kind::ReplyList)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Field {
    To,
    Cc,
    Bcc,
}

/// A recipient as the composer shows it: one chip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recipient {
    /// What the chip shows: the display name, else the address.
    pub name: String,
    pub email: String,
    pub field: Field,
    /// Not an address mail can go to; Send selects the chip instead of sending.
    #[serde(default)]
    pub invalid: bool,
}

impl Recipient {
    pub fn new(address: &Address, field: Field) -> Self {
        let email = address.email.trim().to_string();
        let name = address
            .name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or(&email)
            .to_string();
        Self {
            invalid: !valid_address(&email),
            name,
            email,
            field,
        }
    }

    /// What people type in To: `lina@example.com`, `Lina Haddad <lina@example.com>`.
    pub fn typed(text: &str) -> Self {
        let text = text.trim().trim_end_matches(',').trim();
        let address = match text.rsplit_once('<') {
            Some((name, rest)) if rest.ends_with('>') => Address {
                name: Some(name.trim().trim_matches('"').trim().to_string()),
                email: rest.trim_end_matches('>').to_string(),
            },
            _ => Address {
                name: None,
                email: text.to_string(),
            },
        };
        Self::new(&address, Field::To)
    }

    /// A typed or pasted list (`a@x.com, "Haddad, Lina" <lina@example.com>; b@y.com`, or one
    /// per line): one recipient each. Commas inside quotes or angle brackets do not split; a
    /// line break always does, so one unclosed quote cannot join the lines after it.
    pub fn typed_list(text: &str) -> Vec<Self> {
        let mut parts = Vec::new();
        let (mut part, mut quoted, mut angled) = (String::new(), false, false);
        for c in text.chars() {
            match c {
                '"' => quoted = !quoted,
                '<' => angled = true,
                '>' => angled = false,
                '\n' | '\r' => {
                    (quoted, angled) = (false, false);
                    parts.push(std::mem::take(&mut part));
                    continue;
                }
                ',' | ';' if !quoted && !angled => {
                    parts.push(std::mem::take(&mut part));
                    continue;
                }
                _ => {}
            }
            part.push(c);
        }
        parts.push(part);
        parts
            .iter()
            .filter(|p| !p.trim().is_empty())
            .map(|p| Self::typed(p))
            .collect()
    }

    pub(crate) fn address(&self) -> Address {
        Address {
            name: (self.name != self.email).then(|| self.name.clone()),
            email: self.email.clone(),
        }
    }
}

/// An address that mail can go to: `local@domain.tld`, ASCII (there is no SMTPUTF8 yet), no
/// spaces or brackets. A plain check for typing mistakes; the server has the last word.
pub fn valid_address(email: &str) -> bool {
    let Some((local, domain)) = email.rsplit_once('@') else {
        return false;
    };
    let allowed = |c: char| c.is_ascii_graphic() && !"<>()[]\\,;:\"@".contains(c);
    !local.is_empty()
        && local.len() <= 64
        && email.len() <= 254
        && local.chars().all(allowed)
        && domain.split('.').count() >= 2
        && domain.split('.').all(|label| {
            !label.is_empty() && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}

/// What the composer waits for of its original when it opens (`Composer.loadOriginal` gets it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Loading {
    #[default]
    Nothing,
    /// The body is here and names files.
    Files,
    /// The body is not on this computer. Its files are not known either.
    Body,
}

impl Loading {
    pub fn of(original: &MessageMeta, body: &MessageBody) -> Self {
        if body.missing {
            Self::Body
        } else if original.attachments.is_empty() {
            Self::Nothing
        } else {
            Self::Files
        }
    }
}

/// What the composer opens with, for QML.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Start {
    pub kind: Kind,
    /// The Account it is sent from: the original's for a reply, else -1 (the app picks).
    pub account: i64,
    /// The recipients of a reply and of a reply all, also for a forward: the InlineReply
    /// switches between Reply, Reply all and Forward.
    pub reply: Vec<Recipient>,
    pub reply_all: Vec<Recipient>,
    /// The list for Reply to list; empty when the original came through no list.
    pub reply_list: Vec<Recipient>,
    pub subject: String,
    /// The subject of each mode, for the same switch.
    pub reply_subject: String,
    pub forward_subject: String,
    /// The Message it answers or forwards, or -1.
    pub message: i64,
    /// The address it is from: the one of the original's Account that the original was sent
    /// to; empty for a new message (the app picks).
    pub from: String,
    /// The person got the original in Bcc (`in_bcc`): Reply all asks first.
    pub in_bcc: bool,
    pub loading: Loading,
}

impl Start {
    pub fn new_message() -> Self {
        Self {
            kind: Kind::New,
            account: -1,
            reply: vec![],
            reply_all: vec![],
            reply_list: vec![],
            subject: String::new(),
            reply_subject: String::new(),
            forward_subject: String::new(),
            message: -1,
            from: String::new(),
            in_bcc: false,
            loading: Loading::Nothing,
        }
    }

    /// A reply, a reply all or a forward of `original`. `own` holds the user's addresses;
    /// `from` is the address of the original's Account it is sent from (`sender::reply_from`).
    pub fn of(kind: Kind, original: &MessageMeta, own: &[&str], from: String) -> Self {
        let chips = |all| -> Vec<Recipient> {
            let (to, cc) = reply_recipients(original, own, all);
            let to = to.iter().map(|a| Recipient::new(a, Field::To));
            to.chain(cc.iter().map(|a| Recipient::new(a, Field::Cc)))
                .collect()
        };
        let forward = kind == Kind::Forward;
        let reply = reply_subject(&original.subject);
        let fwd = forward_subject(&original.subject);
        Self {
            kind,
            account: if forward { -1 } else { original.account.0 },
            reply: chips(false),
            reply_all: chips(true),
            reply_list: list_address(original, own)
                .iter()
                .map(|a| Recipient::new(a, Field::To))
                .collect(),
            subject: if forward { fwd.clone() } else { reply.clone() },
            reply_subject: reply,
            forward_subject: fwd,
            message: original.id.0,
            from,
            in_bcc: in_bcc(original, own),
            loading: Loading::Nothing,
        }
    }

    /// With what the composer waits for of `original` and its `body`.
    pub fn loading(self, original: &MessageMeta, body: &MessageBody) -> Self {
        Self {
            loading: Loading::of(original, body),
            ..self
        }
    }
}

/// What QML sends: the composer's fields.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub kind: Kind,
    pub account: i64,
    pub recipients: Vec<Recipient>,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub text: String,
    /// The editor's formatted text as its HTML (`RichTextFormatter.html`). None or empty: `text`
    /// is the body, as in drafts from before the formatted editor.
    #[serde(default)]
    pub html: Option<String>,
    /// Plain text mode: the mail has a text/plain part only.
    #[serde(default)]
    pub plain: bool,
    /// The Message it answers or forwards, or -1.
    #[serde(default = "no_message")]
    pub message: i64,
    /// A scheduled send (Unix seconds); none sends after the undo window.
    #[serde(default)]
    pub at: Option<Timestamp>,
    /// The address it is from, one of the Account's (`sender::from`); none: the Account's own.
    #[serde(default)]
    pub from: Option<String>,
    /// The signature the composer added, if any.
    #[serde(default)]
    pub signature: Option<SignatureUse>,
    /// The quote of a reply or the forwarded message is in the editor's text (the person opened
    /// it), so the body adds none.
    #[serde(default)]
    pub quote_in_text: bool,
    /// The images that go as parts of the mail, which its HTML shows by `cid:`.
    #[serde(default)]
    pub inline_files: Vec<InlineFile>,
}

/// An image of a composition that its HTML shows: a part with this Content-ID.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InlineFile {
    pub content_id: String,
}

/// A signature in a composition. The composer shows it as one block under the person's text
/// (`stored`: the stored signature it carries, either form, docs/adr/0025); a draft from before
/// the block has it in the editor's text (`html`: its editor HTML).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignatureUse {
    #[serde(default)]
    pub html: String,
    /// After the quote of a reply or a forward. Else, for a block, under the person's text and
    /// above the quote; for a draft from before the block, the end of the person's text, as the
    /// composer put it there.
    #[serde(default)]
    pub below: bool,
    /// The block's stored signature.
    #[serde(default)]
    pub stored: Option<serde_json::Value>,
}

/// The empty line between the parts of the HTML body.
const GAP: &str = "<div dir=\"auto\"><br></div>";

/// Where a signature goes in the body.
enum Placed {
    /// In the editor's text, at its end (a draft from before the block).
    InText(Rich),
    /// A block: what it sends, and whether it follows the quote.
    Block(sender::Sending, bool),
}

fn no_message() -> i64 {
    -1
}

impl Request {
    /// The Draft for the Outbox. `original` is the Message it answers or forwards; `offset` is
    /// the local time zone's offset from UTC (seconds) at the original's date, for the
    /// attribution line. `Err` holds a message for people.
    pub fn draft(
        &self,
        original: Option<(&MessageMeta, &MessageBody)>,
        offset: i32,
    ) -> Result<Draft, String> {
        if self.recipients.is_empty() {
            return Err("Add a recipient to send.".into());
        }
        if let Some(bad) = self.recipients.iter().find(|r| !valid_address(&r.email)) {
            return Err(format!("“{}” is not a valid address.", bad.name));
        }
        let list = |field| -> Vec<Address> {
            self.recipients
                .iter()
                .filter(|r| r.field == field)
                .map(Recipient::address)
                .collect()
        };
        let mut draft = Draft {
            to: list(Field::To),
            cc: list(Field::Cc),
            bcc: list(Field::Bcc),
            subject: self.subject.trim().to_string(),
            ..Draft::default()
        };
        match (self.kind, original) {
            (kind, Some((meta, _))) if kind.is_reply() => {
                draft.in_reply_to = meta.message_id.clone().filter(|id| usable_id(id));
                draft.references = references(meta);
            }
            (Kind::Forward, Some(_)) | (Kind::New, _) => {}
            _ => return Err("The original message is gone.".into()),
        }
        let body = self.body(original, offset);
        draft.text = body.text;
        draft.html = body.html;
        Ok(draft)
    }

    /// The text part and, unless in plain text mode, the HTML part with the same content: the
    /// person's text, then the original under an attribution line (reply) or a forward header.
    /// The send and the saved draft both use it, so the server draft is the MIME that is sent.
    pub fn body(&self, original: Option<(&MessageMeta, &MessageBody)>, offset: i32) -> Body {
        let (formatted, typed) = self.typed();
        let signature = self.signature();
        // A signature at the end of the person's text, as the composer put it: the text part
        // gets the "-- " line before it (RFC 3676 4.3). One the person changed is their text.
        let typed = match &signature {
            Some(Placed::InText(rich)) => with_separator(&typed, rich.text().trim_end()),
            _ => typed,
        };
        // A block above the quote goes under the person's text, before the folded quote. An
        // unfolded quote is in the person's text: the block follows it.
        let quote_follows = !self.quote_in_text && original.is_some() && self.kind != Kind::New;
        let (above, last) = match &signature {
            Some(Placed::Block(sends, false)) if quote_follows => (Some(sends), None),
            Some(Placed::Block(sends, _)) => (None, Some(sends)),
            _ => (None, None),
        };
        // The HTML of the person's text, with an empty line before what follows it.
        let typed_html = (!self.plain).then(|| {
            let mut html = formatted
                .unwrap_or_else(|| Rich::from_text(&typed))
                .mail_html();
            if let Some(block) = above {
                if !html.is_empty() {
                    html.push_str(GAP);
                }
                html.push_str(&block.html);
            }
            let gap = if html.is_empty() { "" } else { GAP };
            (html, gap)
        });
        let typed = match above {
            Some(block) if typed.trim().is_empty() => format!("-- \n{}", block.text),
            Some(block) => format!("{}\n\n-- \n{}", typed.trim_end(), block.text),
            None => typed,
        };
        let mut text = typed.clone();
        let mut html = typed_html.as_ref().map(|(typed, _)| typed.clone());
        fn rich(body: &MessageBody) -> Option<&str> {
            body.html
                .as_deref()
                .filter(|_| crate::html::shows_html(body))
        }
        match (self.kind, original) {
            _ if self.quote_in_text => {}
            (kind, Some((meta, body))) if kind.is_reply() => {
                let date = format_date(meta.date, offset);
                let from = mailbox(&meta.from);
                let quote = original_text(body).filter(|t| !t.trim().is_empty());
                if let Some(quote) = &quote {
                    text = format!("{text}\n\nOn {date}, {from} wrote:\n{}", quoted(quote));
                }
                // The quote comes after the person's text, never around it: the original's
                // styles stay inside the quote.
                let cited = rich(body)
                    .and_then(html_quote::body_content)
                    .or_else(|| quote.map(|q| Rich::from_text(&q).mail_html()));
                if let (Some((typed, gap)), Some(cited)) = (&typed_html, cited) {
                    html = Some(format!(
                        "{typed}{gap}<div dir=\"auto\">On {}, {} wrote:</div>\
                         <blockquote type=\"cite\" style=\"{QUOTE_STYLE}\">{cited}</blockquote>",
                        escape(&date),
                        escape(&from)
                    ));
                }
            }
            (Kind::Forward, Some((meta, body))) => {
                text = format!("{text}\n\n{}", forwarded(meta, body, offset));
                if let Some((typed, gap)) = &typed_html {
                    let header: Vec<String> = forward_header(meta, offset)
                        .iter()
                        .map(|line| escape(line))
                        .collect();
                    let original = rich(body)
                        .and_then(html_quote::body_content)
                        .unwrap_or_else(|| {
                            Rich::from_text(&original_text(body).unwrap_or_default()).mail_html()
                        });
                    html = Some(format!(
                        "{typed}{gap}<div dir=\"auto\">{}</div><br><div>{original}</div>",
                        header.join("<br>")
                    ));
                }
            }
            _ => {}
        }
        if let Some(block) = last {
            text = format!("{}\n\n-- \n{}", text.trim_end(), block.text);
            if let Some(content) = &mut html {
                content.push_str(GAP);
                content.push_str(&block.html);
            }
        }
        Body {
            text: format!("{}\n", text.trim_start_matches('\n')),
            html: html.map(|content| {
                format!(
                    "<!DOCTYPE html><html><head><meta charset=\"utf-8\"></head><body>{content}\
                     </body></html>"
                )
            }),
        }
    }
}

impl Request {
    /// The editor's formatted text, if any, and its text as the text part writes it.
    fn typed(&self) -> (Option<Rich>, String) {
        let images: Vec<String> = self
            .inline_files
            .iter()
            .map(|f| f.content_id.clone())
            .collect();
        let formatted = self
            .html
            .as_deref()
            .filter(|html| !self.plain && !html.trim().is_empty())
            .map(|html| Rich::parse_with_images(html, &images));
        let typed = match &formatted {
            Some(rich) => rich.text(),
            // Text from a rich text editor has paragraph and line separators.
            None => self.text.replace(['\u{2029}', '\u{2028}'], "\n"),
        }
        .trim_end()
        .to_string();
        (formatted, typed)
    }

    /// The signature with text in it, and where it goes. A draft from before the block with its
    /// signature after the quote sends it as a block, as it did then.
    fn signature(&self) -> Option<Placed> {
        let used = self.signature.as_ref()?;
        if let Some(stored) = &used.stored {
            return sender::sending(stored).map(|sends| Placed::Block(sends, used.below));
        }
        let rich = Rich::parse(&used.html);
        if rich.text().trim().is_empty() {
            return None;
        }
        Some(if used.below {
            Placed::Block(
                sender::Sending {
                    html: rich.mail_html(),
                    text: rich.text().trim_end().to_owned(),
                },
                true,
            )
        } else {
            Placed::InText(rich)
        })
    }

    /// What the person wrote: the editor's text without the signature the composer put at its
    /// end (the pre-send checks read it).
    pub(crate) fn written(&self) -> String {
        let (_, typed) = self.typed();
        match self.signature() {
            Some(Placed::InText(rich)) => typed
                .strip_suffix(rich.text().trim_end())
                .unwrap_or(&typed)
                .to_string(),
            _ => typed,
        }
    }
}

/// `typed` with the "-- " line before `signature` when it ends with it.
fn with_separator(typed: &str, signature: &str) -> String {
    match typed.strip_suffix(signature) {
        Some(head) if !signature.is_empty() => {
            let head = head.trim_end();
            if head.is_empty() {
                format!("-- \n{signature}")
            } else {
                format!("{head}\n\n-- \n{signature}")
            }
        }
        _ => typed.to_string(),
    }
}

/// The quote of a reply (`cite`: an attribution line over the original in a quote block) or the
/// forwarded message (its header over the original) as the composer puts it in its text when the
/// person unfolds it. An HTML original keeps its text, lists, links and the images it shows by
/// `cid:`; its layout stays only in the folded quote. `None` while the body is not downloaded.
pub(crate) fn quote(
    kind: Kind,
    meta: &MessageMeta,
    body: &MessageBody,
    offset: i32,
) -> Option<Rich> {
    if body.missing {
        return None;
    }
    let original = body
        .html
        .as_deref()
        .filter(|_| crate::html::shows_html(body))
        .and_then(html_quote::body_content)
        .map(|html| {
            // The original's own images: a reply or forward carries them as its parts.
            Rich::parse_with_images(&html, &rich::cid_sources(&html))
        })
        .unwrap_or_else(|| Rich::from_text(&original_text(body).unwrap_or_default()));
    Some(match kind {
        Kind::Forward => Rich::quoted(&forward_header(meta, offset), original, false),
        _ => Rich::quoted(&[attribution(meta, offset)], original, true),
    })
}

/// A reply's quote of only the text the person selected in the original (`selected`, as the
/// reader gives it): the attribution line over that text in a quote block. `None` when nothing
/// but white space is selected.
pub(crate) fn selection_quote(meta: &MessageMeta, selected: &str, offset: i32) -> Option<Rich> {
    let text = selected.trim_matches(|c: char| c.is_whitespace());
    (!text.is_empty()).then(|| {
        Rich::quoted(
            &[attribution(meta, offset)],
            Rich::from_text(&text.replace('\u{a0}', " ")),
            true,
        )
    })
}

/// "On Tue, 10 Nov 2026 at 09:41, Lina Haddad <lina@example.com> wrote:"
fn attribution(meta: &MessageMeta, offset: i32) -> String {
    format!(
        "On {}, {} wrote:",
        format_date(meta.date, offset),
        mailbox(&meta.from)
    )
}

/// A composition's body parts (`Request::body`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Body {
    pub text: String,
    pub html: Option<String>,
}

/// The original's text part, or the text of its HTML part when it has no text.
fn original_text(body: &MessageBody) -> Option<String> {
    match (&body.text, &body.html) {
        (Some(text), _) if !text.trim().is_empty() => Some(text.clone()),
        (_, Some(html)) => Some(hyperbox_mime::html_text(html)),
        (text, None) => text.clone(),
    }
}

/// The To and Cc of a reply (`all`: reply all) to `meta`, without `own` addresses or repeats.
/// Reply all to list mail has the list in To, after the sender: the list is where the
/// conversation is.
pub fn reply_recipients(
    meta: &MessageMeta,
    own: &[&str],
    all: bool,
) -> (Vec<Address>, Vec<Address>) {
    let is_own = |a: &Address| own.iter().any(|o| o.eq_ignore_ascii_case(a.email.trim()));
    let mine = is_own(&meta.from);
    let mut to = if mine {
        meta.to.clone()
    } else if !meta.reply_to.is_empty() {
        meta.reply_to.clone()
    } else {
        vec![meta.from.clone()]
    };
    if all {
        to.extend(list_address(meta, own));
    }
    let mut cc = match (all, mine) {
        (false, _) => vec![],
        (true, true) => meta.cc.clone(),
        (true, false) => meta.to.iter().chain(&meta.cc).cloned().collect(),
    };
    let mut seen = HashSet::new();
    let mut keep = |a: &Address| {
        !a.email.trim().is_empty() && !is_own(a) && seen.insert(a.email.trim().to_ascii_lowercase())
    };
    to.retain(&mut keep);
    cc.retain(&mut keep);
    (to, cc)
}

/// The person got `meta` in Bcc: someone else sent it, and none of `own` is in its To or Cc.
/// Machine mail (newsletters, announcement lists) and list mail are left out: they are sent
/// to a list.
pub fn in_bcc(meta: &MessageMeta, own: &[&str]) -> bool {
    let is_own = |a: &Address| own.iter().any(|o| o.eq_ignore_ascii_case(a.email.trim()));
    !meta.automated
        && meta.list_post.is_none()
        && !is_own(&meta.from)
        && !meta.to.iter().chain(&meta.cc).any(is_own)
}

/// Reply all starts with the same To as Reply. It is offered only when it adds someone after
/// removing every account identity and duplicate address.
pub fn can_reply_all(message: &MessageMeta, own: &[&str]) -> bool {
    let (to, cc) = reply_recipients(message, own, true);
    to.len() + cc.len() > reply_recipients(message, own, false).0.len()
}

/// The list that Reply to list goes to: `meta`'s `List-Post` address, unless it is one of
/// `own` (a list that the person runs from their own address).
pub fn list_address(meta: &MessageMeta, own: &[&str]) -> Option<Address> {
    let list = meta.list_post.as_deref()?.trim();
    let own = own.iter().any(|o| o.eq_ignore_ascii_case(list));
    (!own && !list.is_empty()).then(|| Address {
        name: None,
        email: list.to_owned(),
    })
}

pub fn reply_subject(subject: &str) -> String {
    prefixed(subject, "Re:", &["re"])
}

pub fn forward_subject(subject: &str) -> String {
    prefixed(subject, "Fwd:", &["fwd", "fw"])
}

/// `subject` with `prefix`, unless it already starts with one of `known` and a colon.
fn prefixed(subject: &str, prefix: &str, known: &[&str]) -> String {
    let subject = subject.trim();
    let has = subject
        .split_once(':')
        .is_some_and(|(head, _)| known.iter().any(|k| head.trim().eq_ignore_ascii_case(k)));
    if has {
        subject.to_string()
    } else {
        format!("{prefix} {subject}").trim_end().to_string()
    }
}

/// The original's References and its own Message-ID, oldest first, without repeats or ids that
/// cannot go in a header.
pub(crate) fn references(meta: &MessageMeta) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in meta.references.iter().chain(&meta.message_id) {
        if usable_id(id) && !out.contains(id) {
            out.push(id.clone());
        }
    }
    out
}

/// A message id that the MIME builder takes (as `hyperbox_mime::build` checks it): a malformed
/// one in someone else's mail is left out of a reply, not a reason to refuse it.
pub(crate) fn usable_id(id: &str) -> bool {
    let id = id.trim().trim_start_matches('<').trim_end_matches('>');
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_graphic() && c != '<' && c != '>')
}

/// Each line with "> " ("> >" for lines quoted already, ">" for empty lines).
fn quoted(text: &str) -> String {
    text.replace("\r\n", "\n")
        .trim_end()
        .lines()
        .map(|line| match line {
            "" => ">".to_string(),
            l if l.starts_with('>') => format!(">{l}"),
            l => format!("> {l}"),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The forward header: a rule, then From, Date, Subject, To and Cc.
fn forward_header(meta: &MessageMeta, offset: i32) -> Vec<String> {
    let list = |a: &[Address]| a.iter().map(mailbox).collect::<Vec<_>>().join(", ");
    let mut out = vec![
        "---------- Forwarded message ----------".to_string(),
        format!("From: {}", mailbox(&meta.from)),
        format!("Date: {}", format_date(meta.date, offset)),
        format!("Subject: {}", meta.subject),
    ];
    if !meta.to.is_empty() {
        out.push(format!("To: {}", list(&meta.to)));
    }
    if !meta.cc.is_empty() {
        out.push(format!("Cc: {}", list(&meta.cc)));
    }
    out
}

fn forwarded(meta: &MessageMeta, body: &MessageBody, offset: i32) -> String {
    let mut out = forward_header(meta, offset);
    out.push(String::new());
    out.push(
        original_text(body)
            .unwrap_or_default()
            .replace("\r\n", "\n")
            .trim_end()
            .to_string(),
    );
    out.join("\n")
}

/// `Lina Haddad <lina@example.com>`, or the address alone.
fn mailbox(address: &Address) -> String {
    match address.name.as_deref().map(str::trim) {
        Some(name) if !name.is_empty() => format!("{name} <{}>", address.email),
        _ => address.email.clone(),
    }
}

/// `Tue, 10 Nov 2026 at 09:41` in the time zone `offset` seconds from UTC.
fn format_date(secs: Timestamp, offset: i32) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let local = secs + i64::from(offset);
    let days = local.div_euclid(86_400);
    let minutes = local.rem_euclid(86_400) / 60;
    let (y, m, d) = civil_from_days(days);
    format!(
        "{}, {d} {} {y} at {:02}:{:02}",
        DAYS[days.rem_euclid(7) as usize],
        MONTHS[(m - 1) as usize],
        minutes / 60,
        minutes % 60
    )
}

/// Year, month (1 … 12) and day of the days since 1970-01-01 (H. Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyperbox_core::contract::model::{AccountId, DraftAttachment, Flags, MessageId};

    const ME: &str = "me@example.com";

    fn person(name: Option<&str>, email: &str) -> Address {
        Address {
            name: name.map(Into::into),
            email: email.into(),
        }
    }

    fn meta(from: Address, to: Vec<Address>, cc: Vec<Address>) -> MessageMeta {
        MessageMeta {
            id: MessageId(7),
            account: AccountId(1),
            remote_id: "r".into(),
            message_id: Some("m2@example.com".into()),
            in_reply_to: Some("m1@example.com".into()),
            references: vec!["m1@example.com".into()],
            provider_thread: None,
            subject: "Flight change".into(),
            from,
            reply_to: vec![],
            to,
            cc,
            bcc: vec![],
            // 2026-11-10 09:41 UTC, a Tuesday.
            date: 1_794_303_660,
            snippet: String::new(),
            flags: Flags::default(),
            folders: vec![],
            attachments: vec![],
            automated: false,
            list_post: None,
            size: 0,
        }
    }

    fn emails(list: &[Address]) -> Vec<&str> {
        list.iter().map(|a| a.email.as_str()).collect()
    }

    fn lina() -> Address {
        person(Some("Lina Haddad"), "lina@example.com")
    }
    fn omar() -> Address {
        person(Some("Omar Farouk"), "omar@example.org")
    }

    #[test]
    fn reply_goes_to_the_sender_and_reply_all_adds_the_others_without_me() {
        let m = meta(
            lina(),
            vec![person(None, "Me@Example.com"), omar()],
            vec![lina()],
        );
        let (to, cc) = reply_recipients(&m, &[ME], false);
        assert_eq!(
            (emails(&to), emails(&cc)),
            (vec!["lina@example.com"], vec![])
        );
        let (to, cc) = reply_recipients(&m, &[ME], true);
        // Me is left out, and Lina (in Cc as well) is not repeated.
        assert_eq!(
            (emails(&to), emails(&cc)),
            (vec!["lina@example.com"], vec!["omar@example.org"])
        );
    }

    #[test]
    fn reply_all_only_appears_when_it_adds_another_recipient() {
        let own = [ME, "work@example.net"];
        let mut m = meta(
            lina(),
            vec![person(None, "ME@EXAMPLE.COM"), person(None, own[1])],
            vec![omar()],
        );
        m.reply_to = vec![omar()];
        assert!(
            !can_reply_all(&m, &own),
            "Reply-To already covers the only other address"
        );
        m.cc.push(person(None, "omar@EXAMPLE.ORG"));
        m.cc.push(person(None, ""));
        assert!(
            !can_reply_all(&m, &own),
            "blank addresses and case variants add no recipients"
        );
        m.cc.push(lina());
        assert!(can_reply_all(&m, &own));
        let sent = meta(person(None, own[1]), vec![lina(), omar()], vec![]);
        assert!(
            !can_reply_all(&sent, &own),
            "Reply to our own message already includes the original To list"
        );
    }

    #[test]
    fn bcc_means_someone_else_sent_it_and_i_am_not_in_to_or_cc() {
        let own = [ME, "work@example.net"];
        let mut m = meta(lina(), vec![omar()], vec![]);
        assert!(in_bcc(&m, &own));
        assert!(Start::of(Kind::ReplyAll, &m, &own, String::new()).in_bcc);
        // In To or Cc, with any of my addresses and any case: not Bcc.
        m.cc = vec![person(None, "WORK@example.net")];
        assert!(!in_bcc(&m, &own));
        m.cc = vec![];
        m.to.push(person(None, " me@example.com "));
        assert!(!in_bcc(&m, &own));
        // My own message, and machine mail, never ask.
        let mine = meta(person(None, ME), vec![omar()], vec![]);
        assert!(!in_bcc(&mine, &own));
        let mut newsletter = meta(lina(), vec![omar()], vec![]);
        newsletter.automated = true;
        assert!(!in_bcc(&newsletter, &own));
        assert!(!Start::new_message().in_bcc);
    }

    /// Lina's post to a discussion list: To is the list, I am a member, not named.
    fn list_post() -> MessageMeta {
        let mut m = meta(
            lina(),
            vec![person(Some("Team"), "team@lists.example.org")],
            vec![],
        );
        m.list_post = Some("team@lists.example.org".into());
        m
    }

    #[test]
    fn reply_to_list_goes_to_the_list_only_and_threads_as_a_reply() {
        let own = [ME];
        let m = list_post();
        let start = Start::of(Kind::ReplyList, &m, &own, String::new());
        let chips = |list: &[Recipient]| -> Vec<(String, Field)> {
            list.iter().map(|r| (r.email.clone(), r.field)).collect()
        };
        assert_eq!(
            chips(&start.reply_list),
            [("team@lists.example.org".to_string(), Field::To)]
        );
        assert_eq!(start.subject, "Re: Flight change");
        assert_eq!(start.account, 1);
        let request = Request {
            recipients: start.reply_list.clone(),
            subject: start.subject.clone(),
            ..request(Kind::ReplyList, "Count me in.")
        };
        let original = body(Some("Who comes on Friday?"), None);
        let draft = request.draft(Some((&m, &original)), 0).unwrap();
        assert_eq!(emails(&draft.to), ["team@lists.example.org"]);
        assert!(draft.cc.is_empty() && draft.bcc.is_empty());
        assert_eq!(draft.in_reply_to.as_deref(), Some("m2@example.com"));
        assert_eq!(draft.references, ["m1@example.com", "m2@example.com"]);
        assert!(
            draft.text.contains("> Who comes on Friday?"),
            "{}",
            draft.text
        );
        // Mail that came through no list, an announce list (`NO`), or a list I send as.
        let plain = meta(lina(), vec![person(None, ME)], vec![]);
        assert!(
            Start::of(Kind::Reply, &plain, &own, String::new())
                .reply_list
                .is_empty()
        );
        assert!(list_address(&plain, &own).is_none());
        let mut mine = list_post();
        mine.list_post = Some("ME@example.com".into());
        assert!(list_address(&mine, &own).is_none());
    }

    #[test]
    fn reply_all_to_list_mail_keeps_the_list_in_to() {
        let own = [ME];
        let mut m = list_post();
        m.cc = vec![omar(), person(None, "TEAM@lists.example.org")];
        let (to, cc) = reply_recipients(&m, &own, true);
        assert_eq!(
            (emails(&to), emails(&cc)),
            (
                vec!["lina@example.com", "team@lists.example.org"],
                vec!["omar@example.org"]
            )
        );
        // Reply stays with the sender, and Reply all is offered: it adds the list.
        assert_eq!(
            emails(&reply_recipients(&m, &own, false).0),
            ["lina@example.com"]
        );
        m.cc.clear();
        assert!(can_reply_all(&m, &own));
        // A list that sets Reply-To to itself (Mailman): the list once, in To.
        m.reply_to = vec![person(None, "team@lists.example.org")];
        let (to, cc) = reply_recipients(&m, &own, true);
        assert_eq!(
            (emails(&to), emails(&cc)),
            (vec!["team@lists.example.org"], vec![])
        );
        assert!(!can_reply_all(&m, &own));
    }

    #[test]
    fn list_mail_never_asks_about_bcc() {
        let own = [ME];
        let m = list_post();
        assert!(!in_bcc(&m, &own));
        assert!(!Start::of(Kind::ReplyAll, &m, &own, String::new()).in_bcc);
        // The same mail without its List-Post: I was not in To or Cc, so Bcc.
        let mut direct = m.clone();
        direct.list_post = None;
        assert!(in_bcc(&direct, &own));
    }

    #[test]
    fn reply_to_wins_over_the_sender() {
        let mut m = meta(lina(), vec![person(None, ME)], vec![]);
        m.reply_to = vec![person(Some("List"), "list@example.net")];
        let (to, _) = reply_recipients(&m, &[ME], false);
        assert_eq!(emails(&to), ["list@example.net"]);
    }

    #[test]
    fn a_reply_to_my_own_message_goes_to_its_recipients() {
        let m = meta(person(None, ME), vec![lina()], vec![omar()]);
        let (to, cc) = reply_recipients(&m, &[ME], false);
        assert_eq!(
            (emails(&to), emails(&cc)),
            (vec!["lina@example.com"], vec![])
        );
        let (to, cc) = reply_recipients(&m, &[ME], true);
        assert_eq!(
            (emails(&to), emails(&cc)),
            (vec!["lina@example.com"], vec!["omar@example.org"])
        );
        // Every Account's address is mine.
        let m = meta(lina(), vec![person(None, "work@example.net")], vec![]);
        let (_, cc) = reply_recipients(&m, &[ME, "work@example.net"], true);
        assert!(cc.is_empty());
    }

    #[test]
    fn subjects_get_one_prefix() {
        assert_eq!(reply_subject("Flight change"), "Re: Flight change");
        assert_eq!(reply_subject("Re: Flight change"), "Re: Flight change");
        assert_eq!(reply_subject("RE : Flight"), "RE : Flight");
        assert_eq!(reply_subject("  "), "Re:");
        assert_eq!(reply_subject("Ticket: 12"), "Re: Ticket: 12");
        assert_eq!(forward_subject("Flight change"), "Fwd: Flight change");
        assert_eq!(forward_subject("FW: Flight"), "FW: Flight");
        assert_eq!(forward_subject("Re: Flight"), "Fwd: Re: Flight");
    }

    #[test]
    fn a_reply_quotes_the_original_and_threads_with_it() {
        let m = meta(lina(), vec![person(None, ME)], vec![]);
        let body = MessageBody {
            text: Some("Hi!\r\n\r\n> earlier\r\nLina\r\n".into()),
            html: None,
            missing: false,
        };
        let request = Request {
            quote_in_text: false,
            inline_files: vec![],
            kind: Kind::Reply,
            account: 1,
            recipients: vec![Recipient::new(&lina(), Field::To)],
            subject: "Re: Flight change".into(),
            text: "Sounds good.\u{2029}Hossam".into(),
            message: 7,
            at: None,
            from: None,
            signature: None,
            html: None,
            plain: false,
        };
        // Two hours east of UTC.
        let draft = request.draft(Some((&m, &body)), 7200).unwrap();
        assert_eq!(draft.in_reply_to.as_deref(), Some("m2@example.com"));
        assert_eq!(draft.references, ["m1@example.com", "m2@example.com"]);
        assert_eq!(emails(&draft.to), ["lina@example.com"]);
        assert_eq!(draft.to[0].name.as_deref(), Some("Lina Haddad"));
        assert_eq!(
            draft.text,
            "Sounds good.\nHossam\n\nOn Tue, 10 Nov 2026 at 11:41, Lina Haddad <lina@example.com> \
             wrote:\n> Hi!\n>\n>> earlier\n> Lina\n"
        );
    }

    #[test]
    fn a_malformed_message_id_is_left_out_and_the_reply_still_builds() {
        let mut m = meta(lina(), vec![person(None, ME)], vec![]);
        m.message_id = Some("<not an id>".into());
        m.references = vec!["m1@example.com".into(), "bad<id".into()];
        let request = Request {
            quote_in_text: false,
            inline_files: vec![],
            kind: Kind::Reply,
            account: 1,
            recipients: vec![Recipient::new(&lina(), Field::To)],
            subject: "Re: Flight change".into(),
            text: "Sounds good.".into(),
            message: 7,
            at: None,
            from: None,
            signature: None,
            html: None,
            plain: false,
        };
        let mut draft = request
            .draft(Some((&m, &MessageBody::default())), 0)
            .unwrap();
        assert_eq!(draft.in_reply_to, None);
        assert_eq!(draft.references, ["m1@example.com"]);
        draft.from = Some(person(None, ME));
        hyperbox_mime::build(&draft, 0, "new@example.com").expect("the reply builds");
    }

    #[test]
    fn a_forward_carries_the_original_without_threading() {
        let m = meta(lina(), vec![person(None, ME)], vec![omar()]);
        let body = MessageBody {
            text: Some("The flight moved.".into()),
            html: None,
            missing: false,
        };
        let request = Request {
            quote_in_text: false,
            inline_files: vec![],
            kind: Kind::Forward,
            account: 1,
            recipients: vec![Recipient::typed("sara@example.com")],
            subject: "Fwd: Flight change".into(),
            text: "FYI".into(),
            message: 7,
            at: None,
            from: None,
            signature: None,
            html: None,
            plain: false,
        };
        let draft = request.draft(Some((&m, &body)), 0).unwrap();
        assert_eq!((draft.in_reply_to, draft.references.len()), (None, 0));
        assert_eq!(
            draft.text,
            "FYI\n\n---------- Forwarded message ----------\nFrom: Lina Haddad \
             <lina@example.com>\nDate: Tue, 10 Nov 2026 at 09:41\nSubject: Flight change\nTo: \
             me@example.com\nCc: Omar Farouk <omar@example.org>\n\nThe flight moved.\n"
        );
    }

    /// A request of `kind` for the fixture message, with `text` typed.
    fn request(kind: Kind, text: &str) -> Request {
        Request {
            quote_in_text: false,
            inline_files: vec![],
            kind,
            account: 1,
            recipients: vec![Recipient::typed("sara@example.com")],
            subject: "Fwd: Flight change".into(),
            text: text.into(),
            message: 7,
            at: None,
            from: None,
            signature: None,
            html: None,
            plain: false,
        }
    }

    fn body(text: Option<&str>, html: Option<&str>) -> MessageBody {
        MessageBody {
            text: text.map(Into::into),
            html: html.map(Into::into),
            missing: false,
        }
    }

    /// The draft as built MIME bytes, read back as the recipient's body and as a draft (which
    /// keeps the Content-IDs).
    fn sent(mut draft: Draft) -> (String, MessageBody, Draft) {
        draft.from = Some(person(None, ME));
        let raw = hyperbox_mime::build(&draft, 1_794_303_660, "s@example.com").unwrap();
        let (_, body) = hyperbox_mime::parse(&raw, AccountId(1), "s", None).unwrap();
        let parsed = hyperbox_mime::parse_draft(&raw).unwrap();
        (String::from_utf8_lossy(&raw).into_owned(), body, parsed)
    }

    /// Forward as attachment: a new message whose file is the original's own bytes. The
    /// original goes as an attached mail (message/rfc822, never base64) and its text is not
    /// quoted; the subject has one "Fwd: ".
    #[test]
    fn a_forward_as_attachment_carries_the_original_as_an_attached_mail() {
        let original = "From: Lina Haddad <lina@example.com>\r\nTo: me@example.com\r\n\
             Subject: Flight change\r\nMessage-ID: <m2@example.com>\r\n\r\nThe flight moved.\r\n";
        let mut request = request(Kind::New, "See below.");
        request.subject = forward_subject("Fwd: Flight change");
        request.message = -1;
        let mut draft = request.draft(None, 0).unwrap();
        draft.attachments.push(DraftAttachment {
            name: "Flight change.eml".into(),
            mime_type: "message/rfc822".into(),
            content_id: None,
            data: original.as_bytes().to_vec(),
        });
        let (raw, body, parsed) = sent(draft);
        assert!(raw.contains("Subject: Fwd: Flight change\r\n"), "{raw}");
        assert!(!raw.contains("In-Reply-To"), "{raw}");
        let part = &raw[raw
            .find("Content-Type: message/rfc822")
            .expect("the mail part")..];
        assert!(
            !part[..part.find("\r\n\r\n").unwrap()].contains("base64"),
            "{part}"
        );
        assert!(
            part.contains(original),
            "the original's bytes as they are: {part}"
        );
        assert_eq!(body.text.as_deref().map(str::trim_end), Some("See below."));
        assert_eq!(
            (
                parsed.attachments[0].name.as_str(),
                parsed.attachments[0].mime_type.as_str()
            ),
            ("Flight change.eml", "message/rfc822")
        );
    }

    const NEWSLETTER: &str = "<!DOCTYPE html><html><head><style>td{color:navy}</style></head>\
        <body><table width=\"600\"><tr><td>Your <b>receipt</b></td></tr></table></body></html>";

    #[test]
    fn a_forward_of_an_html_only_mail_sends_its_layout_under_an_html_header() {
        let m = meta(lina(), vec![person(None, ME)], vec![]);
        let draft = request(Kind::Forward, "FYI <see> below")
            .draft(Some((&m, &body(None, Some(NEWSLETTER)))), 0)
            .unwrap();
        let (raw, sent, _) = sent(draft);
        assert!(raw.contains("multipart/alternative"), "{raw}");
        let html = sent.html.unwrap();
        for part in [
            "<!DOCTYPE html>",
            "<body><div dir=\"auto\">FYI &lt;see&gt; below</div><div dir=\"auto\"><br></div>\
             <div dir=\"auto\">---------- Forwarded message ----------<br>From: Lina Haddad \
             &lt;lina@example.com&gt;<br>Date: Tue, 10 Nov 2026 at 09:41",
            "<table width=\"600\"><tr><td>Your <b>receipt</b></td></tr></table>",
        ] {
            assert!(html.contains(part), "{part} in {html}");
        }
        assert!(
            !html.contains("navy"),
            "the original's style sheet stays out: {html}"
        );
        let text = sent.text.unwrap().replace("\r\n", "\n");
        assert!(
            text.starts_with("FYI <see> below\n\n---------- Forwarded message ----------\n")
                && text.contains("Your receipt"),
            "the text part has the header and the HTML's text: {text}"
        );
    }

    #[test]
    fn a_forward_of_a_text_and_html_mail_keeps_both_parts() {
        let m = meta(lina(), vec![person(None, ME)], vec![]);
        let original = body(Some("Your receipt, as text."), Some(NEWSLETTER));
        let draft = request(Kind::Forward, "FYI")
            .draft(Some((&m, &original)), 0)
            .unwrap();
        let (_, sent, _) = sent(draft);
        let text = sent.text.unwrap().replace("\r\n", "\n");
        assert!(
            text.ends_with("To: me@example.com\n\nYour receipt, as text.\n"),
            "{text}"
        );
        assert!(sent.html.unwrap().contains("<td>Your <b>receipt</b></td>"));
    }

    #[test]
    fn inline_images_go_as_related_parts_with_their_content_ids() {
        let m = meta(lina(), vec![person(None, ME)], vec![]);
        let html = "<p>Logo: <img src=\"cid:logo@example.com\"></p>";
        let mut draft = request(Kind::Forward, "")
            .draft(Some((&m, &body(None, Some(html)))), 0)
            .unwrap();
        draft.attachments = vec![
            DraftAttachment {
                name: "logo.png".into(),
                mime_type: "image/png".into(),
                data: vec![0x89, b'P', b'N', b'G'],
                content_id: Some("logo@example.com".into()),
            },
            DraftAttachment {
                name: "lease.pdf".into(),
                mime_type: "application/pdf".into(),
                data: b"%PDF-1.4".to_vec(),
                content_id: None,
            },
        ];
        let (raw, sent, parsed) = sent(draft);
        assert!(
            raw.contains("multipart/related") && raw.contains("multipart/mixed"),
            "{raw}"
        );
        assert!(sent.html.unwrap().contains("src=\"cid:logo@example.com\""));
        let logo = parsed
            .attachments
            .iter()
            .find(|a| a.name == "logo.png")
            .unwrap();
        assert_eq!(logo.content_id.as_deref(), Some("logo@example.com"));
        assert_eq!(logo.data, vec![0x89, b'P', b'N', b'G']);
        assert!(parsed.attachments.iter().any(|a| a.name == "lease.pdf"));
    }

    #[test]
    fn scripts_and_forms_of_the_original_are_not_sent() {
        let m = meta(lina(), vec![person(None, ME)], vec![]);
        let html = "<html><head><base href=\"https://evil.example.com/\">\
            <meta http-equiv=\"refresh\" content=\"0;url=https://evil.example.com/\"></head>\
            <body onload=\"steal()\"><script>steal()</script><table><tr><td>\
            <a href=\"javascript:steal()\" onclick=\"steal()\">Pay</a></td></tr></table>\
            <form action=\"https://evil.example.com/\"><input name=\"pw\"><button>Log in</button>\
            </form><iframe src=\"https://evil.example.com/\"></iframe></body></html>";
        for kind in [Kind::Forward, Kind::Reply] {
            let draft = request(kind, "")
                .draft(Some((&m, &body(None, Some(html)))), 0)
                .unwrap();
            let (_, sent, _) = sent(draft);
            let out = sent.html.unwrap().to_ascii_lowercase();
            for gone in [
                "<script", "steal", "<form", "<input", "<iframe", "<base", "refresh", "onclick",
            ] {
                assert!(!out.contains(gone), "{gone} in {out}");
            }
            assert!(
                out.contains("<table><tr><td>") && out.contains("log in"),
                "{out}"
            );
        }
    }

    #[test]
    fn a_plain_text_original_gets_an_html_part_too_unless_in_plain_text_mode() {
        let m = meta(lina(), vec![person(None, ME)], vec![]);
        for kind in [Kind::Forward, Kind::Reply] {
            let original = body(Some("The flight moved.\n> earlier"), None);
            let draft = request(kind, "FYI")
                .draft(Some((&m, &original)), 0)
                .unwrap();
            let (raw, out, _) = sent(draft);
            assert!(raw.contains("multipart/alternative"), "{raw}");
            let html = out.html.unwrap();
            assert!(
                html.contains(
                    "<div dir=\"auto\">The flight moved.</div><div dir=\"auto\">&gt; earlier</div>"
                ),
                "{html}"
            );
            let text = out.text.unwrap().replace("\r\n", "\n");
            assert!(text.contains("The flight moved."), "{text}");
            if kind == Kind::Reply {
                assert!(
                    text.contains("wrote:\n> The flight moved.\n>> earlier"),
                    "{text}"
                );
            }

            let mut plain = request(kind, "FYI");
            plain.plain = true;
            plain.html = Some("<p><b>FYI</b></p>".into());
            let draft = plain.draft(Some((&m, &original)), 0).unwrap();
            assert_eq!(draft.html, None);
            let (raw, sent, _) = sent(draft);
            assert!(
                !raw.contains("text/html") && !raw.contains("multipart"),
                "{raw}"
            );
            assert!(
                sent.text.unwrap().starts_with("FYI\r\n"),
                "the typed text, not the HTML"
            );
        }
    }

    #[test]
    fn formatting_goes_in_the_html_part_and_the_text_part_matches_it() {
        let mut new = request(Kind::New, "ignored when the HTML is there");
        new.html = Some(
            "<p>Hi <b>Lina</b>, see <a href=\"https://example.com/plan\">the plan</a>:</p>\
             <ol><li>Book</li><li><i>Pack</i></li></ol><blockquote><p>Quoted line</p></blockquote>\
             <p><a href=\"javascript:x()\">bad</a><img src=\"https://t.example.com/p.gif\"></p>"
                .into(),
        );
        let draft = new.draft(None, 0).unwrap();
        assert_eq!(
            draft.text,
            "Hi Lina, see the plan <https://example.com/plan>:\n1. Book\n2. Pack\n> Quoted line\nbad\n"
        );
        let html = draft.html.unwrap();
        assert!(
            html.contains(
                "<body><div dir=\"auto\">Hi <b>Lina</b>, see <a href=\"https://example.com/plan\">\
                 the plan</a>:</div><ol style=\"margin:0;padding-left:24px;list-style-type:decimal\">\
                 <li dir=\"auto\">Book</li><li dir=\"auto\"><i>Pack</i></li></ol>"
            ) && html.contains("<div dir=\"auto\">bad</div></body>"),
            "{html}"
        );
        assert!(
            !html.contains("javascript") && !html.contains("t.example.com"),
            "{html}"
        );

        // A reply to a plain text mail with formatting: the HTML has the formats and the quote.
        let m = meta(lina(), vec![person(None, ME)], vec![]);
        let mut reply = request(Kind::Reply, "");
        reply.html = Some("<p><b>Yes</b></p>".into());
        let draft = reply
            .draft(Some((&m, &body(Some("Can you come?"), None))), 0)
            .unwrap();
        assert!(
            draft.text.starts_with("Yes\n\nOn ")
                && draft.text.ends_with("wrote:\n> Can you come?\n")
        );
        let html = draft.html.unwrap();
        assert!(
            html.contains("<body><div dir=\"auto\"><b>Yes</b></div>")
                && html.contains("<blockquote type=\"cite\"")
                && html.contains("<div dir=\"auto\">Can you come?</div></blockquote></body>"),
            "{html}"
        );
    }

    #[test]
    fn the_reply_is_outside_the_original_page_and_its_styles() {
        let m = meta(lina(), vec![person(None, ME)], vec![]);
        let original = "<html><head><style>div{display:none!important}body{color:white}</style></head>\
            <body style=\"background:white;color:white\"><div style=\"position:fixed;inset:0\">Hi</div>\
            </body></html>";
        let mut reply = request(Kind::Reply, "");
        reply.html = Some("<p>My answer</p>".into());
        let html = reply
            .draft(Some((&m, &body(None, Some(original)))), 0)
            .unwrap()
            .html
            .unwrap();
        let answer = html.find("My answer").unwrap();
        let quote = html.find("<blockquote").unwrap();
        assert!(answer < quote, "{html}");
        for gone in ["<style", "display:none", "color:white", "position:fixed"] {
            assert!(!html.contains(gone), "{gone} in {html}");
        }
        assert_eq!(html.matches("<body").count(), 1, "{html}");
        assert!(
            html.contains("<div style=\"inset:0\">Hi</div></blockquote></body>"),
            "{html}"
        );
    }

    #[test]
    fn a_reply_to_an_html_mail_quotes_its_layout_in_a_cite_block() {
        let m = meta(lina(), vec![person(None, ME)], vec![]);
        let original = body(Some("Your receipt, as text."), Some(NEWSLETTER));
        for kind in [Kind::Reply, Kind::ReplyAll] {
            let draft = request(kind, "Thanks & <b>bye</b>")
                .draft(Some((&m, &original)), 0)
                .unwrap();
            assert_eq!(draft.in_reply_to.as_deref(), Some("m2@example.com"));
            let (raw, sent, _) = sent(draft);
            assert!(raw.contains("multipart/alternative"), "{raw}");
            let html = sent.html.unwrap();
            assert!(
                html.contains(
                    "<body><div dir=\"auto\">Thanks &amp; &lt;b&gt;bye&lt;/b&gt;</div>\
                     <div dir=\"auto\"><br></div><div dir=\"auto\">On Tue, 10 Nov 2026 at 09:41, \
                     Lina Haddad &lt;lina@example.com&gt; wrote:</div><blockquote type=\"cite\""
                ) && html.contains("</td></tr></table></blockquote></body>"),
                "{html}"
            );
            let text = sent.text.unwrap().replace("\r\n", "\n");
            assert!(text.contains("wrote:\n> Your receipt, as text."), "{text}");
        }
    }

    /// The quote the editor gets when the person unfolds it: the attribution line over a quote
    /// block, the original's text and its own images, and nothing active.
    #[test]
    fn an_unfolded_quote_is_the_originals_text_in_a_quote_block() {
        let m = meta(lina(), vec![person(None, ME)], vec![]);
        let original = body(
            None,
            Some(
                "<p>Lunch at <b>noon</b>? <img src=\"cid:map@example.com\" alt=\"Map\"></p>\
                 <script>steal()</script><img src=\"https://tracker.example.com/p.gif\">\
                 <a href=\"javascript:x()\">pay</a>",
            ),
        );
        let reply = quote(Kind::Reply, &m, &original, 0).unwrap();
        assert_eq!(
            reply.editor_html(),
            "<p>On Tue, 10 Nov 2026 at 09:41, Lina Haddad &lt;lina@example.com&gt; wrote:</p>\
             <blockquote><p>Lunch at <b>noon</b>? <img src=\"cid:map@example.com\" alt=\"Map\"></p><p>pay</p>\
             </blockquote>"
        );
        let forward = quote(Kind::Forward, &m, &body(Some("The flight moved."), None), 0).unwrap();
        assert_eq!(
            forward.text(),
            "---------- Forwarded message ----------\nFrom: Lina Haddad <lina@example.com>\n\
             Date: Tue, 10 Nov 2026 at 09:41\nSubject: Flight change\nTo: me@example.com\n\n\
             The flight moved."
        );
        let missing = MessageBody {
            missing: true,
            ..body(None, None)
        };
        assert!(quote(Kind::Reply, &m, &missing, 0).is_none());
    }

    /// Text selected in the reader: the reply quotes only it, under the attribution line, as
    /// text (the selection's markup never reaches the editor).
    #[test]
    fn a_selection_quote_is_the_attribution_over_the_selected_text() {
        let m = meta(lina(), vec![person(None, ME)], vec![]);
        let quote = selection_quote(
            &m,
            "\n  Can we move it\u{a0}to <b>Friday</b>?\n\nThanks \n",
            0,
        )
        .unwrap();
        assert_eq!(
            quote.editor_html(),
            "<p>On Tue, 10 Nov 2026 at 09:41, Lina Haddad &lt;lina@example.com&gt; wrote:</p>\
             <blockquote><p>Can we move it to &lt;b&gt;Friday&lt;/b&gt;?</p>\
             <p style=\"-qt-paragraph-type:empty;\"><br></p><p>Thanks</p>\
             </blockquote>"
        );
        assert_eq!(
            quote.text(),
            "On Tue, 10 Nov 2026 at 09:41, Lina Haddad <lina@example.com> wrote:\n\
             > Can we move it to <b>Friday</b>?\n>\n> Thanks"
        );
        assert!(selection_quote(&m, " \n\u{a0}\t", 0).is_none());
    }

    /// Unfolded, the quote is what the editor holds: the person's trimmed quote goes, and no
    /// second quote is added; all of it deleted means no quote at all.
    #[test]
    fn an_unfolded_quote_sends_what_the_person_left_of_it() {
        let m = meta(lina(), vec![person(None, ME)], vec![]);
        let original = body(Some("Line one.\nLine two."), None);
        let mut reply = request(Kind::Reply, "");
        reply.quote_in_text = true;
        reply.html = Some(
            "<p>Sure</p><p style=\"-qt-paragraph-type:empty;\"><br></p>\
             <p>On Tue, 10 Nov 2026 at 09:41, Lina Haddad &lt;lina@example.com&gt; wrote:</p>\
             <blockquote><p>Line two.</p></blockquote>"
                .into(),
        );
        let draft = reply.draft(Some((&m, &original)), 0).unwrap();
        assert_eq!(
            draft.text,
            "Sure\n\nOn Tue, 10 Nov 2026 at 09:41, Lina Haddad <lina@example.com> wrote:\n\
             > Line two.\n"
        );
        let html = draft.html.unwrap();
        assert!(
            !html.contains("Line one") && html.matches("<blockquote").count() == 1,
            "{html}"
        );
        assert_eq!(
            draft.in_reply_to.as_deref(),
            Some("m2@example.com"),
            "it still threads"
        );

        reply.html = Some("<p>Sure</p>".into());
        let draft = reply.draft(Some((&m, &original)), 0).unwrap();
        assert_eq!(draft.text, "Sure\n");
        assert!(!draft.html.unwrap().contains("blockquote"));

        // Folded, the original is quoted as before.
        reply.quote_in_text = false;
        let draft = reply.draft(Some((&m, &original)), 0).unwrap();
        assert!(
            draft.text.ends_with("wrote:\n> Line one.\n> Line two.\n"),
            "{}",
            draft.text
        );
    }

    /// A pasted image is a related part its HTML shows; an image the composition has no part for
    /// is left out of the HTML, so no mail shows a broken image or loads one from the network.
    #[test]
    fn pasted_images_show_by_their_part_and_only_those() {
        let mut new = request(Kind::New, "");
        new.message = -1;
        new.html = Some(
            "<p>See <img src=\"cid:shot@hyperbox.email\" style=\"max-width:240px\">\
             <img src=\"cid:gone@hyperbox.email\"><img src=\"https://tracker.example.com/p.gif\"></p>"
                .into(),
        );
        new.inline_files = vec![InlineFile {
            content_id: "shot@hyperbox.email".into(),
        }];
        let mut draft = new.draft(None, 0).unwrap();
        draft.attachments = vec![DraftAttachment {
            name: "image.png".into(),
            mime_type: "image/png".into(),
            data: vec![0x89, b'P', b'N', b'G'],
            content_id: Some("shot@hyperbox.email".into()),
        }];
        let (raw, mail, parsed) = sent(draft);
        assert!(
            raw.contains("multipart/related") && !raw.contains("multipart/mixed"),
            "{raw}"
        );
        let html = mail.html.unwrap();
        assert!(
            html.contains(
                "<img src=\"cid:shot@hyperbox.email\" alt=\"\" style=\"max-width:240px;height:auto\">"
            ) && !html.contains("gone@") && !html.contains("tracker"),
            "{html}"
        );
        assert_eq!(
            parsed.attachments[0].content_id.as_deref(),
            Some("shot@hyperbox.email")
        );
        // In plain text mode the image is an attached file.
        new.plain = true;
        let mut draft = new.draft(None, 0).unwrap();
        draft.attachments = parsed.attachments;
        let (raw, sent, _) = sent(draft);
        assert!(
            sent.html.is_none() && raw.contains("multipart/mixed"),
            "{raw}"
        );
    }

    const SIGNATURE: &str = "<p><b>Hossam Ahmed</b></p><p>Hyperbox</p>";

    fn signed(kind: Kind, html: &str, below: bool) -> Request {
        Request {
            quote_in_text: false,
            inline_files: vec![],
            html: Some(html.into()),
            signature: Some(SignatureUse {
                html: SIGNATURE.into(),
                stored: None,
                below,
            }),
            ..request(kind, "")
        }
    }

    #[test]
    fn a_signature_in_the_text_gets_the_dash_line_in_the_text_part_only() {
        let typed = format!("<p>See you at 8.</p><p><br></p>{SIGNATURE}");
        let body = signed(Kind::New, &typed, false).body(None, 0);
        assert_eq!(body.text, "See you at 8.\n\n-- \nHossam Ahmed\nHyperbox\n");
        let html = body.html.unwrap();
        assert!(html.contains("<b>Hossam Ahmed</b>"), "{html}");
        assert!(!html.contains("-- "), "{html}");
        // Nothing typed yet: the signature alone.
        let body = signed(
            Kind::New,
            &format!("<p><br></p><p><br></p>{SIGNATURE}"),
            false,
        )
        .body(None, 0);
        assert_eq!(body.text, "-- \nHossam Ahmed\nHyperbox\n");
    }

    #[test]
    fn a_changed_signature_is_the_persons_text() {
        let typed = "<p>See you.</p><p><br></p><p><b>Hossam</b></p><p>Hyperbox team</p>";
        let body = signed(Kind::New, typed, false).body(None, 0);
        assert_eq!(body.text, "See you.\n\nHossam\nHyperbox team\n");
    }

    #[test]
    fn a_signature_below_the_quote_follows_it_in_both_parts() {
        let m = meta(lina(), vec![person(None, ME)], vec![]);
        let original = body(Some("Is 8 fine?"), None);
        let body = signed(Kind::Reply, "<p>Yes.</p>", true).body(Some((&m, &original)), 0);
        assert!(
            body.text
                .ends_with("wrote:\n> Is 8 fine?\n\n-- \nHossam Ahmed\nHyperbox\n"),
            "{}",
            body.text
        );
        let html = body.html.unwrap();
        let quote = html.find("</blockquote>").unwrap();
        let signature = html.find("<b>Hossam Ahmed</b>").unwrap();
        assert!(quote < signature, "{html}");
        assert!(!html.contains("-- "), "{html}");
    }

    #[test]
    fn a_plain_text_signature_gets_the_dash_line() {
        let request = Request {
            quote_in_text: false,
            inline_files: vec![],
            plain: true,
            text: "Yes.\n\nHossam Ahmed\nHyperbox".into(),
            ..signed(Kind::New, "", false)
        };
        let body = request.body(None, 0);
        assert_eq!(body.text, "Yes.\n\n-- \nHossam Ahmed\nHyperbox\n");
        assert_eq!(body.html, None);
    }

    /// A designed signature as the composer's block carries it.
    fn designed() -> serde_json::Value {
        serde_json::json!({
            "v": 2, "design": "plain",
            "fields": { "name": "Lina Haddad", "company": "Acme",
                        "links": [{ "url": "github.com/lina" }] },
            "mail": "<table data-hb=\"x\"><tr><td><div data-hb=\"name\">Lina Haddad</div>\
                     <div>Acme</div><script>steal()</script>\
                     <a href=\"javascript:x()\">x</a></td></tr></table>",
        })
    }

    fn block(kind: Kind, typed: &str, stored: serde_json::Value, below: bool) -> Request {
        Request {
            html: Some(typed.into()),
            signature: Some(SignatureUse {
                html: String::new(),
                below,
                stored: Some(stored),
            }),
            ..request(kind, "")
        }
    }

    const BLOCK_TEXT: &str = "-- \nLina Haddad\nAcme\nGitHub: https://github.com/lina";

    #[test]
    fn a_designed_block_in_new_mail_sends_both_parts_through_the_sanitizer() {
        let request = block(Kind::New, "<p>Here it is.</p>", designed(), false);
        let (raw, out, _) = sent(request.draft(None, 0).unwrap());
        assert!(raw.contains("multipart/alternative"), "{raw}");
        let text = out.text.unwrap().replace("\r\n", "\n");
        assert!(
            text.contains(&format!("Here it is.\n\n{BLOCK_TEXT}")),
            "{text:?}"
        );
        let html = out.html.unwrap();
        assert!(
            html.contains("Lina Haddad") && html.contains("data-hb=\"name\""),
            "{html}"
        );
        assert!(html.find("Here it is.").unwrap() < html.find("Lina Haddad").unwrap());
        for bad in ["steal", "script", "javascript"] {
            assert!(!html.contains(bad), "{bad}: {html}");
        }
        // Plain text mode: the text part only, with the dash line.
        let plain = Request {
            plain: true,
            text: "Here it is.".into(),
            ..block(Kind::New, "", designed(), false)
        };
        let (_, out, _) = sent(plain.draft(None, 0).unwrap());
        assert_eq!(out.html, None);
        assert_eq!(
            out.text.unwrap().replace("\r\n", "\n").trim_end(),
            format!("Here it is.\n\n{BLOCK_TEXT}")
        );
    }

    #[test]
    fn a_block_goes_above_or_below_the_quote_of_a_reply() {
        let m = meta(lina(), vec![person(None, ME)], vec![]);
        let original = body(Some("Is 8 fine?"), None);
        let above =
            block(Kind::Reply, "<p>Yes.</p>", designed(), false).body(Some((&m, &original)), 0);
        assert!(
            above
                .text
                .starts_with(&format!("Yes.\n\n{BLOCK_TEXT}\n\nOn ")),
            "{:?}",
            above.text
        );
        let html = above.html.unwrap();
        assert!(
            html.find("data-hb=\"name\"").unwrap() < html.find("<blockquote").unwrap(),
            "{html}"
        );
        let below =
            block(Kind::Reply, "<p>Yes.</p>", designed(), true).body(Some((&m, &original)), 0);
        assert!(
            below
                .text
                .ends_with(&format!("> Is 8 fine?\n\n{BLOCK_TEXT}\n")),
            "{:?}",
            below.text
        );
        let html = below.html.unwrap();
        assert!(html.find("</blockquote>").unwrap() < html.find("data-hb=\"name\"").unwrap());
        // An unfolded quote is the person's text: the block follows it.
        let unfolded = Request {
            quote_in_text: true,
            ..block(
                Kind::Reply,
                "<p>Yes.</p><blockquote>Is 8 fine?</blockquote>",
                designed(),
                false,
            )
        }
        .body(Some((&m, &original)), 0);
        assert!(
            unfolded.text.ends_with(&format!("{BLOCK_TEXT}\n")),
            "{:?}",
            unfolded.text
        );
        // No signature (the composer sends none when "Replies and forwards" is off).
        let none = Request {
            signature: None,
            ..block(Kind::Reply, "<p>Yes.</p>", designed(), false)
        }
        .body(Some((&m, &original)), 0);
        assert!(!none.text.contains("-- \n"), "{:?}", none.text);
    }

    #[test]
    fn a_first_form_block_sends_what_the_editor_signature_sent() {
        let first = serde_json::json!({ "html": SIGNATURE, "forNew": true });
        let body = block(Kind::New, "<p>See you at 8.</p>", first, false).body(None, 0);
        assert_eq!(body.text, "See you at 8.\n\n-- \nHossam Ahmed\nHyperbox\n");
        let html = body.html.unwrap();
        assert!(
            html.contains(&format!(
                "<div dir=\"auto\"><br></div>{}",
                Rich::parse(SIGNATURE).mail_html()
            )),
            "{html}"
        );
    }

    /// The worst case of the change: a draft saved by the composer before the block (its
    /// signature in the text, as `{ html, below }`) opens and sends what it sent before.
    #[test]
    fn a_draft_from_before_the_block_sends_unchanged() {
        let saved = serde_json::json!({
            "kind": "new", "account": 1, "recipients": [{
                "name": "sara@example.com", "email": "sara@example.com", "field": "to" }],
            "subject": "Plans", "text": "See you at 8.\n\nHossam Ahmed\nHyperbox",
            "html": format!("<p>See you at 8.</p><p><br></p>{SIGNATURE}"),
            "signature": { "html": SIGNATURE, "below": false },
        });
        let request: Request = serde_json::from_value(saved).unwrap();
        assert!(request.signature.as_ref().unwrap().stored.is_none());
        let (_, out, _) = sent(request.draft(None, 0).unwrap());
        assert_eq!(
            out.text.unwrap().replace("\r\n", "\n").trim_end(),
            "See you at 8.\n\n-- \nHossam Ahmed\nHyperbox"
        );
        assert_eq!(request.written().trim_end(), "See you at 8.");
    }

    #[test]
    fn a_name_that_is_not_ascii_is_an_encoded_word_in_from() {
        let mut draft = request(Kind::New, "Hi").draft(None, 0).unwrap();
        draft.from = Some(person(Some("Hossam Aḥmad"), "me@example.com"));
        let raw = hyperbox_mime::build(&draft, 1_794_303_660, "s@example.com").unwrap();
        let raw = String::from_utf8_lossy(&raw);
        assert!(
            raw.starts_with("From: =?utf-8?B?SG9zc2FtIEHhuKVtYWQ=?= <me@example.com>\r\n"),
            "{raw}"
        );
        let parsed = hyperbox_mime::parse_draft(raw.as_bytes()).unwrap();
        assert_eq!(parsed.from.unwrap().name.as_deref(), Some("Hossam Aḥmad"));
    }

    #[test]
    fn drafts_need_valid_recipients_and_the_original() {
        let mut request = Request {
            quote_in_text: false,
            inline_files: vec![],
            kind: Kind::New,
            account: 1,
            recipients: vec![],
            subject: String::new(),
            text: String::new(),
            message: -1,
            at: None,
            from: None,
            signature: None,
            html: None,
            plain: false,
        };
        assert!(request.draft(None, 0).is_err());
        request.recipients = vec![Recipient::typed("karim@mansour")];
        assert_eq!(
            request.draft(None, 0).unwrap_err(),
            "“karim@mansour” is not a valid address."
        );
        request.recipients = vec![
            Recipient::typed("Lina Haddad <lina@example.com>"),
            Recipient {
                field: Field::Bcc,
                ..Recipient::typed("omar@example.org")
            },
        ];
        let draft = request.draft(None, 0).unwrap();
        assert_eq!(
            (emails(&draft.to), emails(&draft.bcc)),
            (vec!["lina@example.com"], vec!["omar@example.org"])
        );
        assert_eq!(draft.to[0].name.as_deref(), Some("Lina Haddad"));
        request.kind = Kind::Reply;
        assert!(request.draft(None, 0).is_err());
    }

    #[test]
    fn addresses_are_checked_for_typing_mistakes() {
        for good in [
            "a@b.co",
            "lina.haddad+trip@mail.example.com",
            "x_y@sub-domain.example",
        ] {
            assert!(valid_address(good), "{good}");
        }
        for bad in [
            "karim@mansour",
            "lina",
            "@example.com",
            "a@b..com",
            "a b@example.com",
            "lína@example.com",
            "a@exa mple.com",
            "a@-.\u{0}",
            "<a@b.co>",
        ] {
            assert!(!valid_address(bad), "{bad}");
        }
        let pasted =
            Recipient::typed_list("a@x.com, \"Haddad, Lina\" <lina@example.com>; b@y.com,");
        let emails: Vec<&str> = pasted.iter().map(|r| r.email.as_str()).collect();
        assert_eq!(emails, ["a@x.com", "lina@example.com", "b@y.com"]);
        let lines = Recipient::typed_list("a@x.com\r\n\"Lina <lina@example.com>\nB <b@y.com>\n\n");
        let people: Vec<(&str, &str)> = lines
            .iter()
            .map(|r| (r.name.as_str(), r.email.as_str()))
            .collect();
        assert_eq!(
            people,
            [
                ("a@x.com", "a@x.com"),
                ("Lina", "lina@example.com"),
                ("B", "b@y.com")
            ]
        );
        let typed = Recipient::typed("\"Haddad, Lina\" <lina@example.com>,");
        assert_eq!(
            (typed.name.as_str(), typed.email.as_str()),
            ("Haddad, Lina", "lina@example.com")
        );
        assert!(Recipient::typed("karim@mansour").invalid);
    }

    #[test]
    fn dates_read_in_the_local_time_zone() {
        assert_eq!(format_date(0, 0), "Thu, 1 Jan 1970 at 00:00");
        assert_eq!(
            format_date(1_794_303_660, -10 * 3600),
            "Mon, 9 Nov 2026 at 23:41"
        );
        assert_eq!(format_date(951_782_400, 0), "Tue, 29 Feb 2000 at 00:00");
    }

    #[test]
    fn requests_parse_from_qml_json() {
        let json = r#"{"kind":"replyAll","account":2,"subject":"Re: x","text":"t","message":9,"html":"<p>t</p>","plain":true,
            "recipients":[{"name":"Lina","email":"lina@example.com","field":"cc"}]}"#;
        let request: Request = serde_json::from_str(json).unwrap();
        assert_eq!(
            (request.kind, request.message, request.at),
            (Kind::ReplyAll, 9, None)
        );
        assert_eq!(
            (request.html.as_deref(), request.plain),
            (Some("<p>t</p>"), true)
        );
        // A draft from before the formatted editor has neither.
        let old: Request =
            serde_json::from_str(r#"{"kind":"new","account":1,"recipients":[],"text":"t"}"#)
                .unwrap();
        assert_eq!((old.html, old.plain), (None, false));
        assert_eq!(request.recipients[0].field, Field::Cc);
        assert_eq!(Kind::parse("forward"), Some(Kind::Forward));
        assert_eq!(Kind::parse("nope"), None);
        // Bad JSON from the UI is an error, never a panic.
        assert!(serde_json::from_str::<Request>(r#"{"kind":1}"#).is_err());
    }
}
