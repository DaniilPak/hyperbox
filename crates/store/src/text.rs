//! Text for the search index: HTML to plain text, and FTS5 query strings.

use std::borrow::Cow;

use hyperbox_core::contract::model::{Address, MessageBody};
use unicode_normalization::UnicodeNormalization;

/// The body text the index holds: the text part, else the HTML part as text.
pub fn body(body: &MessageBody) -> String {
    match (&body.text, &body.html) {
        (Some(text), _) => text.clone(),
        (None, Some(html)) => html_to_text(html),
        (None, None) => String::new(),
    }
}

/// Names and addresses as one line of words for the index.
pub fn people<'a>(addresses: impl IntoIterator<Item = &'a Address>) -> String {
    let mut out = String::new();
    for a in addresses {
        for part in a.name.iter().chain([&a.email]) {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(part);
        }
    }
    out
}

/// The words of an HTML document: tags removed, `<script>` and `<style>` contents dropped,
/// common entities decoded. Good enough for an index; not for display.
pub fn html_to_text(html: &str) -> String {
    walk(html, false)
}

/// An HTML document as plain text to read, where no HTML view shows it: a blank line at each
/// block (paragraph, div, list item, table row, heading), a line break at `<br>`, white space in
/// the text as one space, and the `<head>` left out.
pub fn html_to_plain(html: &str) -> String {
    walk(html, true)
}

/// Tags that start or end a block of text.
const BLOCKS: [&str; 18] = [
    "p",
    "div",
    "tr",
    "li",
    "ul",
    "ol",
    "table",
    "blockquote",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "section",
    "header",
    "footer",
];

/// The text of `html`; `layout` keeps blocks and line breaks (see [`html_to_plain`]).
fn walk(html: &str, layout: bool) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut rest = html;
    let text = |out: &mut String, s: &str| {
        if layout {
            for (i, word) in s.split_whitespace().enumerate() {
                let starts = i == 0 && !s.starts_with(char::is_whitespace);
                if !starts && !out.is_empty() && !out.ends_with([' ', '\n']) {
                    out.push(' ');
                }
                out.push_str(word);
            }
            if s.ends_with(char::is_whitespace) && !out.ends_with([' ', '\n']) {
                out.push(' ');
            }
        } else {
            out.push_str(s);
        }
    };
    while let Some(start) = rest.find(['<', '&']) {
        text(&mut out, &rest[..start]);
        rest = &rest[start..];
        if rest.starts_with('&') {
            let (entity, len) = entity(rest);
            text(&mut out, &entity);
            rest = &rest[len..];
            continue;
        }
        let end = rest.find('>').map_or(rest.len(), |i| i + 1);
        let tag = &rest[1..end];
        let name = tag
            .trim_start_matches('/')
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_lowercase();
        let closing = tag.starts_with('/');
        rest = &rest[end..];
        // In the index every tag separates words. To read, inline tags (b, a, span) join their
        // text, and table cells and images keep a space between theirs.
        match name.as_str() {
            _ if !layout => out.push(' '),
            "br" => out.push('\n'),
            n if BLOCKS.contains(&n) => out.push_str("\n\n"),
            "td" | "th" | "img" if !out.ends_with([' ', '\n']) => out.push(' '),
            _ => {}
        }
        let skip = matches!(name.as_str(), "script" | "style")
            || (layout && !closing && matches!(name.as_str(), "head" | "title"));
        if skip && !closing {
            let close = format!("</{name}");
            rest = find_ignore_case(rest, &close)
                .and_then(|i| rest[i..].split_once('>'))
                .map_or("", |(_, after)| after);
        }
    }
    text(&mut out, rest);
    out
}

fn find_ignore_case(haystack: &str, needle: &str) -> Option<usize> {
    haystack
        .as_bytes()
        .windows(needle.len())
        .position(|w| w.eq_ignore_ascii_case(needle.as_bytes()))
}

/// The text of the entity at the start of `s`, and its length in bytes. An unknown or broken
/// entity is kept as written. HTML escaped twice (`&amp;nbsp;`) decodes too, in two rounds and
/// no more.
fn entity(s: &str) -> (String, usize) {
    match reference(s) {
        Some(('&', len)) => match reference(&s[len - 1..]) {
            // `;nbsp;`: the `;` stands where the `&` was.
            Some((c, more)) => (c.to_string(), len - 1 + more),
            None => ("&".into(), len),
        },
        Some((c, len)) => (c.to_string(), len),
        None => ("&".into(), 1),
    }
}

/// The character of the reference that starts after the first byte of `s`, and the length of
/// the whole reference.
fn reference(s: &str) -> Option<(char, usize)> {
    let end = s.bytes().take(12).skip(1).position(|b| b == b';')? + 1;
    let name = &s[1..end];
    let c = match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        _ => name
            .strip_prefix("#x")
            .or_else(|| name.strip_prefix("#X"))
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            .or_else(|| name.strip_prefix('#').and_then(|dec| dec.parse().ok()))
            .and_then(char::from_u32)?,
    };
    Some((c, end + 1))
}

/// `text` as the index and its queries hold it, so a search ignores case, accents and Arabic and
/// Hebrew points. The tokenizer folds only a part of Unicode itself. Marks of other scripts stay:
/// they are vowels in Hindi and Thai, and part of the letter in Japanese.
pub fn fold(text: &str) -> Cow<'_, str> {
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

