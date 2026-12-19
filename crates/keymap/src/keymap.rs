//! The keymap: each action's built-in keys and the person's own, the clash rules, and the saved
//! form of the person's keys.
//!
//! Rules:
//! - An action can have any number of keys. Built-in keys always stay; the person adds keys and
//!   removes only their own.
//! - Two keys clash where both actions work at the same time (`Scope::overlaps`):
//!   - the same presses at the same level: a **conflict**, Qt could run either;
//!   - one is a shorter start of the other (`G` and `G I`): a **conflict** too, the longer one
//!     can never finish;
//!   - the same presses at different levels: the narrower place **shadows** the wider one there
//!     (the editor's Ctrl K over the command palette's). Allowed, and listed.
//! - A key of the person's own may not take a reserved key (`RESERVED`), nor clash with a
//!   built-in key. It may replace a key of their own that it conflicts with.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::actions::{ACTIONS, ActionDef, Platforms, RESERVED};
use crate::key::{Chord, Key, Mods, ParseError, Sequence};

/// The most keys of their own a person can have; a saved file with more is cut there.
const MAX_OWN: usize = 512;
/// The largest saved text read.
const MAX_SAVED: usize = 64 * 1024;

/// The system the keymap is for: some actions exist only where the system draws the menu bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct System {
    pub native_menu_bar: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub action: &'static str,
    pub keys: Sequence,
    pub built_in: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ClashKind {
    /// Both would take the key: the new key cannot be added as it is.
    Conflict,
    /// One key is a shorter start of the other: the longer one could never finish.
    Prefix,
    /// The narrower place takes the key there (`narrower` says which one).
    Shadow,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Clash {
    pub kind: ClashKind,
    /// The other action.
    pub action: &'static str,
    /// The other action's key, in portable text.
    pub keys: String,
    pub built_in: bool,
    /// For a shadow: the new key is the narrower one, and wins.
    pub narrower: bool,
}

impl Clash {
    pub fn blocks(&self) -> bool {
        self.kind != ClashKind::Shadow
    }
}

/// Why a key was not added or removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    UnknownAction,
    Invalid(ParseError),
    Reserved,
    /// A key of two or more steps for an action that a control reads one press at a time.
    OneStepOnly,
    /// A key that types a character (no Ctrl, Alt or Meta) for an action that works only while
    /// the person types: the text would take it.
    TypesText,
    /// The action has this key already.
    Duplicate,
    /// A built-in key: it always stays.
    BuiltIn,
    /// The action has no such key of the person's own.
    NotFound,
    /// The key clashes, and the clashes listed cannot be replaced (or `replace` was not asked).
    Clashes(Vec<Clash>),
    TooMany,
}

impl Refusal {
    pub fn code(&self) -> &'static str {
        match self {
            Refusal::UnknownAction => "unknown_action",
            Refusal::Invalid(error) => error.code(),
            Refusal::Reserved => "reserved",
            Refusal::OneStepOnly => "one_step_only",
            Refusal::TypesText => "types_text",
            Refusal::Duplicate => "duplicate",
            Refusal::BuiltIn => "built_in",
            Refusal::NotFound => "not_found",
            Refusal::Clashes(_) => "clash",
            Refusal::TooMany => "too_many",
        }
    }
}

/// A saved entry that was not used, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Problem {
    /// Its place in the saved list, from 0.
    pub index: usize,
    pub action: String,
    pub keys: String,
    pub reason: &'static str,
}

/// One saved key: the saved form is a JSON list of these, in the order they were added.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Saved {
    action: String,
    keys: String,
}

#[derive(Clone, Debug)]
pub struct Keymap {
    system: System,
    built_in: Vec<Binding>,
    own: Vec<Binding>,
    problems: Vec<Problem>,
    /// The saved entries that did not load (an action of a newer version, a key a new built-in
    /// key took): saved again as they were, so a later version or a change can use them.
    kept: Vec<Value>,
}

