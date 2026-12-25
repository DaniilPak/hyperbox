//! `threads()`: every query Term, negation, Thread matching, paging, and the two plans.

use hyperbox_core::contract::query::{self, Clause, FolderRef, State, Term};
use hyperbox_core::contract::store::Count;

use super::*;
use crate::search::Plan;

/// Four single-Message Threads: three in the fixture Account, one in a second Account.
struct Corpus {
    f: Fixture,
    other: AccountId,
}

const JAN_1_2026: i64 = 1_767_225_600;

fn corpus() -> Corpus {
    let mut f = fixture();
    let other = f.store.add_account(&gmail_account(2)).unwrap();
    let other_inbox = f
        .store
        .set_folders(other, &[folder("INBOX", "Inbox", Some(FolderRole::Inbox))])
        .unwrap()[0]
        .id;
    let lina = person("Lina Haddad", "lina.haddad@example.com");

    let mut flight = message(f.account, "flight");
    flight.subject = "Flight to Lisbon".into();
    flight.from = lina.clone();
    flight.folders = vec![f.inbox, f.travel];
    flight.attachments = vec![attachment(false)];
    flight.date = JAN_1_2026 + 9 * 86_400;
    f.add_with(&flight, "Your gate change is at noon.");

    let mut receipt = message(f.account, "receipt");
    receipt.subject = "Your receipt".into();
    receipt.from = person("Shop", "noreply@shop.example");
    receipt.cc = vec![lina.clone()];
    receipt.folders = vec![f.archive];
    receipt.attachments = vec![attachment(true)];
    receipt.automated = true;
    receipt.flags.seen = true;
    receipt.date = JAN_1_2026 - 1;
    let html = MessageBody {
        text: None,
        html: Some(
            "<style>.gate { color: red }</style><p class=\"lisbon\">Thanks for your \
             <b>order</b></p>"
                .into(),
        ),
        missing: false,
    };
    f.store.upsert_message(&receipt, &html).unwrap();

    let mut lunch = message(f.account, "lunch");
    lunch.subject = "Lunch?".into();
    lunch.to = vec![person("Ana", "ana@example.net")];
    lunch.folders = vec![f.inbox];
    lunch.flags.seen = true;
    lunch.flags.starred = true;
    lunch.date = JAN_1_2026;
    f.add_with(&lunch, "Café at noon, change of plan");

    let mut report = message(other, "report");
    report.subject = "Flight report".into();
    report.from = lina;
    report.folders = vec![other_inbox];
    report.flags.seen = true;
    report.date = JAN_1_2026 + 31 * 86_400;
    f.add_with(&report, "All flights were on time.");

    Corpus { f, other }
}

const EVERY: [&str; 4] = ["flight", "lunch", "receipt", "report"];

impl Corpus {
    /// The remote ids that match, sorted.
    fn find(&self, query: &Query) -> Vec<String> {
        let mut ids: Vec<String> = self
            .f
            .rows(query)
            .iter()
            .flat_map(|row| self.f.store.thread(row.id).unwrap())
            .map(|(m, _)| m.remote_id)
            .collect();
        ids.sort();
        ids
    }

    fn term(&self, term: Term) -> Vec<String> {
        self.find(&Query::default().and(term))
    }

    fn parse(&self, input: &str) -> Vec<String> {
        self.find(&query::parse(input).unwrap())
    }
}

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn text(t: &str) -> Term {
    Term::Text(t.into())
}

#[test]
fn an_empty_query_lists_every_thread_newest_first() {
    let c = corpus();
    let rows = c.f.rows(&Query::default());
    let dates: Vec<_> = rows.iter().map(|r| r.date).collect();
    let mut sorted = dates.clone();
    sorted.sort_by(|a, b| b.cmp(a));
    assert_eq!(dates, sorted);
    assert_eq!(rows.len(), 4);
}

