//! Keys, chords and sequences: what a binding is, how it is written and how two of them compare.
//!
//! A sequence is written as Qt writes it (its portable text): modifiers then the key, joined with
//! `+`, and the chords of a two-step key joined with `,` (`Ctrl+Shift+L`, `G,I`). Reading is lenient
//! (any case, `Escape` or `Esc`, `Cmd` for `Ctrl`); writing always gives the one canonical form.
//! The design writes the same keys with spaces (`Ctrl Shift L`, `G I`): `hint()` gives that form.

use std::fmt;

/// The longest text `Sequence::parse` reads: a sequence of four chords with every modifier fits.
const MAX_TEXT: usize = 128;
/// Qt's limit: a QKeySequence holds up to four chords.
const MAX_CHORDS: usize = 4;

/// Modifier flags. `CTRL` is Command on macOS and `META` its Control key, as in Qt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Mods(u8);

impl Mods {
    pub const NONE: Mods = Mods(0);
    pub const CTRL: Mods = Mods(1);
    pub const ALT: Mods = Mods(2);
    pub const SHIFT: Mods = Mods(4);
    pub const META: Mods = Mods(8);

    pub fn contains(self, other: Mods) -> bool {
        self.0 & other.0 == other.0
    }
    pub fn with(self, other: Mods) -> Mods {
        Mods(self.0 | other.0)
    }
    pub fn without(self, other: Mods) -> Mods {
        Mods(self.0 & !other.0)
    }
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// The keys that have a name. `Enter` is both Return and the keypad's Enter: Qt tells them apart,
/// the person does not.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Named {
    Enter,
    Esc,
    Tab,
    Backspace,
    Insert,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    Left,
    Up,
    Right,
    Down,
    Space,
    Menu,
}

impl Named {
    const ALL: [Named; 16] = [
        Named::Enter,
        Named::Esc,
        Named::Tab,
        Named::Backspace,
        Named::Insert,
        Named::Delete,
        Named::Home,
        Named::End,
        Named::PageUp,
        Named::PageDown,
        Named::Left,
        Named::Up,
        Named::Right,
        Named::Down,
        Named::Space,
        Named::Menu,
    ];

    /// Qt's portable name.
    fn portable(self) -> &'static str {
        match self {
            Named::Enter => "Return",
            Named::Esc => "Esc",
            Named::Tab => "Tab",
            Named::Backspace => "Backspace",
            Named::Insert => "Ins",
            Named::Delete => "Del",
            Named::Home => "Home",
            Named::End => "End",
            Named::PageUp => "PgUp",
            Named::PageDown => "PgDown",
            Named::Left => "Left",
            Named::Up => "Up",
            Named::Right => "Right",
            Named::Down => "Down",
            Named::Space => "Space",
            Named::Menu => "Menu",
        }
    }

    /// The design's word (KeyLabel turns it into the platform's symbol).
    fn word(self) -> &'static str {
        match self {
            Named::Enter => "Enter",
            Named::Esc => "Esc",
            Named::Tab => "Tab",
            Named::Backspace => "Backspace",
            Named::Insert => "Insert",
            Named::Delete => "Delete",
            Named::Home => "Home",
            Named::End => "End",
            Named::PageUp => "Page Up",
            Named::PageDown => "Page Down",
            Named::Left => "Left",
            Named::Up => "Up",
            Named::Right => "Right",
            Named::Down => "Down",
            Named::Space => "Space",
            Named::Menu => "Menu",
        }
    }

    fn from_name(name: &str) -> Option<Named> {
        let lower = name.to_ascii_lowercase();
        let named = match lower.as_str() {
            "enter" | "return" => Named::Enter,
            "esc" | "escape" => Named::Esc,
            "ins" | "insert" => Named::Insert,
            "del" | "delete" => Named::Delete,
            "pgup" | "pageup" | "page up" => Named::PageUp,
            "pgdown" | "pgdn" | "pagedown" | "page down" => Named::PageDown,
            _ => {
                return Named::ALL
                    .into_iter()
                    .find(|n| n.word().eq_ignore_ascii_case(name));
            }
        };
        Some(named)
    }

    /// Qt's key code (`Qt::Key`).
    fn qt_code(self) -> i32 {
        match self {
            Named::Esc => 0x0100_0000,
            Named::Tab => 0x0100_0001,
            Named::Backspace => 0x0100_0003,
            Named::Enter => 0x0100_0004,
            Named::Insert => 0x0100_0006,
            Named::Delete => 0x0100_0007,
            Named::Home => 0x0100_0010,
            Named::End => 0x0100_0011,
            Named::Left => 0x0100_0012,
            Named::Up => 0x0100_0013,
            Named::Right => 0x0100_0014,
            Named::Down => 0x0100_0015,
            Named::PageUp => 0x0100_0016,
            Named::PageDown => 0x0100_0017,
            Named::Menu => 0x0100_0055,
            Named::Space => 0x20,
        }
    }
}

