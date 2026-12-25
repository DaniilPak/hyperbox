//! Migration 28 as it ships, frozen: never edit it. The search index holds folded text, so a
//! search ignores case, accents and Arabic and Hebrew points. The index keeps no text and the
//! tokenizer can split a word at a mark, so the index does not show which entries change: every
//! Message is indexed again from its row and its body. One transaction with the version step: a
//! cut step leaves schema 27 and every entry as it was.
use std::borrow::Cow;

use hyperbox_core::contract::Result;
use hyperbox_core::contract::model::{Address, MessageBody};
use rusqlite::{Connection, OptionalExtension, params};
use unicode_normalization::UnicodeNormalization;

use crate::codec::Json;
use crate::{Db, text};

pub(super) fn upgrade(db: &Connection) -> Result<()> {
    let ids: Vec<i64> = db
        .prepare("SELECT rowid FROM message_fts")
        .db()?
        .query_map([], |r| r.get(0))
        .db()?
        .collect::<rusqlite::Result<_>>()
        .db()?;

    let mut read = db
        .prepare(
            "SELECT m.subject, m.sender, m.to_list, m.cc_list, b.text, b.html
             FROM messages m LEFT JOIN bodies b ON b.message = m.id WHERE m.id = ?",
        )
        .db()?;
    let mut delete = db.prepare("DELETE FROM message_fts WHERE rowid = ?").db()?;
    let mut insert = db
        .prepare(
            "INSERT INTO message_fts (rowid, subject, sender, recipients, body)
             VALUES (?, ?, ?, ?, ?)",
        )
        .db()?;
    for id in ids {
        let row = read
            .query_row([id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Json<Address>>(1)?.0,
                    r.get::<_, Json<Vec<Address>>>(2)?.0,
                    r.get::<_, Json<Vec<Address>>>(3)?.0,
                    MessageBody {
                        text: r.get(4)?,
                        html: r.get(5)?,
                        missing: false,
                    },
                ))
            })
            .optional();
        // A row that does not decode must not stop the app from opening: its entry stays as it was.
        if let Err(
            rusqlite::Error::FromSqlConversionFailure(..)
            | rusqlite::Error::InvalidColumnType(..)
            | rusqlite::Error::IntegralValueOutOfRange(..),
        ) = row
        {
            log::warn!("left an unreadable message as it was in the search index upgrade");
            continue;
        }
        delete.execute([id]).db()?;
        // An entry with no Message finds nothing: it only goes.
        let Some((subject, from, to, cc, body)) = row.db()? else {
            continue;
        };
        insert
            .execute(params![
                id,
                fold(&subject),
                fold(&text::people([&from])),
                fold(&text::people(to.iter().chain(&cc))),
                fold(&text::body(&body)),
            ])
            .db()?;
    }
    Ok(())
}

/// `text::fold` as this step ships it.
fn fold(text: &str) -> Cow<'_, str> {
    // The tokenizer folds ASCII.
    if text.is_ascii() {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    for c in text.nfkd().filter(|&c| !is_mark(c)) {
        if c.is_ascii() {
            out.push(c.to_ascii_lowercase());
            continue;
        }
        // Lower, upper, lower is the full case folding: `ẞ` and `ß` become `ss`, `ς` becomes `σ`.
        for c in c
            .to_lowercase()
            .flat_map(char::to_uppercase)
            .flat_map(char::to_lowercase)
        {
            match letter(c) {
                Some(plain) => out.push_str(plain),
                None => out.push(c),
            }
        }
    }
    Cow::Owned(out.nfc().collect())
}

/// Whether `c` is a combining mark of Latin, Greek, Cyrillic, Hebrew or Arabic.
fn is_mark(c: char) -> bool {
    matches!(c,
        '\u{300}'..='\u{36F}' | '\u{1AB0}'..='\u{1AFF}' | '\u{1DC0}'..='\u{1DFF}'
        | '\u{FE20}'..='\u{FE2F}'
        // Cyrillic
        | '\u{483}'..='\u{489}' | '\u{2DE0}'..='\u{2DFF}' | '\u{A66F}'..='\u{A672}'
        | '\u{A674}'..='\u{A67D}' | '\u{A69E}'..='\u{A69F}'
        // Hebrew
        | '\u{591}'..='\u{5BD}' | '\u{5BF}' | '\u{5C1}'..='\u{5C2}' | '\u{5C4}'..='\u{5C5}'
        | '\u{5C7}' | '\u{FB1E}'
        // Arabic
        | '\u{610}'..='\u{61A}' | '\u{64B}'..='\u{65F}' | '\u{670}' | '\u{6D6}'..='\u{6DC}'
        | '\u{6DF}'..='\u{6E4}' | '\u{6E7}'..='\u{6E8}' | '\u{6EA}'..='\u{6ED}'
        | '\u{897}'..='\u{89F}' | '\u{8CA}'..='\u{8E1}' | '\u{8E3}'..='\u{8FF}'
    )
}

/// The plain spelling of a lowercase letter that does not decompose.
fn letter(c: char) -> Option<&'static str> {
    Some(match c {
        'ı' => "i",
        'ł' => "l",
        'ø' => "o",
        'đ' | 'ð' => "d",
        'þ' => "th",
        'æ' => "ae",
        'œ' => "oe",
        'ħ' => "h",
        'ŧ' => "t",
        _ => return None,
    })
}
