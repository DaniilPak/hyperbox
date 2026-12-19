//! The keymap is the one place a key of the app is written. A key typed again in QML drifts: the
//! shortcut sheet said "View original Ctrl U" for a key nothing had, and the reader found its
//! archive action by the hint "E". This test walks the app's and the kit's QML and fails on:
//! - a key in a `Shortcut`'s `sequence`/`sequences`, a menu item's `shortcut` or a key hint
//!   (`kbd`, `tipKbd`) that is not a reserved key (`RESERVED`: Esc, Enter, the text keys…);
//! - an action id (`KeyAction { action: … }`, `Keymap.hint(…)`, `Keymap.matches(…)`…) that the
//!   table does not have;
//! - an action of the table that no QML uses.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use hyperbox_keymap::{ACTIONS, Sequence, is_reserved};

/// The QML folders of the product (tests and capture drivers may write keys).
const FOLDERS: &[&str] = &["app/qml", "ui/qml"];

#[test]
fn keys_come_from_the_keymap() {
    let mut strays = Vec::new();
    let mut used = BTreeSet::new();
    for file in qml_files() {
        let text = std::fs::read_to_string(&file).unwrap();
        let name = file.strip_prefix(crates()).unwrap().display().to_string();
        for (index, line) in text.lines().enumerate() {
            let code = code_of(line);
            for literal in key_literals(&code) {
                if !reserved(&literal) {
                    strays.push(format!(
                        "{name}:{}: {literal:?} ({})",
                        index + 1,
                        line.trim()
                    ));
                }
            }
            for id in action_ids(&code) {
                if !ACTIONS.iter().any(|a| a.id == id) {
                    strays.push(format!("{name}:{}: unknown action {id:?}", index + 1));
                }
                used.insert(id);
            }
        }
    }
    assert!(
        strays.is_empty(),
        "keys written outside the keymap (use KeyAction, Keymap.hint or Keymap.matches with an \
         action of crates/keymap/src/actions.rs):\n{}",
        strays.join("\n")
    );
    let unused: Vec<_> = ACTIONS
        .iter()
        .map(|a| a.id)
        .filter(|id| !used.contains(*id))
        .collect();
    assert!(unused.is_empty(), "actions no QML uses: {unused:?}");
}

/// A literal that is no key (`"cancel"`), or whose every step is a reserved key ("Esc", "Ctrl C",
/// "Left Right" for the arrows).
fn reserved(literal: &str) -> bool {
    let Some(keys) = as_keys(literal) else {
        return true;
    };
    keys.chords()
        .iter()
        .all(|chord| is_reserved(&Sequence::single(*chord)))
}

/// The keys a literal names, in portable text (`Ctrl+K`, `G,I`) or as a hint (`Ctrl K`, `G I`).
fn as_keys(literal: &str) -> Option<Sequence> {
    if !literal.contains(' ') {
        return Sequence::parse(literal).ok();
    }
    // A hint: modifiers stay with the next cap, any other cap ends a step.
    let words = literal
        .replace("Page Up", "PgUp")
        .replace("Page Down", "PgDown");
    let mut steps = Vec::new();
    let mut step = String::new();
    for word in words.split(' ').filter(|w| !w.is_empty()) {
        step.push_str(word);
        if ["Ctrl", "Alt", "Shift", "Meta"].contains(&word) {
            step.push('+');
        } else {
            steps.push(std::mem::take(&mut step));
        }
    }
    if !step.is_empty() || steps.is_empty() {
        return None;
    }
    Sequence::parse(&steps.join(",")).ok()
}

