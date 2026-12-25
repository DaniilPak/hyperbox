//! Schema 28: the search index holds `ı` as `i`. Messages with that letter are indexed again
//! from their rows; every other entry stays, and a cut step leaves schema 27.
use rusqlite::Connection;

/// A schema 27 store with one Message per `(subject, sender, HTML body, indexed)`, ids 1, 2, …
/// in order, indexed as that build did it. `indexed` is the body text its index holds.
fn schema_27(messages: &[(&str, &str, &str, &str)]) -> Connection {
    let mut conn = Connection::open_in_memory().unwrap();
    crate::schema::migrate_to(&mut conn, 27).unwrap();
    conn.execute_batch(
        "INSERT INTO accounts(id, address, name, tone, settings)
             VALUES (1, 'a@example.com', 'A', 1, '{}');
         INSERT INTO threads(id, account) VALUES (1, 1);",
    )
    .unwrap();
    for (i, (subject, sender, html, indexed)) in messages.iter().enumerate() {
        let id = i as i64 + 1;
        conn.execute(
            "INSERT INTO messages(id, account, thread, remote_id, refs, subject, sender, reply_to,
                 to_list, cc_list, date, snippet, seen, starred, answered, draft, attachments,
                 has_attachments, automated, size)
             VALUES (?1, 1, 1, ?1, '[]', ?2, json_object('name', ?3, 'email', 's@example.com'),
                 '[]', '[]', '[]', 0, '', 0, 0, 0, 0, '[]', 0, 0, 0)",
            (id, subject, sender),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO bodies(message, html) VALUES (?, ?)",
            (id, html),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO message_fts(rowid, subject, sender, recipients, body)
             VALUES (?, ?, ?, '', ?)",
            (id, subject, format!("{sender} s@example.com"), indexed),
        )
        .unwrap();
    }
    conn
}

fn find(conn: &Connection, words: &str) -> Vec<i64> {
    let query = crate::text::phrase(None, words).unwrap();
    conn.prepare("SELECT rowid FROM message_fts WHERE message_fts MATCH ? ORDER BY rowid")
        .unwrap()
        .query_map([query], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

#[test]
fn stored_mail_with_a_dotless_i_is_indexed_again() {
    let mut conn = schema_27(&[
        ("İndirim fırsatı", "Shop", "<p>Merhaba</p>", "Merhaba"),
        ("Hello", "Işık", "<p>fatura&#305;n</p>", "faturaın"),
        // Its entry differs from its row, to see that the step leaves it alone.
        ("Plain", "Shop", "<p>text</p>", "kept"),
    ]);
    assert_eq!(find(&conn, "fırsatı"), Vec::<i64>::new());
    crate::schema::migrate_to(&mut conn, 28).unwrap();
    assert_eq!(find(&conn, "fırsatı"), vec![1]);
    assert_eq!(find(&conn, "FIRSATI"), vec![1]);
    assert_eq!(find(&conn, "merhaba"), vec![1]);
    assert_eq!(find(&conn, "ışık"), vec![2]);
    assert_eq!(find(&conn, "FATURAIN"), vec![2]);
    assert_eq!(find(&conn, "s@example.com"), vec![1, 2, 3]);
    assert_eq!(find(&conn, "kept"), vec![3]);
}

#[test]
fn an_entry_with_no_message_does_not_stop_the_step() {
    let mut conn = schema_27(&[("Hello", "Shop", "", "")]);
    conn.execute(
        "INSERT INTO message_fts(rowid, subject, sender, recipients, body)
         VALUES (9, 'fırsatı', '', '', '')",
        [],
    )
    .unwrap();
    crate::schema::migrate_to(&mut conn, 28).unwrap();
    assert_eq!(find(&conn, "fırsatı"), Vec::<i64>::new());
    assert_eq!(find(&conn, "hello"), vec![1]);
}

#[test]
fn an_unreadable_message_does_not_stop_the_step() {
    let mut conn = schema_27(&[("kapı", "Shop", "", ""), ("fırsatı", "Shop", "", "")]);
    conn.execute("UPDATE messages SET sender = 'broken' WHERE id = 1", [])
        .unwrap();
    crate::schema::migrate_to(&mut conn, 28).unwrap();
    assert_eq!(find(&conn, "fırsatı"), vec![2]);
    // Its entry is still there: the words without the letter find it.
    assert_eq!(find(&conn, "shop"), vec![1, 2]);
}

#[test]
fn a_cut_step_keeps_schema_27_and_every_entry() {
    let mut conn = schema_27(&[("fırsatı", "Shop", "", ""), ("fırsatı", "Shop", "", "")]);
    // The step stops when it saves its work.
    conn.commit_hook(Some(|| true)).unwrap();
    assert!(crate::schema::migrate_to(&mut conn, 28).is_err());
    assert_eq!(crate::schema::version(&conn).unwrap(), 27);
    assert_eq!(find(&conn, "firsati"), Vec::<i64>::new());
    let old: i64 = conn
        .query_row(
            "SELECT count(*) FROM message_fts WHERE message_fts MATCH '\"fırsatı\"'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(old, 2);
}
