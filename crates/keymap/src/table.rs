//! The keymap as JSON for QML: what `KeymapEngine.table` and its answers hold.

use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::keymap::{Keymap, Refusal};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Key {
    /// The portable text: what `add` and `remove` take.
    keys: String,
    /// This key as Qt's Shortcut takes it.
    sequences: Vec<String>,
    /// The design's text, for `Kbd`.
    hint: String,
    built_in: bool,
}

/// `{ actions: { <id>: { hints, keys, scopes, steps } }, problems }`:
/// - `hints`: every key as the design writes it, the built-in ones first;
/// - `keys`: every key with its portable text, its texts for Qt's Shortcut (a key with Enter
///   has two: Return and the keypad's Enter), its hint and whether it is built in;
/// - `steps`: the action takes keys of several steps;
/// - `problems`: the saved entries left out at the last load.
pub fn table_json(map: &Keymap) -> String {
    let mut actions = Map::new();
    for def in map.actions() {
        let bindings: Vec<_> = map.keys_of(def.id).collect();
        let entry = json!({
            "hints": bindings.iter().map(|b| b.keys.hint()).collect::<Vec<_>>(),
            "keys": bindings.iter().map(|b| Key { keys: b.keys.to_string(), sequences: b.keys.qt_sequences(), hint: b.keys.hint(), built_in: b.built_in }).collect::<Vec<_>>(),
            "scopes": def.scopes,
            "steps": def.scopes.iter().all(|s| s.takes_steps()),
        });
        actions.insert(def.id.to_owned(), entry);
    }
    json!({ "actions": Value::Object(actions), "problems": map.problems() }).to_string()
}

/// `{ ok }`, or `{ ok: false, reason, clashes }` with the clashes that refused it.
pub fn refusal_json(result: &Result<(), Refusal>) -> String {
    match result {
        Ok(()) => json!({ "ok": true }),
        Err(refusal) => {
            let clashes = match refusal {
                Refusal::Clashes(clashes) => {
                    serde_json::to_value(clashes).expect("clashes serialize")
                }
                _ => json!([]),
            };
            json!({ "ok": false, "reason": refusal.code(), "clashes": clashes })
        }
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::System;

    #[test]
    fn lists_every_key_of_an_action() {
        let mut map = Keymap::new(System {
            native_menu_bar: false,
        });
        map.add("compose.send", "Alt+S", false).unwrap();
        let table: Value = serde_json::from_str(&table_json(&map)).unwrap();
        let send = &table["actions"]["compose.send"];
        assert_eq!(
            send["keys"][0]["sequences"],
            json!(["Ctrl+Return", "Ctrl+Enter"])
        );
        assert_eq!(send["hints"], json!(["Ctrl Enter", "Alt S"]));
        assert_eq!(
            send["keys"][1],
            json!({ "keys": "Alt+S", "sequences": ["Alt+S"], "hint": "Alt S", "builtIn": false })
        );
        assert_eq!(send["steps"], json!(false));
        assert_eq!(
            table["actions"]["mail.goInbox"]["keys"][0]["sequences"],
            json!(["G, I"])
        );
        assert_eq!(table["actions"]["mail.goInbox"]["steps"], json!(true));
    }

    #[test]
    fn says_why_a_key_was_refused() {
        let mut map = Keymap::new(System {
            native_menu_bar: false,
        });
        let answer: Value =
            serde_json::from_str(&refusal_json(&map.add("mail.star", "E", false))).unwrap();
        assert_eq!(answer["reason"], "clash");
        assert_eq!(answer["clashes"][0]["action"], "mail.archive");
        assert_eq!(answer["clashes"][0]["kind"], "conflict");
        assert_eq!(answer["clashes"][0]["builtIn"], true);
        assert_eq!(refusal_json(&Ok(())), r#"{"ok":true}"#);
    }
}