#[test]
fn text_searches_subject_people_and_body() {
    let c = corpus();
    assert_eq!(c.term(text("lisbon")), ids(&["flight"]), "subject");
    assert_eq!(c.term(text("noon")), ids(&["flight", "lunch"]), "body");
    assert_eq!(
        c.term(text("haddad")),
        ids(&["flight", "receipt", "report"]),
        "names"
    );
    assert_eq!(c.term(text("noreply")), ids(&["receipt"]), "address part");
    assert_eq!(
        c.term(text("ana@example.net")),
        ids(&["lunch"]),
        "a whole address"
    );
    assert_eq!(c.term(text("FLIGHT")), ids(&["flight", "report"]), "case");
    assert_eq!(c.term(text("cafe")), ids(&["lunch"]), "accents");
    assert_eq!(
        c.term(text("flights")),
        ids(&["report"]),
        "whole words only"
    );
}

#[test]
fn a_phrase_keeps_its_word_order() {
    let c = corpus();
    assert_eq!(c.term(text("gate change")), ids(&["flight"]));
    assert!(c.term(text("change gate")).is_empty());
}

#[test]
fn html_is_searched_as_text() {
    let c = corpus();
    assert_eq!(c.term(text("order")), ids(&["receipt"]));
    // Not tag names, attributes or style sheets.
    assert_eq!(c.term(text("gate")), ids(&["flight"]));
    assert_eq!(c.term(text("lisbon")), ids(&["flight"]));
    assert!(c.term(text("color")).is_empty());
}

#[test]
fn from_matches_the_sender_only() {
    let c = corpus();
    let lina = ids(&["flight", "report"]);
    assert_eq!(c.term(Term::From("lina".into())), lina);
    assert_eq!(c.term(Term::From("Lina Haddad".into())), lina);
    assert_eq!(c.term(Term::From("lina.haddad@example.com".into())), lina);
    assert_eq!(c.term(Term::From("noreply".into())), ids(&["receipt"]));
    assert!(c.term(Term::From("ana".into())).is_empty());
}

#[test]
fn to_matches_to_and_cc() {
    let c = corpus();
    assert_eq!(c.term(Term::To("ana".into())), ids(&["lunch"]));
    assert_eq!(c.term(Term::To("lina".into())), ids(&["receipt"]));
    assert!(c.term(Term::To("noreply".into())).is_empty());
}

#[test]
fn subject_matches_the_subject_only() {
    let c = corpus();
    assert_eq!(
        c.term(Term::Subject("flight".into())),
        ids(&["flight", "report"])
    );
    assert_eq!(c.term(Term::Subject("lunch".into())), ids(&["lunch"]));
    assert!(c.term(Term::Subject("noon".into())).is_empty());
}

#[test]
fn in_matches_a_role_or_a_folder_name() {
    let c = corpus();
    let role = |r| Term::In(FolderRef::Role(r));
    let name = |n: &str| Term::In(FolderRef::Name(n.into()));
    assert_eq!(
        c.term(role(FolderRole::Inbox)),
        ids(&["flight", "lunch", "report"])
    );
    assert_eq!(c.term(role(FolderRole::Archive)), ids(&["receipt"]));
    assert!(c.term(role(FolderRole::Trash)).is_empty());
    assert_eq!(c.term(name("travel")), ids(&["flight"]));
    assert_eq!(c.term(name("TRAVEL")), ids(&["flight"]));
    assert!(c.term(name("Nope")).is_empty());
}

#[test]
fn is_matches_flags() {
    let c = corpus();
    assert_eq!(c.term(Term::Is(State::Unread)), ids(&["flight"]));
    assert_eq!(c.term(Term::Is(State::Starred)), ids(&["lunch"]));
    assert_eq!(c.term(Term::Is(State::Automated)), ids(&["receipt"]));
}

#[test]
fn has_attachment_skips_inline_parts() {
    let c = corpus();
    assert_eq!(c.term(Term::HasAttachment), ids(&["flight"]));
}