/// The string literals in the value of a key property on this line.
fn key_literals(code: &str) -> Vec<String> {
    let code = without_keymap_calls(code);
    let mut found = Vec::new();
    // A key named in a sentence: `KeyLabel.text("Ctrl ;")`.
    for call in ["KeyLabel.text(", "KeyLabel.caps(", "KeyLabel.native("] {
        let mut rest = code.as_str();
        while let Some(at) = rest.find(call) {
            rest = &rest[at + call.len()..];
            if rest.trim_start().starts_with('"') {
                found.extend(strings(rest).into_iter().next());
            }
        }
    }
    for property in ["sequence", "sequences", "shortcut", "kbd", "tipKbd", "keys"] {
        let mut rest = code.as_str();
        while let Some(at) = find_word(rest, property) {
            let after = rest[at + property.len()..].trim_start();
            rest = &rest[at + property.len()..];
            let Some(value) = after.strip_prefix(':') else {
                continue;
            };
            // The value runs to the end of the statement or of the object entry.
            let end = statement_end(value);
            let value = &value[..end];
            let value = value
                .split(", ")
                .take_while(|part| !looks_like_next_entry(part))
                .collect::<Vec<_>>()
                .join(", ");
            found.extend(strings(&value).into_iter().filter(|s| !s.is_empty()));
        }
    }
    found
}

/// The code without the arguments of `Keymap.…("<action>")` calls: they name actions, not keys.
fn without_keymap_calls(code: &str) -> String {
    let mut out = String::new();
    let mut rest = code;
    while let Some(at) = rest.find("Keymap.") {
        let call = &rest[at..];
        let Some(open) = call.find('(') else { break };
        let Some(close) = call.find(')') else { break };
        out.push_str(&rest[..at + open + 1]);
        rest = &call[close..];
    }
    out.push_str(rest);
    out
}

/// `name:` of the next object entry (`{ kbd: "E", reason: "…" }`).
fn looks_like_next_entry(part: &str) -> bool {
    let part = part.trim_start();
    let ident: String = part
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    !ident.is_empty() && part[ident.len()..].trim_start().starts_with(':')
}

/// The action ids the line names: every literal of the form `<area>.<name>`, with an area of the
/// table, on a line that uses the keymap (`Keymap.…(…)`, `action:`, `firstKey(`), wherever it
/// sits: a call, a ternary, an array of ids. A literal that a name is added to
/// (`"workspace.account" + n`) names each of its actions.
fn action_ids(code: &str) -> Vec<String> {
    let uses_keymap = code.contains("Keymap.")
        || code.contains("firstKey(")
        || find_word(code, "action").is_some_and(|at| code[at + 6..].trim_start().starts_with(':'));
    if !uses_keymap {
        return Vec::new();
    }
    let areas: BTreeSet<&str> = ACTIONS
        .iter()
        .map(|a| a.id.split('.').next().unwrap())
        .collect();
    let mut found = Vec::new();
    for (literal, after) in strings_with_rest(code) {
        let Some((area, name)) = literal.split_once('.') else {
            continue;
        };
        if !areas.contains(area)
            || name.is_empty()
            || !name.chars().all(|c| c.is_ascii_alphanumeric())
        {
            continue;
        }
        if after.trim_start().starts_with('+') {
            found.extend((1..=9).map(|n| format!("{literal}{n}")));
        } else {
            found.push(literal);
        }
    }
    found
}

/// Where a property's value ends: the first `;` or `}` outside a string.
fn statement_end(value: &str) -> usize {
    let mut quote = None;
    let mut escaped = false;
    for (i, c) in value.char_indices() {
        match quote {
            Some(_) if escaped => escaped = false,
            Some(_) if c == '\\' => escaped = true,
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == ';' || c == '}' => return i,
            None => {}
        }
    }
    value.len()
}

/// The double-quoted literals of a piece of code, each with the code after it.
fn strings_with_rest(code: &str) -> Vec<(String, &str)> {
    let mut found = Vec::new();
    let mut chars = code.char_indices();
    while let Some((_, c)) = chars.next() {
        if c != '"' {
            continue;
        }
        let mut literal = String::new();
        let mut end = code.len();
        while let Some((i, c)) = chars.next() {
            match c {
                '\\' => literal.extend(chars.next().map(|(_, c)| c)),
                '"' => {
                    end = i + 1;
                    break;
                }
                c => literal.push(c),
            }
        }
        found.push((literal, &code[end..]));
    }
    found
}