impl Keymap {
    /// The built-in keys only.
    pub fn new(system: System) -> Keymap {
        let built_in = actions(system)
            .flat_map(|def| {
                def.keys.iter().map(|text| Binding {
                    action: def.id,
                    keys: Sequence::parse(text).expect("a built-in key parses"),
                    built_in: true,
                })
            })
            .collect();
        Keymap {
            system,
            built_in,
            own: Vec::new(),
            problems: Vec::new(),
            kept: Vec::new(),
        }
    }

    /// The built-in keys and the person's saved ones. An entry that is not valid any more (an
    /// action that went, a key that a new built-in key now takes, a text that is no key) is left
    /// out and listed in `problems`, and saved again as it was; the others work.
    pub fn load(system: System, saved: &str) -> Keymap {
        let mut map = Keymap::new(system);
        if saved.trim().is_empty() {
            return map;
        }
        let entries = if saved.len() > MAX_SAVED {
            Err("too_long")
        } else {
            serde_json::from_str::<Vec<Value>>(saved).map_err(|_| "unreadable")
        };
        let entries = match entries {
            Ok(entries) => entries,
            Err(reason) => {
                // Kept whole, as one entry, so a change of a key never writes over it.
                map.problems.push(Problem {
                    index: 0,
                    action: String::new(),
                    keys: String::new(),
                    reason,
                });
                map.kept.push(json!({ "unreadable": saved }));
                return map;
            }
        };
        for (index, value) in entries.into_iter().enumerate() {
            let Ok(entry) = serde_json::from_value::<Saved>(value.clone()) else {
                map.problems.push(Problem {
                    index,
                    action: String::new(),
                    keys: String::new(),
                    reason: "unreadable",
                });
                map.kept.push(value);
                continue;
            };
            if let Err(refusal) = map.add(&entry.action, &entry.keys, false) {
                map.problems.push(Problem {
                    index,
                    action: entry.action,
                    keys: entry.keys,
                    reason: refusal.code(),
                });
                map.kept.push(value);
            }
        }
        map
    }