#[test]
fn after_is_inclusive_and_before_is_not() {
    let c = corpus();
    assert_eq!(
        c.term(Term::After(JAN_1_2026)),
        ids(&["flight", "lunch", "report"])
    );
    assert_eq!(c.term(Term::Before(JAN_1_2026)), ids(&["receipt"]));
    assert_eq!(
        c.parse("after:2026-01-01 before:2026-01-02"),
        ids(&["lunch"])
    );
}

#[test]
fn account_limits_to_one_account() {
    let c = corpus();
    assert_eq!(c.term(Term::Account(c.other)), ids(&["report"]));
    assert_eq!(
        c.term(Term::Account(c.f.account)),
        ids(&["flight", "lunch", "receipt"])
    );
}

#[test]
fn negation_matches_the_rest() {
    let c = corpus();
    let terms = [
        text("noon"),
        text("gate change"),
        Term::From("lina".into()),
        Term::To("ana".into()),
        Term::Subject("flight".into()),
        Term::In(FolderRef::Role(FolderRole::Inbox)),
        Term::In(FolderRef::Name("travel".into())),
        Term::Is(State::Unread),
        Term::Is(State::Starred),
        Term::Is(State::Automated),
        Term::HasAttachment,
        Term::After(JAN_1_2026),
        Term::Before(JAN_1_2026),
        Term::Account(c.other),
    ];
    for term in terms {
        let matched = c.term(term.clone());
        let rest: Vec<String> = ids(&EVERY)
            .into_iter()
            .filter(|id| !matched.contains(id))
            .collect();
        let negated = Query {
            clauses: vec![Clause {
                negated: true,
                term: term.clone(),
            }],
        };
        assert_eq!(c.find(&negated), rest, "-{term:?}");
        assert!(
            !matched.is_empty() && !rest.is_empty(),
            "{term:?} tests nothing"
        );
    }
}

#[test]
fn clauses_all_hold() {
    let c = corpus();
    assert_eq!(c.parse("flight -in:travel"), ids(&["report"]));
    assert_eq!(
        c.parse("from:lina is:unread has:attachment noon"),
        ids(&["flight"])
    );
    assert!(c.parse("from:lina is:starred").is_empty());
}

#[test]
fn a_value_with_no_words_matches_nothing() {
    let c = corpus();
    assert!(c.term(text("!!!")).is_empty());
    assert!(c.term(Term::From("@".into())).is_empty());
    assert_eq!(c.parse("-!!!"), ids(&EVERY));
}

#[test]
fn search_syntax_in_values_is_plain_text() {
    let c = corpus();
    for input in [
        "AND",
        "OR",
        "NOT",
        "NEAR(",
        "*",
        "^x",
        "a\"b",
        "subject:\"x OR y\"",
        "col:x",
        "{x}",
        "flight*",
        "(noon",
        "a\0b",
        "\u{1}\u{7f}x",
    ] {
        c.f.store
            .threads(&query::parse(input).unwrap(), ALL)
            .unwrap();
    }
    assert_eq!(c.parse("(noon"), ids(&["flight", "lunch"]));
    // A NUL splits words: "gate\0change" is the phrase "gate change".
    assert_eq!(c.term(text("gate\0change")), ids(&["flight"]));
}

#[test]
fn a_thread_matches_when_one_message_passes_every_clause() {
    let mut f = fixture();
    let mut a = message(f.account, "a");
    a.from = person("Lina", "lina@example.com");
    let mut b = reply(f.account, "b", "a");
    b.attachments = vec![attachment(false)];
    f.add(&a);
    f.add(&b);
    let count = |input: &str| f.rows(&query::parse(input).unwrap()).len();
    assert_eq!(count("from:lina"), 1);
    assert_eq!(count("has:attachment"), 1);
    assert_eq!(count("from:lina has:attachment"), 0);
    // b is not from Lina, so the Thread has a Message that passes.
    assert_eq!(count("-from:lina"), 1);
}