/// One key, with no modifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Key {
    /// A letter (upper case), a digit or a printable ASCII symbol.
    Char(char),
    Named(Named),
    /// F1 to F35.
    F(u8),
}

/// The symbols a US keyboard types with Shift, and the key under each. Two chords that differ
/// only in this are the same press: `?` is Shift `/`, and Qt reports Ctrl Shift 7 as Ctrl Shift
/// `&`. Other layouts put the symbols elsewhere, and Qt's own matching covers them.
const SHIFTED: [(char, char); 21] = [
    ('!', '1'),
    ('@', '2'),
    ('#', '3'),
    ('$', '4'),
    ('%', '5'),
    ('^', '6'),
    ('&', '7'),
    ('*', '8'),
    ('(', '9'),
    (')', '0'),
    ('_', '-'),
    ('+', '='),
    ('{', '['),
    ('}', ']'),
    ('|', '\\'),
    (':', ';'),
    ('"', '\''),
    ('<', ','),
    ('>', '.'),
    ('?', '/'),
    ('~', '`'),
];

impl Key {
    fn from_name(name: &str) -> Option<Key> {
        let mut chars = name.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            return (c.is_ascii_graphic()).then(|| Key::Char(c.to_ascii_uppercase()));
        }
        if let Some(digits) = name.strip_prefix(['F', 'f'])
            && !digits.starts_with('0')
            && let Ok(n) = digits.parse::<u8>()
            && (1..=35).contains(&n)
        {
            return Some(Key::F(n));
        }
        Named::from_name(name).map(Key::Named)
    }

    fn portable(self) -> String {
        match self {
            Key::Char(c) => c.to_string(),
            Key::Named(n) => n.portable().to_owned(),
            Key::F(n) => format!("F{n}"),
        }
    }

    fn word(self) -> String {
        match self {
            Key::Named(n) => n.word().to_owned(),
            other => other.portable(),
        }
    }

    /// The key from Qt's key code, if it is one a binding can name.
    pub fn from_qt(code: i32) -> Option<Key> {
        if let Ok(byte) = u8::try_from(code)
            && byte.is_ascii_graphic()
        {
            return Some(Key::Char((byte as char).to_ascii_uppercase()));
        }
        // Qt::Key_Enter (the keypad's) and Qt::Key_Backtab (Shift Tab) are spelled apart.
        match code {
            0x0100_0005 => return Some(Key::Named(Named::Enter)),
            0x0100_0002 => return Some(Key::Named(Named::Tab)),
            _ => {}
        }
        if (0x0100_0030..=0x0100_0052).contains(&code) {
            return Some(Key::F((code - 0x0100_0030 + 1) as u8));
        }
        Named::ALL
            .into_iter()
            .find(|n| n.qt_code() == code)
            .map(Key::Named)
    }
}

/// One key with its modifiers: one step of a sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Chord {
    pub mods: Mods,
    pub key: Key,
}

impl Chord {
    /// The physical press: a shifted symbol as its US key with Shift (`?` is Shift `/`).
    fn press(self) -> (Mods, Key) {
        if let Key::Char(c) = self.key
            && let Some((_, base)) = SHIFTED.iter().find(|(shifted, _)| *shifted == c)
        {
            return (self.mods.with(Mods::SHIFT), Key::Char(*base));
        }
        (self.mods, self.key)
    }