    /// The saved form of the person's own keys.
    pub fn saved(&self) -> String {
        let own = self
            .own
            .iter()
            .map(|b| json!({ "action": b.action, "keys": b.keys.to_string() }));
        let entries: Vec<Value> = own.chain(self.kept.iter().cloned()).collect();
        if entries.is_empty() {
            String::new()
        } else {
            serde_json::to_string(&entries).expect("JSON values serialize")
        }
    }

    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }

    pub fn actions(&self) -> impl Iterator<Item = &'static ActionDef> {
        actions(self.system)
    }

    /// Every key, the built-in ones first, each in the order it was added.
    pub fn bindings(&self) -> impl Iterator<Item = &Binding> {
        self.built_in.iter().chain(&self.own)
    }

    /// One action's keys, the built-in ones first.
    pub fn keys_of<'a>(&'a self, action: &'a str) -> impl Iterator<Item = &'a Binding> {
        self.bindings().filter(move |b| b.action == action)
    }

    /// What `keys` would clash with if `action` had it, the worst first.
    pub fn clashes(&self, action: &str, keys: &Sequence) -> Vec<Clash> {
        let Some(def) = self.def(action) else {
            return Vec::new();
        };
        let mut found: Vec<Clash> = self
            .bindings()
            .filter(|b| b.action != action)
            .filter_map(|b| clash(def, keys, self.def(b.action)?, b))
            .collect();
        found.sort_by_key(|c| (c.kind, !c.built_in));
        found
    }

    /// Every clash between two keys in the map, each pair once (a shadow too). The built-in keys
    /// have no conflicts; the person's keys may have, when a later built-in key took one.
    pub fn all_clashes(&self) -> Vec<(Binding, Clash)> {
        let all: Vec<&Binding> = self.bindings().collect();
        let mut found = Vec::new();
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                if a.action == b.action {
                    continue;
                }
                let (Some(da), Some(db)) = (self.def(a.action), self.def(b.action)) else {
                    continue;
                };
                if let Some(c) = clash(da, &a.keys, db, b) {
                    found.push(((*a).clone(), c));
                }
            }
        }
        found
    }

    /// Gives `action` a key of the person's own. With `replace`, a key of the person's own that
    /// blocks it goes; a blocking built-in key always refuses.
    pub fn add(&mut self, action: &str, text: &str, replace: bool) -> Result<(), Refusal> {
        let def = self.def(action).ok_or(Refusal::UnknownAction)?;
        let keys = Sequence::parse(text).map_err(Refusal::Invalid)?;
        if is_reserved(&keys) {
            return Err(Refusal::Reserved);
        }
        if keys.chords().len() > 1 && !def.scopes.iter().all(|s| s.takes_steps()) {
            return Err(Refusal::OneStepOnly);
        }
        if keys.chords()[0].types_text() && def.scopes.iter().all(|s| s.types_text()) {
            return Err(Refusal::TypesText);
        }
        if self.keys_of(action).any(|b| b.keys.same_press(&keys)) {
            return Err(Refusal::Duplicate);
        }
        // A shorter start of another key of the same action: the longer key could never finish.
        let own_prefix: Vec<Clash> = self
            .keys_of(action)
            .filter(|b| b.keys.is_prefix_of(&keys) || keys.is_prefix_of(&b.keys))
            .map(|b| Clash {
                kind: ClashKind::Prefix,
                action: def.id,
                keys: b.keys.to_string(),
                built_in: b.built_in,
                narrower: false,
            })
            .collect();
        if !own_prefix.is_empty() {
            return Err(Refusal::Clashes(own_prefix));
        }
        if self.own.len() >= MAX_OWN {
            return Err(Refusal::TooMany);
        }
        let blocking: Vec<Clash> = self
            .clashes(action, &keys)
            .into_iter()
            .filter(Clash::blocks)
            .collect();
        if blocking.iter().any(|c| c.built_in) || (!blocking.is_empty() && !replace) {
            return Err(Refusal::Clashes(blocking));
        }
        self.own.retain(|b| {
            !blocking
                .iter()
                .any(|c| c.action == b.action && c.keys == b.keys.to_string())
        });
        self.own.push(Binding {
            action: def.id,
            keys,
            built_in: false,
        });
        Ok(())
    }

    /// `action` has a one-step key that is the press of a key event (Qt's key code and modifier
    /// flags). For the controls that read keys themselves, one press at a time.
    pub fn matches(&self, action: &str, code: i32, modifiers: i32) -> bool {
        let Some(chord) = Chord::from_qt(code, modifiers) else {
            return false;
        };
        let pressed = |chord: Chord| {
            let press = Sequence::single(chord);
            self.keys_of(action).any(|b| b.keys.same_press(&press))
        };
        // A digit or a symbol that the layout types with Shift (Ctrl 0 on AZERTY is Ctrl Shift
        // à): Qt's shortcuts try it without Shift too, so a control does the same.
        pressed(chord)
            || (chord.mods.contains(Mods::SHIFT)
                && !matches!(chord.key, Key::Char(c) if c.is_ascii_alphabetic())
                && matches!(chord.key, Key::Char(_))
                && pressed(Chord {
                    mods: chord.mods.without(Mods::SHIFT),
                    ..chord
                }))
    }

    /// Takes a key of the person's own from `action`.
    pub fn remove(&mut self, action: &str, text: &str) -> Result<(), Refusal> {
        self.def(action).ok_or(Refusal::UnknownAction)?;
        let keys = Sequence::parse(text).map_err(Refusal::Invalid)?;
        if self
            .built_in
            .iter()
            .any(|b| b.action == action && b.keys.same_press(&keys))
        {
            return Err(Refusal::BuiltIn);
        }
        let before = self.own.len();
        self.own
            .retain(|b| !(b.action == action && b.keys.same_press(&keys)));
        if self.own.len() == before {
            Err(Refusal::NotFound)
        } else {
            Ok(())
        }
    }

    /// Takes every key of the person's own from `action`: its built-in keys stay.
    pub fn reset(&mut self, action: &str) {
        self.own.retain(|b| b.action != action);
        self.kept.retain(|k| k["action"] != action);
        self.problems.retain(|p| p.action != action);
    }

    /// Takes every key of the person's own.
    pub fn reset_all(&mut self) {
        self.own.clear();
        self.kept.clear();
        self.problems.clear();
    }

    fn def(&self, action: &str) -> Option<&'static ActionDef> {
        self.actions().find(|d| d.id == action)
    }
}