/// Pages through `query` with keyset paging, and returns every row.
fn pages(f: &Fixture, query: &Query, limit: u32) -> Vec<ThreadId> {
    let mut page = Page {
        before: None,
        limit,
    };
    let mut out = Vec::new();
    loop {
        let rows = f.store.threads(query, page).unwrap();
        assert!(rows.len() <= limit as usize);
        let Some(last) = rows.last() else { break };
        page.before = Some((last.date, last.id));
        out.extend(rows.iter().map(|r| r.id));
    }
    out
}

#[test]
fn keyset_paging_visits_every_thread_once() {
    let mut f = fixture();
    // Equal dates test the tie on the Thread id.
    for i in 0..23 {
        let mut m = message(f.account, &format!("m{i}"));
        m.date = 1_000 + (i / 3);
        m.folders = vec![f.inbox];
        f.add_with(&m, "tango");
    }
    let all: Vec<ThreadId> = f.rows(&Query::default()).iter().map(|r| r.id).collect();
    assert_eq!(all.len(), 23);
    for query in [
        Query::default(),
        Query::unified_inbox(),
        query::parse("tango").unwrap(),
    ] {
        for limit in [1, 4, 23, 50] {
            assert_eq!(pages(&f, &query, limit), all, "{query:?} by {limit}");
        }
    }
}

#[test]
fn both_plans_give_the_same_rows() {
    let mut f = fixture();
    let other = f.store.add_account(&imap_account(2)).unwrap();
    let words = ["alpha", "bravo", "charlie", "delta", "echo"];
    let mut seed: u64 = 7;
    let mut next = |n: u64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) % n
    };
    for i in 0..300 {
        let account = if next(4) == 0 { other } else { f.account };
        let mut m = message(account, &format!("m{i}"));
        if i > 0 && next(2) == 0 {
            let parent = format!("m{}", next(i));
            m.in_reply_to = Some(mid(&parent));
        }
        m.date = next(200) as i64;
        m.flags.seen = next(3) > 0;
        m.flags.starred = next(10) == 0;
        m.automated = next(4) == 0;
        if account == f.account {
            m.folders = match next(3) {
                0 => vec![f.inbox],
                1 => vec![f.archive, f.travel],
                _ => vec![f.archive],
            };
        }
        if next(5) == 0 {
            m.attachments = vec![attachment(false)];
        }
        let body: Vec<&str> = (0..3).map(|_| words[next(5) as usize]).collect();
        f.add_with(&m, &body.join(" "));
    }

    let queries = [
        "alpha",
        "-alpha",
        "alpha bravo -charlie",
        "\"alpha bravo\"",
        "in:inbox",
        "-in:inbox is:unread",
        "in:travel has:attachment",
        "is:starred -is:automated",
        "echo after:1970-01-01",
        "-echo -delta",
        "subject:m1",
        "from:sam -to:nobody",
    ];
    let (mut short_scans, mut full_scans) = (0, 0);
    for input in queries {
        let query = query::parse(input).unwrap();
        for limit in [1, 3, 7] {
            let mut page = Page {
                before: None,
                limit,
            };
            loop {
                let mut plan = Plan::new(&query, page);
                let collect = plan.collect(&f.store.conn).unwrap();
                for probes in [false, true] {
                    for test in &mut plan.tests {
                        test.scan_probes = probes;
                    }
                    // The scan tests a window of Threads only: its rows start the page.
                    let scan = plan.scan(&f.store.conn).unwrap();
                    assert_eq!(scan, collect[..scan.len()], "{input} probes {probes}");
                    if scan.len() < collect.len() {
                        short_scans += 1;
                    } else if scan.len() == limit as usize {
                        full_scans += 1;
                    }
                }
                assert_eq!(f.store.threads(&query, page).unwrap(), collect, "{input}");
                let Some(last) = collect.last() else { break };
                page.before = Some((last.date, last.id));
            }
        }
    }
    // Both ways out of the scan plan ran.
    assert!(
        short_scans > 0 && full_scans > 0,
        "{short_scans} {full_scans}"
    );
}