    /// The press types a character in a text field: a printable key or Space, with no Ctrl, Alt
    /// or Meta.
    pub fn types_text(self) -> bool {
        let typing = matches!(self.key, Key::Char(_) | Key::Named(Named::Space));
        typing && self.mods.without(Mods::SHIFT).is_empty()
    }

    /// Both chords are the same press.
    pub fn same_press(self, other: Chord) -> bool {
        self.press() == other.press()
    }

    /// The chord of a key event: Qt's key code and modifier flags (`Qt::KeyboardModifiers`).
    /// Shift Tab arrives as Backtab, with or without the Shift flag.
    pub fn from_qt(code: i32, modifiers: i32) -> Option<Chord> {
        let key = Key::from_qt(code)?;
        let mut mods = Mods::NONE;
        for (flag, m) in [
            (0x0400_0000, Mods::CTRL),
            (0x0800_0000, Mods::ALT),
            (0x0200_0000, Mods::SHIFT),
            (0x1000_0000, Mods::META),
        ] {
            if modifiers & flag != 0 {
                mods = mods.with(m);
            }
        }
        if code == 0x0100_0002 {
            mods = mods.with(Mods::SHIFT);
        }
        Some(Chord { mods, key })
    }

    fn mod_words(self) -> impl Iterator<Item = &'static str> {
        [
            (Mods::CTRL, "Ctrl"),
            (Mods::ALT, "Alt"),
            (Mods::SHIFT, "Shift"),
            (Mods::META, "Meta"),
        ]
        .into_iter()
        .filter(move |(m, _)| self.mods.contains(*m))
        .map(|(_, word)| word)
    }

    fn portable_with(self, key: &str) -> String {
        let mut text: Vec<&str> = self.mod_words().collect();
        text.push(key);
        text.join("+")
    }

    fn parse(text: &str) -> Result<Chord, ParseError> {
        let text = text.trim();
        // The key is the last part; `+` itself is a key ("Ctrl++").
        let (mods, key) = if text == "+" {
            ("", "+")
        } else if let Some(mods) = text.strip_suffix("++") {
            (mods, "+")
        } else {
            match text.rsplit_once('+') {
                Some((mods, key)) => (mods, key),
                None => ("", text),
            }
        };
        let key = key.trim();
        if key.is_empty() || mods_of(key).is_some() {
            return Err(ParseError::NoKey);
        }
        let mut chord = Chord {
            mods: Mods::NONE,
            key: Key::from_name(key).ok_or(ParseError::UnknownKey)?,
        };
        if !mods.is_empty() {
            for word in mods.split('+').map(str::trim) {
                chord.mods = chord
                    .mods
                    .with(mods_of(word).ok_or(ParseError::UnknownModifier)?);
            }
        }
        Ok(chord)
    }
}

fn mods_of(word: &str) -> Option<Mods> {
    match word.to_ascii_lowercase().as_str() {
        "ctrl" | "control" | "cmd" | "command" => Some(Mods::CTRL),
        "alt" | "option" | "opt" => Some(Mods::ALT),
        "shift" => Some(Mods::SHIFT),
        "meta" | "super" | "win" => Some(Mods::META),
        _ => None,
    }
}

/// Why a text is no key sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseError {
    Empty,
    TooLong,
    NoKey,
    UnknownKey,
    UnknownModifier,
    TooManyChords,
}

impl ParseError {
    pub fn code(self) -> &'static str {
        match self {
            ParseError::Empty => "empty",
            ParseError::TooLong => "too_long",
            ParseError::NoKey => "no_key",
            ParseError::UnknownKey => "unknown_key",
            ParseError::UnknownModifier => "unknown_modifier",
            ParseError::TooManyChords => "too_many_chords",
        }
    }
}

/// One to four chords pressed one after the other (`G,I`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Sequence(Vec<Chord>);