fn actions(system: System) -> impl Iterator<Item = &'static ActionDef> {
    ACTIONS
        .iter()
        .filter(move |d| d.platforms == Platforms::All || system.native_menu_bar)
}

/// A key the person may not give an action.
pub fn is_reserved(keys: &Sequence) -> bool {
    RESERVED.iter().any(|r| {
        Sequence::parse(r)
            .expect("a reserved key parses")
            .same_press(keys)
    })
}

/// How `keys` of `def` clashes with `other`, if it does: the worst kind over the places where
/// both work.
fn clash(
    def: &ActionDef,
    keys: &Sequence,
    other_def: &ActionDef,
    other: &Binding,
) -> Option<Clash> {
    let same = keys.same_press(&other.keys);
    let prefix = keys.is_prefix_of(&other.keys) || other.keys.is_prefix_of(keys);
    if !same && !prefix {
        return None;
    }
    let mut worst: Option<(ClashKind, bool)> = None;
    for a in def.scopes {
        for b in other_def.scopes {
            if !a.overlaps(*b) {
                continue;
            }
            let found = if prefix {
                (ClashKind::Prefix, false)
            } else {
                // The narrower place takes the key only where its control reads its keys itself
                // and claims them first (`Scope::claims_keys`); two Qt shortcuts on one key make
                // Qt run neither.
                let (narrow, wide) = if a.level() >= b.level() {
                    (a, b)
                } else {
                    (b, a)
                };
                if narrow.level() > wide.level() && narrow.claims_keys() {
                    (ClashKind::Shadow, a.level() > b.level())
                } else {
                    (ClashKind::Conflict, false)
                }
            };
            if worst.is_none_or(|w| found.0 < w.0) {
                worst = Some(found);
            }
        }
    }
    let (kind, narrower) = worst?;
    Some(Clash {
        kind,
        action: other.action,
        keys: other.keys.to_string(),
        built_in: other.built_in,
        narrower,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINUX: System = System {
        native_menu_bar: false,
    };
    const MAC: System = System {
        native_menu_bar: true,
    };

    fn keys(map: &Keymap, action: &str) -> Vec<String> {
        map.keys_of(action).map(|b| b.keys.to_string()).collect()
    }

    #[test]
    fn built_in_keys_parse_and_never_conflict() {
        for system in [LINUX, MAC] {
            let map = Keymap::new(system);
            let blocking: Vec<_> = map
                .all_clashes()
                .into_iter()
                .filter(|(_, c)| c.blocks())
                .collect();
            assert!(blocking.is_empty(), "built-in conflicts: {blocking:#?}");
        }
    }

    #[test]
    fn built_in_keys_follow_the_rules_of_ones_own() {
        // A built-in key passes every check a key of the person's own must pass, except that it
        // may use a reserved key.
        for def in ACTIONS {
            for text in def.keys {
                let keys = Sequence::parse(text).unwrap();
                let steps = keys.chords().len() == 1 || def.scopes.iter().all(|s| s.takes_steps());
                assert!(
                    steps,
                    "{} {text}: more than one step where a control reads keys",
                    def.id
                );
                let typed =
                    keys.chords()[0].types_text() && def.scopes.iter().all(|s| s.types_text());
                assert!(!typed, "{} {text}: the text would take this key", def.id);
            }
        }
    }

    #[test]
    fn action_ids_are_unique_and_named_by_area() {
        let mut ids: Vec<&str> = ACTIONS.iter().map(|d| d.id).collect();
        ids.sort();
        let count = ids.len();
        ids.dedup();
        assert_eq!(ids.len(), count, "an id is twice in the table");
        for id in ids {
            let (area, name) = id.split_once('.').expect("<area>.<action>");
            assert!(
                !area.is_empty() && !name.is_empty() && !name.contains('.'),
                "{id}"
            );
        }
    }

    #[test]
    fn menu_bar_actions_exist_only_with_the_native_menu_bar() {
        assert!(
            Keymap::new(LINUX)
                .keys_of("app.newMessage")
                .next()
                .is_none()
        );
        assert_eq!(keys(&Keymap::new(MAC), "app.newMessage"), ["Ctrl+N"]);
    }

    #[test]
    fn an_action_takes_several_keys_and_built_in_keys_stay() {
        let mut map = Keymap::new(LINUX);
        assert_eq!(keys(&map, "mail.delete"), ["#", "Del"]);
        map.add("mail.archive", "Y", false).unwrap();
        map.add("mail.archive", "Ctrl+Shift+E", false).unwrap();
        assert_eq!(keys(&map, "mail.archive"), ["E", "Y", "Ctrl+Shift+E"]);
        assert_eq!(map.remove("mail.archive", "E"), Err(Refusal::BuiltIn));
        map.remove("mail.archive", "y").unwrap();
        assert_eq!(map.remove("mail.archive", "Y"), Err(Refusal::NotFound));
        map.reset("mail.archive");
        assert_eq!(keys(&map, "mail.archive"), ["E"]);
    }

    #[test]
    fn refuses_bad_keys() {
        let mut map = Keymap::new(LINUX);
        assert_eq!(
            map.add("mail.nothing", "Y", false),
            Err(Refusal::UnknownAction)
        );
        assert_eq!(
            map.add("mail.archive", "Ctrl+", false),
            Err(Refusal::Invalid(ParseError::NoKey))
        );
        assert_eq!(
            map.add("mail.archive", "Escape", false),
            Err(Refusal::Reserved)
        );
        assert_eq!(
            map.add("mail.archive", "Ctrl+C", false),
            Err(Refusal::Reserved)
        );
        assert_eq!(map.add("mail.archive", "e", false), Err(Refusal::Duplicate));
        map.add("mail.archive", "Y", false).unwrap();
        assert_eq!(map.add("mail.archive", "Y", false), Err(Refusal::Duplicate));
        // Where the person types, a key that types a character would go into the text.
        assert_eq!(map.add("editor.bold", "B", false), Err(Refusal::TypesText));
        assert_eq!(
            map.add("compose.send", "Shift+S", false),
            Err(Refusal::TypesText)
        );
        map.add("compose.send", "Alt+S", false).unwrap();
        // Undo works in Mail too, where no text has the focus.
        map.add("app.undo", "Shift+Z", false).unwrap();
        // The editor reads one press at a time.
        assert_eq!(
            map.add("editor.bold", "G,B", false),
            Err(Refusal::OneStepOnly)
        );
        map.add("mail.archive", "G,E", false).unwrap();
    }

    #[test]
    fn matches_key_events() {
        const CTRL: i32 = 0x0400_0000;
        const SHIFT: i32 = 0x0200_0000;
        let mut map = Keymap::new(LINUX);
        assert!(map.matches("editor.bold", 0x42, CTRL));
        assert!(!map.matches("editor.bold", 0x42, CTRL | SHIFT));
        assert!(map.matches("editor.numberedList", 0x26, CTRL | SHIFT));
        assert!(map.matches("compose.send", 0x0100_0005, CTRL));
        assert!(!map.matches("mail.goInbox", 0x47, 0));
        map.add("editor.bold", "Alt+B", false).unwrap();
        assert!(map.matches("editor.bold", 0x42, 0x0800_0000));
        // A digit typed with Shift matches its key without Shift; a letter does not.
        assert!(map.matches("view.zoomReset", 0x30, CTRL | SHIFT));
        assert!(!map.matches("mail.archive", 0x45, SHIFT));
    }

    #[test]
    fn a_built_in_key_is_never_taken() {
        let mut map = Keymap::new(LINUX);
        let Err(Refusal::Clashes(clashes)) = map.add("mail.star", "E", true) else {
            panic!()
        };
        assert_eq!(clashes[0].kind, ClashKind::Conflict);
        assert_eq!(clashes[0].action, "mail.archive");
        assert!(clashes[0].built_in);
        assert_eq!(keys(&map, "mail.star"), ["S"]);
    }

    #[test]
    fn a_key_of_ones_own_is_replaced_only_when_asked() {
        let mut map = Keymap::new(LINUX);
        map.add("mail.archive", "Y", false).unwrap();
        let Err(Refusal::Clashes(clashes)) = map.add("mail.star", "Y", false) else {
            panic!()
        };
        assert_eq!(
            (clashes[0].action, clashes[0].built_in),
            ("mail.archive", false)
        );
        map.add("mail.star", "Y", true).unwrap();
        assert_eq!(keys(&map, "mail.archive"), ["E"]);
        assert_eq!(keys(&map, "mail.star"), ["S", "Y"]);
    }

    #[test]
    fn places_that_never_work_together_share_keys() {
        let mut map = Keymap::new(LINUX);
        // Mail's E archives, the calendar's E edits an event.
        assert!(
            map.clashes("calendar.editEvent", &Sequence::parse("E").unwrap())
                .is_empty()
        );
        // A mail-only key may take a calendar key.
        map.add("mail.goInbox", "N", false).unwrap();
        // A key for both workspaces clashes with each.
        let Err(Refusal::Clashes(clashes)) = map.add("workspace.search", "N", false) else {
            panic!()
        };
        let mut actions: Vec<_> = clashes.iter().map(|c| c.action).collect();
        actions.sort();
        assert_eq!(actions, ["calendar.newEvent", "mail.goInbox"]);
    }

    #[test]
    fn a_narrower_place_shadows_a_wider_one() {
        let map = Keymap::new(LINUX);
        let clashes = map.clashes("editor.link", &Sequence::parse("Ctrl+K").unwrap());
        assert_eq!(clashes.len(), 1);
        assert_eq!(
            (clashes[0].kind, clashes[0].narrower),
            (ClashKind::Shadow, true)
        );
        let clashes = map.clashes("app.commandPalette", &Sequence::parse("Ctrl+K").unwrap());
        assert_eq!(
            (clashes[0].kind, clashes[0].narrower),
            (ClashKind::Shadow, false)
        );
        // A shadow does not block.
        let mut map = map;
        map.add("app.settings", "Ctrl+B", false).unwrap();
    }

    #[test]
    fn two_shortcuts_on_one_key_conflict_even_at_different_levels() {
        // A composer key is a Qt shortcut as the palette's is: Qt would run neither.
        let map = Keymap::new(LINUX);
        let clashes = map.clashes("compose.send", &Sequence::parse("Ctrl+K").unwrap());
        assert_eq!(clashes[0].kind, ClashKind::Conflict);
        // An attachment claims its keys first: it shadows the mail's.
        let clashes = map.clashes("attachment.save", &Sequence::parse("S").unwrap());
        assert_eq!(
            (clashes[0].kind, clashes[0].narrower),
            (ClashKind::Shadow, true)
        );
        // The event card and its booking panel show together.
        let clashes = map.clashes(
            "calendar.editEvent",
            &Sequence::parse("Ctrl+Enter").unwrap(),
        );
        assert_eq!(clashes[0].action, "booking.confirm");
    }

    #[test]
    fn a_shorter_start_conflicts() {
        let mut map = Keymap::new(LINUX);
        let Err(Refusal::Clashes(clashes)) = map.add("mail.star", "G", false) else {
            panic!()
        };
        assert!(clashes.iter().all(|c| c.kind == ClashKind::Prefix));
        assert!(clashes.iter().any(|c| c.action == "mail.goInbox"));
        assert!(clashes.iter().any(|c| c.action == "app.goMail"));
        let Err(Refusal::Clashes(clashes)) = map.add("mail.star", "E,X", false) else {
            panic!()
        };
        assert_eq!(clashes[0].action, "mail.archive");
        map.add("mail.star", "G,G", false).unwrap();
        // Nor against another key of the same action.
        map.add("mail.star", "Q,W", false).unwrap();
        let Err(Refusal::Clashes(clashes)) = map.add("mail.star", "Q", false) else {
            panic!()
        };
        assert_eq!(
            (clashes[0].kind, clashes[0].action),
            (ClashKind::Prefix, "mail.star")
        );
    }

    #[test]
    fn the_same_press_written_two_ways_clashes() {
        let mut map = Keymap::new(LINUX);
        let Err(Refusal::Clashes(clashes)) = map.add("mail.star", "Shift+/", false) else {
            panic!()
        };
        assert_eq!(clashes[0].action, "workspace.shortcuts");
        let Err(Refusal::Clashes(_)) = map.add("mail.star", "Shift+3", false) else {
            panic!()
        };
    }

    #[test]
    fn saves_and_loads_ones_own_keys() {
        let mut map = Keymap::new(LINUX);
        assert_eq!(map.saved(), "");
        map.add("mail.archive", "y", false).unwrap();
        map.add("calendar.today", "ctrl+t", false).unwrap();
        let saved = map.saved();
        assert_eq!(
            saved,
            r#"[{"action":"mail.archive","keys":"Y"},{"action":"calendar.today","keys":"Ctrl+T"}]"#
        );
        let loaded = Keymap::load(LINUX, &saved);
        assert!(loaded.problems().is_empty());
        assert_eq!(keys(&loaded, "mail.archive"), ["E", "Y"]);
        assert_eq!(loaded.saved(), saved);
    }

    #[test]
    fn a_load_keeps_the_good_entries_and_lists_the_others() {
        let saved = r#"[
            {"action":"mail.archive","keys":"Y"},
            {"action":"mail.gone","keys":"Q"},
            {"action":"mail.star","keys":"E"},
            {"action":"mail.star","keys":"Y"},
            {"action":"mail.star","keys":"Ctrl+Nope"},
            {"action":"mail.star","keys":"Esc"},
            {"keys":"Q"},
            42,
            {"action":"mail.star","keys":"Q","extra":true}
        ]"#;
        let map = Keymap::load(LINUX, saved);
        let reasons: Vec<_> = map.problems().iter().map(|p| (p.index, p.reason)).collect();
        assert_eq!(
            reasons,
            [
                (1, "unknown_action"),
                (2, "clash"),
                (3, "clash"),
                (4, "unknown_key"),
                (5, "reserved"),
                (6, "unreadable"),
                (7, "unreadable")
            ]
        );
        assert_eq!(keys(&map, "mail.archive"), ["E", "Y"]);
        assert_eq!(keys(&map, "mail.star"), ["S", "Q"]);
        // The saved form keeps the working keys first, then every readable entry that did not
        // load, as it was: a later version, or a key freed later, may use it.
        assert_eq!(
            map.saved(),
            concat!(
                r#"[{"action":"mail.archive","keys":"Y"},{"action":"mail.star","keys":"Q"},"#,
                r#"{"action":"mail.gone","keys":"Q"},{"action":"mail.star","keys":"E"},"#,
                r#"{"action":"mail.star","keys":"Y"},{"action":"mail.star","keys":"Ctrl+Nope"},"#,
                r#"{"action":"mail.star","keys":"Esc"},{"keys":"Q"},42]"#
            )
        );
        // A reset of the action drops its entries that did not load.
        let mut map = map;
        map.reset("mail.star");
        assert_eq!(
            map.saved(),
            r#"[{"action":"mail.archive","keys":"Y"},{"action":"mail.gone","keys":"Q"},{"keys":"Q"},42]"#
        );
        assert!(map.problems().iter().all(|p| p.action != "mail.star"));
    }

    #[test]
    fn an_unreadable_text_is_kept_through_a_change() {
        let mut map = Keymap::load(LINUX, "[{ not json");
        assert_eq!(map.problems()[0].reason, "unreadable");
        map.add("mail.archive", "Y", false).unwrap();
        let saved = map.saved();
        assert_eq!(
            saved,
            r#"[{"action":"mail.archive","keys":"Y"},{"unreadable":"[{ not json"}]"#
        );
        // It stays through every later load and change, until a reset of all.
        let mut again = Keymap::load(LINUX, &saved);
        assert_eq!(keys(&again, "mail.archive"), ["E", "Y"]);
        assert_eq!(again.saved(), saved);
        again.reset_all();
        assert_eq!(again.saved(), "");
    }

    #[test]
    fn a_saved_key_a_new_built_in_took_comes_back_when_freed() {
        // Saved when Y was free; then mail.archive got Y of its own. Y stays saved for star.
        let saved = r#"[{"action":"mail.archive","keys":"Y"},{"action":"mail.star","keys":"Y"}]"#;
        let mut map = Keymap::load(LINUX, saved);
        assert_eq!(keys(&map, "mail.star"), ["S"]);
        map.remove("mail.archive", "Y").unwrap();
        let again = Keymap::load(LINUX, &map.saved());
        assert_eq!(keys(&again, "mail.star"), ["S", "Y"]);
    }

    #[test]
    fn a_load_never_panics_on_any_text() {
        let samples = [
            "",
            " ",
            "null",
            "{}",
            "[]",
            "[null]",
            "[[]]",
            "\"x\"",
            "[{\"action\":1,\"keys\":2}]",
            "[{\"action\":\"mail.archive\",\"keys\":\"\"}]",
            "[{\"action\":\"mail.archive\",\"keys\":\",,,,,,\"}]",
            "[{\"action\":\"mail.archive\",\"keys\":\"+++++\"}]",
            "[{\"action\":\"mail.archive\",\"keys\":\"Ctrl+Ctrl+Ctrl\"}]",
            "[{\"action\":\"mail.archive\",\"keys\":\"\u{0}\"}]",
            "[{\"action\":\"mail.archive\",\"keys\":\"F99999999999\"}]",
            "[",
            "[{",
            "\u{feff}[]",
        ];
        for sample in samples {
            let map = Keymap::load(LINUX, sample);
            assert_eq!(
                map.bindings().filter(|b| b.built_in).count(),
                Keymap::new(LINUX).bindings().count()
            );
        }
        // A pseudo-random walk over the characters keys are made of.
        let alphabet: Vec<char> = "+,Ctrl Shift Alt Meta GKE1#?/=-Enter Esc F6 Page"
            .chars()
            .collect();
        let mut state = 0x2545_f491_u32;
        for _ in 0..2000 {
            let mut text = String::new();
            for _ in 0..(state % 24) {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                text.push(alphabet[state as usize % alphabet.len()]);
            }
            let saved = serde_json::to_string(&[Saved {
                action: "mail.archive".into(),
                keys: text.clone(),
            }])
            .unwrap();
            let map = Keymap::load(LINUX, &saved);
            // Whatever it read, it writes back in a form that reads the same.
            let again = Keymap::load(LINUX, &map.saved());
            assert_eq!(
                keys(&again, "mail.archive"),
                keys(&map, "mail.archive"),
                "{text:?}"
            );
        }
        let long = format!(
            "[{}]",
            vec![r#"{"action":"mail.archive","keys":"Y"}"#; 5000].join(",")
        );
        assert_eq!(Keymap::load(LINUX, &long).problems()[0].reason, "too_long");
    }

    #[test]
    fn a_new_built_in_key_wins_over_a_saved_one() {
        // A saved key that a built-in key now takes is left out on load, never the built-in one.
        let map = Keymap::load(LINUX, r#"[{"action":"mail.star","keys":"Ctrl+Shift+L"}]"#);
        assert_eq!(map.problems()[0].reason, "clash");
        assert_eq!(keys(&map, "mail.replyList"), ["Ctrl+Shift+L"]);
    }
}