/// Random input from the characters that matter to the parser, SQL and FTS5: every query that
/// parses runs; a query that does not parse is `Invalid`, never a panic or a storage error.
#[test]
fn random_queries_parse_or_are_invalid_and_always_run() {
    let c = corpus();
    let pieces: Vec<&str> = "flight|noon|lina|\"|-|:| |  |from:|to:|subject:|in:|is:|has:|\
        after:|before:|inbox|unread|attachment|2026-01-01|*|(|)|{|}|^|'|;|--|NEAR|OR|AND|NOT|\
        \0|\t|\n|é|日本|🙂|\u{202e}|?1|%|_|\\"
        .split('|')
        .collect();
    let mut seed: u64 = 0x5eed;
    let mut next = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let (mut ran, mut invalid) = (0, 0);
    for _ in 0..3_000 {
        let len = 1 + next(12);
        let input: String = (0..len).map(|_| pieces[next(pieces.len())]).collect();
        match query::parse(&input) {
            Ok(q) => {
                let page = Page {
                    before: None,
                    limit: 1 + next(5) as u32,
                };
                c.f.store
                    .threads(&q, page)
                    .unwrap_or_else(|e| panic!("{input:?}: {e}"));
                ran += 1;
            }
            Err(hyperbox_core::contract::Error::Invalid(_)) => invalid += 1,
            Err(e) => panic!("{input:?}: {e:?}"),
        }
    }
    assert!(ran > 1_000 && invalid > 100, "ran {ran}, invalid {invalid}");
}

#[test]
fn count_agrees_with_the_listed_threads_and_their_unread_flag() {
    let c = corpus();
    for input in [
        "",
        "in:inbox",
        "noon",
        "-in:inbox",
        "is:starred",
        "flight -lisbon",
    ] {
        let q = query::parse(input).unwrap();
        let rows = c.f.rows(&q);
        let unread = rows.iter().filter(|r| r.unread).count();
        assert_eq!(
            c.f.store.count(&q).unwrap(),
            Count {
                threads: rows.len() as u32,
                unread: unread as u32,
            },
            "{input:?}"
        );
    }
    let other = Query::unified_inbox().and(Term::Account(c.other));
    assert_eq!(
        c.f.store.count(&other).unwrap(),
        Count {
            threads: 1,
            unread: 0,
        }
    );
}

#[test]
fn interactive_search_prefix_and_server_identity_pages() {
    let c = corpus();
    let q = query::parse_search("fl").unwrap();
    assert_eq!(c.find(&q), ids(&["flight", "report"]));
    for exact in ["fl ", "\"fl\"", "fl to:lina", "ight"] {
        assert!(
            c.find(&query::parse_search(exact).unwrap()).is_empty(),
            "{exact}"
        );
    }
    let rows = c.f.rows(&q);
    let local = c.f.store.search_ids(&q).unwrap();
    assert_eq!(local, rows.iter().map(|r| r.id).collect::<Vec<_>>());
    assert_eq!(c.f.store.thread_rows(&local).unwrap(), rows);
    assert_eq!(
        c.f.store.matching_thread_ids(&q, &local[..1]).unwrap(),
        local[..1]
    );
    assert!(
        c.f.store
            .matching_thread_ids(&query::parse("receipt").unwrap(), &local)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        c.f.store
            .threads_for_remote(c.f.account, &ids(&["flight", "flight", "report"]))
            .unwrap(),
        vec![rows[1].id]
    );
}