fn find_word(text: &str, word: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(at) = text[from..].find(word) {
        let at = from + at;
        let before = text[..at].chars().next_back();
        let after = text[at + word.len()..].chars().next();
        let boundary = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        if boundary(before) && boundary(after) && before != Some('.') {
            return Some(at);
        }
        from = at + word.len();
    }
    None
}

/// The double-quoted string literals of a piece of code.
fn strings(code: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut chars = code.chars();
    while let Some(c) = chars.next() {
        if c != '"' {
            continue;
        }
        let mut literal = String::new();
        while let Some(c) = chars.next() {
            match c {
                '\\' => literal.extend(chars.next()),
                '"' => break,
                c => literal.push(c),
            }
        }
        found.push(literal);
    }
    found
}

/// The line without its `//` comment (a `//` inside a string stays).
fn code_of(line: &str) -> String {
    let mut quote = None;
    let mut previous = ' ';
    for (i, c) in line.char_indices() {
        match quote {
            Some(q) if c == q && previous != '\\' => quote = None,
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '/' && previous == '/' => return line[..i - 1].to_owned(),
            _ => {}
        }
        previous = c;
    }
    line.to_owned()
}

fn crates() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap()
}

fn qml_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut folders: Vec<PathBuf> = FOLDERS.iter().map(|f| crates().join(f)).collect();
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|e| e == "qml") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

#[test]
fn the_checks_see_what_they_look_for() {
    assert_eq!(
        key_literals(r#"Shortcut { sequence: "E"; enabled: x }"#),
        ["E"]
    );
    assert_eq!(
        key_literals(r##"sequences: ["#", "Delete"]"##),
        ["#", "Delete"]
    );
    assert_eq!(
        key_literals(r#"action("archive", qsTr("Archive"), "archive", "E")"#),
        Vec::<String>::new()
    );
    assert_eq!(
        key_literals(r#"{ label: qsTr("Undo"), kbd: "Z", undo: true }"#),
        ["Z"]
    );
    assert_eq!(
        key_literals(r#"kbd: root.ok ? "Ctrl Enter" : """#),
        ["Ctrl Enter"]
    );
    assert_eq!(
        key_literals(r#"kbd: Keymap.hint("mail.archive")"#),
        Vec::<String>::new()
    );
    assert_eq!(
        key_literals(r#"control.kbd; visible: x"#),
        Vec::<String>::new()
    );
    assert!(reserved("Esc") && reserved("Ctrl C") && reserved("Page Up") && reserved("Shift+F10"));
    assert!(reserved("Left Right") && reserved("cancel"));
    assert!(
        !reserved("E")
            && !reserved("Ctrl K")
            && !reserved("G I")
            && !reserved("G ")
            && !reserved("G,1")
    );
    assert!(!reserved("Ctrl Shift 7") && !reserved("Ctrl ,") && !reserved("#"));
    assert_eq!(
        action_ids(r#"KeyAction { action: "mail.archive" }"#),
        ["mail.archive"]
    );
    assert_eq!(
        action_ids(r#"kbd: Keymap.hint("app.quit"), x: Keymap.hint("app.settings")"#),
        ["app.quit", "app.settings"]
    );
    assert_eq!(key_literals(r#"x: KeyLabel.text("Ctrl ;")"#), ["Ctrl ;"]);
    assert_eq!(key_literals(r#"kbd: "Ctrl ;"; x: 1"#), ["Ctrl ;"]);
    assert_eq!(key_literals(r#"Kbd { keys: "?" }"#), ["?"]);
    assert_eq!(
        action_ids(r#"kbd: Keymap.hint(c ? "mail.typo" : "mail.reply")"#),
        ["mail.typo", "mail.reply"]
    );
    assert_eq!(
        action_ids(r#"accepted = ["attachment.save", "x.y"].some(a => Keymap.matches(a, event))"#),
        ["attachment.save"]
    );
    assert_eq!(
        action_ids(r#"action: "workspace.account" + (index + 1)"#).len(),
        9
    );
    assert!(action_ids(r#"Analytics.count("mail.archive")"#).is_empty());
    assert_eq!(code_of(r#"x: "https://a" // E"#), r#"x: "https://a" "#);
}