impl Sequence {
    pub fn parse(text: &str) -> Result<Sequence, ParseError> {
        if text.len() > MAX_TEXT {
            return Err(ParseError::TooLong);
        }
        if text.trim().is_empty() {
            return Err(ParseError::Empty);
        }
        let mut chords = Vec::new();
        for part in split_chords(text) {
            if chords.len() == MAX_CHORDS {
                return Err(ParseError::TooManyChords);
            }
            chords.push(Chord::parse(&part)?);
        }
        Ok(Sequence(chords))
    }

    pub fn chords(&self) -> &[Chord] {
        &self.0
    }

    pub fn single(chord: Chord) -> Sequence {
        Sequence(vec![chord])
    }

    /// Both are the same presses.
    pub fn same_press(&self, other: &Sequence) -> bool {
        self.0.len() == other.0.len() && self.0.iter().zip(&other.0).all(|(a, b)| a.same_press(*b))
    }

    /// This is a shorter start of `other`: pressing this ends before `other` can.
    pub fn is_prefix_of(&self, other: &Sequence) -> bool {
        self.0.len() < other.0.len() && self.0.iter().zip(&other.0).all(|(a, b)| a.same_press(*b))
    }

    /// The design's text: caps with spaces, chord after chord (`Ctrl Shift L`, `G I`).
    pub fn hint(&self) -> String {
        self.0
            .iter()
            .map(|c| {
                let mut caps: Vec<String> = c.mod_words().map(str::to_owned).collect();
                caps.push(c.key.word());
                caps.join(" ")
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The texts Qt's Shortcut takes, in portable form: one per spelling of Enter (Return, and
    /// the keypad's Enter).
    pub fn qt_sequences(&self) -> Vec<String> {
        let mut out = vec![String::new()];
        for (i, chord) in self.0.iter().enumerate() {
            let spellings: Vec<String> = if chord.key == Key::Named(Named::Enter) {
                vec![chord.portable_with("Return"), chord.portable_with("Enter")]
            } else {
                vec![chord.portable_with(&chord.key.portable())]
            };
            out = out
                .iter()
                .flat_map(|head| {
                    spellings.iter().map(move |s| {
                        if i == 0 {
                            s.clone()
                        } else {
                            format!("{head}, {s}")
                        }
                    })
                })
                .collect();
        }
        out
    }
}

/// The canonical portable text (`Ctrl+Shift+L`, `G,I`).
impl fmt::Display for Sequence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text: Vec<String> = self
            .0
            .iter()
            .map(|c| c.portable_with(&c.key.portable()))
            .collect();
        f.write_str(&text.join(","))
    }
}

/// The chords of a text. A `,` ends a chord unless it is the chord's key (`Ctrl+,`, `,`).
fn split_chords(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    for c in text.chars() {
        let trimmed = current.trim_end();
        // `Ctrl+,` names the comma; `Ctrl++,G` ends with the plus key, then a new step.
        let open = trimmed.ends_with('+') && !trimmed.ends_with("++") && trimmed != "+";
        if c == ',' && !trimmed.is_empty() && !open {
            parts.push(std::mem::take(&mut current));
        } else {
            current.push(c);
        }
    }
    parts.push(current);
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seq(text: &str) -> Sequence {
        Sequence::parse(text).unwrap_or_else(|e| panic!("{text}: {e:?}"))
    }

    #[test]
    fn reads_and_writes_the_canonical_form() {
        for (text, canonical) in [
            ("ctrl+shift+l", "Ctrl+Shift+L"),
            ("Shift+Ctrl+L", "Ctrl+Shift+L"),
            ("Cmd+K", "Ctrl+K"),
            ("G,I", "G,I"),
            ("g, i", "G,I"),
            ("Ctrl+,", "Ctrl+,"),
            ("Ctrl++", "Ctrl++"),
            ("+", "+"),
            (",", ","),
            ("G,,", "G,,"),
            ("Ctrl++,G", "Ctrl++,G"),
            ("+,G", "+,G"),
            ("Ctrl+,,G", "Ctrl+,,G"),
            ("Escape", "Esc"),
            ("ctrl+enter", "Ctrl+Return"),
            ("Delete", "Del"),
            ("Page Down", "PgDown"),
            ("F6", "F6"),
            ("Shift+F10", "Shift+F10"),
            ("#", "#"),
            ("Meta+Alt+Q", "Alt+Meta+Q"),
        ] {
            assert_eq!(seq(text).to_string(), canonical, "{text}");
            assert_eq!(
                seq(canonical).to_string(),
                canonical,
                "{canonical} reads back"
            );
        }
    }

    #[test]
    fn writes_the_design_hint() {
        assert_eq!(seq("Ctrl+Shift+L").hint(), "Ctrl Shift L");
        assert_eq!(seq("G,I").hint(), "G I");
        assert_eq!(seq("Ctrl+Return").hint(), "Ctrl Enter");
        assert_eq!(seq("Del").hint(), "Delete");
        assert_eq!(seq("PgUp").hint(), "Page Up");
        assert_eq!(seq("Ctrl+,").hint(), "Ctrl ,");
    }

    #[test]
    fn refuses_what_is_no_key() {
        for (text, error) in [
            ("", ParseError::Empty),
            ("   ", ParseError::Empty),
            ("Ctrl+", ParseError::NoKey),
            ("Ctrl", ParseError::NoKey),
            ("Ctrl+Shift", ParseError::NoKey),
            ("Hyper+K", ParseError::UnknownModifier),
            ("Ctrl++K", ParseError::UnknownModifier),
            ("Ctrl+Foo", ParseError::UnknownKey),
            ("F0", ParseError::UnknownKey),
            ("F36", ParseError::UnknownKey),
            ("F06", ParseError::UnknownKey),
            ("é", ParseError::UnknownKey),
            ("A,B,C,D,E", ParseError::TooManyChords),
        ] {
            assert_eq!(Sequence::parse(text), Err(error), "{text:?}");
        }
        assert_eq!(
            Sequence::parse(&"Ctrl+".repeat(40)),
            Err(ParseError::TooLong)
        );
    }

    #[test]
    fn a_shifted_symbol_is_its_key_with_shift() {
        assert!(seq("?").same_press(&seq("Shift+/")));
        assert!(seq("Ctrl+Shift+7").same_press(&seq("Ctrl+Shift+&")));
        assert!(seq("Ctrl++").same_press(&seq("Ctrl+Shift+=")));
        assert!(!seq("Ctrl++").same_press(&seq("Ctrl+=")));
        assert!(!seq("A").same_press(&seq("Shift+A")));
    }

    #[test]
    fn a_prefix_is_a_shorter_start() {
        assert!(seq("G").is_prefix_of(&seq("G,I")));
        assert!(!seq("G,I").is_prefix_of(&seq("G,I")));
        assert!(!seq("G,I").is_prefix_of(&seq("G")));
        assert!(!seq("H").is_prefix_of(&seq("G,I")));
    }

    #[test]
    fn gives_qt_every_spelling_of_enter() {
        assert_eq!(
            seq("Ctrl+Enter").qt_sequences(),
            ["Ctrl+Return", "Ctrl+Enter"]
        );
        assert_eq!(seq("G,I").qt_sequences(), ["G, I"]);
        assert_eq!(seq("Enter,Enter").qt_sequences().len(), 4);
    }

    #[test]
    fn reads_qt_key_events() {
        const CTRL: i32 = 0x0400_0000;
        const SHIFT: i32 = 0x0200_0000;
        let chord = |code, mods| Sequence::single(Chord::from_qt(code, mods).unwrap());
        assert!(chord(0x41, CTRL).same_press(&seq("Ctrl+A")));
        assert!(chord(0x61, 0).same_press(&seq("A")));
        assert!(chord(0x26, CTRL | SHIFT).same_press(&seq("Ctrl+Shift+7")));
        assert!(chord(0x3f, SHIFT).same_press(&seq("?")));
        assert!(chord(0x0100_0005, CTRL).same_press(&seq("Ctrl+Enter")));
        assert!(chord(0x0100_0002, 0).same_press(&seq("Shift+Tab")));
        assert!(chord(0x0100_0035, SHIFT).same_press(&seq("Shift+F6")));
        // A bare modifier press and an unknown key are no chord.
        assert_eq!(Chord::from_qt(0x0100_0021, CTRL), None);
        assert_eq!(Chord::from_qt(0xe9, 0), None);
    }
}