#[test]
fn cached_search_survives_reopen_expires_with_its_account_and_validates_ids() {
    use hyperbox_core::contract::store::CachedSearch;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mail.db");
    let mut store = SqliteStore::open(&path).unwrap();
    let a = store.add_account(&gmail_account(1)).unwrap();
    let b = store.add_account(&gmail_account(2)).unwrap();
    let page = CachedSearch {
        remote_ids: vec!["old".into(), "kept".into(), "other-only".into()],
        limit: 3,
        more: true,
        fetched_at: 100,
    };
    let query = query::parse(r#"from:"Test User" gate"#).unwrap();
    let empty = CachedSearch {
        remote_ids: vec![],
        more: false,
        ..page.clone()
    };
    store
        .upsert_message(&message(a, "kept"), &MessageBody::default())
        .unwrap();
    store
        .upsert_message(&message(a, "old"), &MessageBody::default())
        .unwrap();
    store
        .upsert_message(&message(b, "other-only"), &MessageBody::default())
        .unwrap();
    store.save_search(a, &query, &page).unwrap();
    store.save_search(b, &query, &empty).unwrap();
    drop(store);

    let mut store = SqliteStore::open(&path).unwrap();
    let same = query::parse(r#"  FROM:"Test User"  gate "#).unwrap();
    assert_eq!(store.cached_search(a, &same).unwrap(), Some(page.clone()));
    assert_eq!(store.cached_search(b, &same).unwrap(), Some(empty.clone()));
    assert_eq!(
        store
            .cached_search(a, &query::parse("different").unwrap())
            .unwrap(),
        None
    );
    store.delete_message(a, "old").unwrap();
    assert_eq!(
        store.existing_remote_ids(a, &page.remote_ids).unwrap(),
        ["kept"]
    );
    store.remove_account(a).unwrap();
    assert_eq!(store.cached_search(a, &same).unwrap(), None);
    assert_eq!(store.cached_search(b, &same).unwrap(), Some(empty));
}

#[test]
fn cached_search_keeps_the_32_newest_results_per_account() {
    use hyperbox_core::contract::store::CachedSearch;

    let mut f = fixture();
    let other = f.store.add_account(&gmail_account(2)).unwrap();
    let q = |n| query::parse(&format!("result{n}")).unwrap();
    let page = CachedSearch {
        remote_ids: vec!["original".into()],
        limit: 12,
        more: true,
        fetched_at: 100,
    };
    f.store.save_search(other, &q(0), &page).unwrap();
    for n in 0..32 {
        f.store.save_search(f.account, &q(n), &page).unwrap();
    }
    let refreshed = CachedSearch {
        remote_ids: vec![],
        limit: 24,
        fetched_at: 101,
        more: false,
    };
    f.store.save_search(f.account, &q(0), &refreshed).unwrap();
    f.store.save_search(f.account, &q(0), &page).unwrap(); // older response finished later
    let same_second = CachedSearch {
        fetched_at: refreshed.fetched_at,
        ..page.clone()
    };
    f.store.save_search(f.account, &q(0), &same_second).unwrap();
    f.store.save_search(f.account, &q(32), &page).unwrap();
    assert_eq!(
        f.store.cached_search(f.account, &q(0)).unwrap(),
        Some(refreshed)
    );
    assert_eq!(f.store.cached_search(f.account, &q(1)).unwrap(), None);
    for n in 2..=32 {
        assert_eq!(
            f.store.cached_search(f.account, &q(n)).unwrap(),
            Some(page.clone())
        );
    }
    assert_eq!(f.store.cached_search(other, &q(0)).unwrap(), Some(page));
}

/// A probe looks one Thread's Messages up by `m.thread`. With an account clause, SQLite chose
/// the account's index instead and read every Message of the account for each probed Thread:
/// a folder of a real Gmail account took 2.3 s to open, a scoped Inbox 0.5 s.
#[test]
fn the_scan_probes_messages_by_thread_also_with_an_account_clause() {
    let c = corpus();
    let queries = [
        Query::unified_inbox().and(Term::Account(c.other)),
        Query::default()
            .and(Term::In(FolderRef::Name("travel".into())))
            .and(Term::Account(c.f.account)),
    ];
    for query in queries {
        let plan = Plan::new(
            &query,
            Page {
                before: None,
                limit: 50,
            },
        );
        let sql = format!("EXPLAIN QUERY PLAN {}", plan.scan_sql());
        let mut stmt = c.f.store.conn.prepare(&sql).unwrap();
        let steps: Vec<String> = stmt
            .query_map(rusqlite::params_from_iter(&plan.params), |r| {
                r.get::<_, String>(3)
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(
            steps.iter().any(|s| s.contains("messages_thread")),
            "{query:?}: {steps:?}"
        );
        assert!(
            !steps.iter().any(|s| s.contains("account=?")),
            "{query:?}: {steps:?}"
        );
    }
}

#[test]
fn search_ignores_the_case_of_the_turkish_i() {
    let mut f = fixture();
    let mut lower = message(f.account, "lower");
    lower.subject = "İndirim fırsatı".into();
    lower.from = person("Işık Kaya", "isik@example.com");
    lower.to = vec![person("Yıldız", "yildiz@example.com")];
    f.add_with(&lower, "Faturanız hazır.");
    let mut upper = message(f.account, "upper");
    upper.subject = "İNDİRİM FIRSATI".into();
    upper.from = person("IŞIK KAYA", "isik@example.com");
    upper.to = vec![person("YILDIZ", "yildiz@example.com")];
    f.add_with(&upper, "FATURANIZ HAZIR.");

    let count = |input: &str| f.rows(&query::parse(input).unwrap()).len();
    for input in [
        "subject:fırsatı",
        "subject:FIRSATI",
        "subject:firsati",
        "from:ışık",
        "to:yıldız",
        "\"faturanız hazır\"",
        "\"FATURANIZ HAZIR\"",
        "faturaniz",
    ] {
        assert_eq!(count(input), 2, "{input}");
    }
    let prefix = query::parse_search("FATURANI").unwrap();
    assert_eq!(f.rows(&prefix).len(), 2);
    let prefix = query::parse_search("faturanı").unwrap();
    assert_eq!(f.rows(&prefix).len(), 2);
}

#[test]
fn search_finds_every_spelling_of_a_word() {
    let mut f = fixture();
    let words = [
        ("Αθήνα", "αθηνα"),
        ("Straße", "strasse"),
        ("Łódź", "lodz"),
        ("Søren", "soren"),
        ("cœur", "coeur"),
        ("ёлка", "елка"),
        ("كِتَاب", "كتاب"),
        ("שָׁלוֹם", "שלום"),
        ("FIRSATI", "fırsatı"),
    ];
    for (i, (mail, search)) in words.iter().enumerate() {
        let mut meta = message(f.account, &format!("subject-{i}"));
        meta.subject = (*mail).into();
        f.add_with(&meta, "");
        f.add_with(
            &message(f.account, &format!("body-{i}")),
            &format!("a {search} b"),
        );
    }
    let count = |input: &str| f.rows(&query::parse(input).unwrap()).len();
    for (mail, search) in words {
        assert_eq!(count(mail), 2, "{mail}");
        assert_eq!(count(search), 2, "{search}");
        assert_eq!(count(&format!("subject:{search}")), 1, "{search}");
    }
}

#[test]
fn search_keeps_words_of_other_scripts_apart() {
    let mut f = fixture();
    let pairs = [("कुल", "कल"), ("คืน", "คน"), ("がく", "かく")];
    for (i, (one, other)) in pairs.iter().enumerate() {
        f.add_with(&message(f.account, &format!("one-{i}")), one);
        f.add_with(&message(f.account, &format!("other-{i}")), other);
    }
    for word in pairs.iter().flat_map(|(one, other)| [one, other]) {
        assert_eq!(f.rows(&query::parse(word).unwrap()).len(), 1, "{word}");
    }
}
