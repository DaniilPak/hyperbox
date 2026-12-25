//! Migration 28 as it ships, frozen: never edit it. The search index holds the Turkish `ı` as
//! `i`, as it already held `I`, so a search ignores the case of that letter. The index keeps no
//! text, so each Message whose entry has a word with `ı` is indexed again from its row and its
//! body; the other entries stay. One transaction with the version step: a cut step leaves schema
//! 27 and every entry as it was.
use hyperbox_core::contract::Result;
use hyperbox_core::contract::model::{Address, MessageBody};
use rusqlite::{Connection, OptionalExtension, params};

use crate::codec::Json;
use crate::{Db, text};

pub(super) fn upgrade(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE VIRTUAL TABLE temp.fts_words USING fts5vocab(main, message_fts, 'row');
         CREATE VIRTUAL TABLE temp.fts_places USING fts5vocab(main, message_fts, 'instance');",
    )
    .db()?;
    let ids: Vec<i64> = db
        .prepare(
            "SELECT DISTINCT p.doc FROM temp.fts_words w CROSS JOIN temp.fts_places p
             ON p.term = w.term WHERE instr(w.term, 'ı')",
        )
        .db()?
        .query_map([], |r| r.get(0))
        .db()?
        .collect::<rusqlite::Result<_>>()
        .db()?;
    db.execute_batch("DROP TABLE temp.fts_words; DROP TABLE temp.fts_places;")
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
        let fold = |text: String| text.replace('ı', "i");
        insert
            .execute(params![
                id,
                fold(subject),
                fold(text::people([&from])),
                fold(text::people(to.iter().chain(&cc))),
                fold(text::body(&body)),
            ])
            .db()?;
    }
    Ok(())
}