/// An FTS5 query that matches `value` as a phrase, in one column or in all of them. `None` when
/// `value` has no word to search for. Control characters (NUL ends a C string in FTS5) become
/// spaces.
pub fn phrase(column: Option<&str>, value: &str) -> Option<String> {
    let value = fold(value);
    if !value.chars().any(char::is_alphanumeric) {
        return None;
    }
    let value: String = value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let quoted = format!("\"{}\"", value.replace('"', "\"\""));
    Some(match column {
        Some(column) => format!("{column} : {quoted}"),
        None => quoted,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_becomes_words() {
        let html = r#"<html><head><style>p { color: red }</style><title>T</title></head>
            <body><p>Gate&nbsp;change &amp; <b>delay</b></p><SCRIPT type="x">var a = "<p>";</script>
            <p>caf&#233; &#x41; &bogus; a & b &lt;3</p></body></html>"#;
        let words: Vec<_> = html_to_text(html)
            .split_whitespace()
            .map(String::from)
            .collect();
        assert_eq!(
            words,
            [
                "T", "Gate", "change", "&", "delay", "café", "A", "&bogus;", "a", "&", "b", "<3"
            ]
        );
    }

    #[test]
    fn html_edge_cases() {
        assert_eq!(html_to_text("a <b"), "a  ");
        assert_eq!(html_to_text("<style>x"), " ");
        assert_eq!(html_to_text("<scripts>x</scripts>").trim(), "x");
        assert_eq!(html_to_text("&#xD800;&"), "&#xD800;&");
    }

    #[test]
    fn html_escaped_twice_reads_as_text() {
        let html =
            "<p>Term&amp;nbsp;starts Monday&amp;#39;s &amp;amp;amp; AT&amp;T &amp;bogus; &amp;</p>";
        assert_eq!(
            html_to_plain(html).trim(),
            "Term starts Monday's &amp; AT&T &bogus; &"
        );
    }

    #[test]
    fn html_reads_as_paragraphs_and_lines() {
        let html = "<html><head><title>News</title><style>p{}</style></head><body>\n\
            <div><p>Your  <b>gate</b>\n changed.</p><p>Line one<br>line two</p></div>\
            <table><tr><td>Seat</td><td>12A</td></tr></table></body></html>";
        let plain = html_to_plain(html);
        let paragraphs: Vec<Vec<&str>> = plain
            .split("\n\n")
            .map(|p| p.lines().map(str::trim).filter(|l| !l.is_empty()).collect())
            .filter(|p: &Vec<&str>| !p.is_empty())
            .collect();
        assert_eq!(
            paragraphs,
            [
                vec!["Your gate changed."],
                vec!["Line one", "line two"],
                vec!["Seat 12A"]
            ]
        );
    }

    #[test]
    fn fold_joins_the_spellings_of_a_word() {
        for (mail, search) in [
            ("Αθήνα", "αθηνα"),
            ("ΟΔΟΣ", "οδος"),
            ("Straße", "strasse"),
            ("STRAẞE", "strasse"),
            ("Łódź", "lodz"),
            ("Søren", "soren"),
            ("cœur", "coeur"),
            ("Ævar Þór", "aevar thor"),
            ("Đorđe", "dorde"),
            ("ёлка", "елка"),
            ("كِتَاب", "كتاب"),
            ("שָׁלוֹם", "שלום"),
            ("FIRSATI", "fırsatı"),
            ("İndirim", "indirim"),
            ("e\u{301}te\u{301}", "été"),
            ("ｆｉｌｅ ﬁle", "file file"),
        ] {
            assert_eq!(fold(mail).to_lowercase(), fold(search), "{mail}");
        }
        assert_eq!(fold("Straße Łódź"), "strasse lodz");
    }

    #[test]
    fn fold_keeps_marks_that_are_part_of_the_word() {
        for (word, other) in [
            ("कुल", "कल"),
            ("मेला", "मला"),
            ("คืน", "คน"),
            ("ปู่", "ปู"),
            ("がく", "かく"),
            ("パン", "ハン"),
        ] {
            assert_eq!(fold(word), word);
            assert_ne!(fold(word), fold(other), "{word}");
        }
        // One code point or two, a voiced kana is the same letter.
        assert_eq!(fold("か\u{3099}く"), "がく");
    }

    #[test]
    fn body_prefers_text() {
        let both = MessageBody {
            text: Some("plain".into()),
            html: Some("<p>html</p>".into()),
            missing: false,
        };
        assert_eq!(body(&both), "plain");
        let html = MessageBody {
            text: None,
            html: Some("<p>html</p>".into()),
            missing: false,
        };
        assert_eq!(body(&html).trim(), "html");
        assert_eq!(body(&MessageBody::default()), "");
    }

    #[test]
    fn people_lists_names_and_addresses() {
        let list = [
            Address {
                name: Some("Lina Haddad".into()),
                email: "lina@example.com".into(),
            },
            Address {
                name: None,
                email: "sam@example.org".into(),
            },
        ];
        assert_eq!(
            people(&list),
            "Lina Haddad lina@example.com sam@example.org"
        );
    }

    #[test]
    fn phrases_are_quoted() {
        assert_eq!(phrase(None, "gate change"), Some("\"gate change\"".into()));
        assert_eq!(
            phrase(Some("sender"), r#"a"b"#),
            Some("sender : \"a\"\"b\"".into())
        );
        assert_eq!(phrase(None, "!!! --"), None);
        assert_eq!(phrase(None, "a\0b\tc"), Some("\"a b c\"".into()));
        assert_eq!(phrase(None, "fırsatı"), Some("\"firsati\"".into()));
        // A fullwidth quote folds to `"`, and a mark alone to nothing.
        assert_eq!(phrase(None, "a＂b"), Some("\"a\"\"b\"".into()));
        assert_eq!(phrase(None, "\u{64E}"), None);
    }
}
