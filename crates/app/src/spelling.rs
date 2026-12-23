//! `Spelling` (QML singleton): spell check for the composer (Hyperbox.Ui `SpellCheck`). One
//! worker thread owns the dictionary: it reads the installed dictionaries and loads the chosen
//! one on the first check, so a session that never writes a message loads nothing, and the GUI
//! thread never waits for a check, a suggestion or a file.

#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        type QString = cxx_qt_lib::QString;
    }

    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[qml_singleton]
        // The codes of the dictionaries, as JSON `["de_DE", "en_US"]`: `[]` until the first check
        // has read them.
        #[qproperty(QString, languages, READ, NOTIFY)]
        // The person's choice: a code, "off", or "" for the system's language.
        #[qproperty(QString, choice, READ, WRITE = set_choice, NOTIFY)]
        // The language that checks now: a code, or "" while spell check is off or not loaded.
        #[qproperty(QString, language, READ, NOTIFY)]
        type Spelling = super::SpellingRust;

        #[cxx_name = "setChoice"]
        fn set_choice(self: Pin<&mut Spelling>, choice: QString);

        /// Checks `text` (a TextEdit's `getText`) on the worker, except the words of `ignored`
        /// (JSON `["word"]`). Returns the request's number for `checked`.
        #[qinvokable]
        fn check(self: Pin<&mut Spelling>, text: &QString, ignored: &QString) -> i32;
        /// The misspelled words of request `request`: JSON `[[start, end, "word"]]`, in UTF-16
        /// positions of the text.
        #[qsignal]
        fn checked(self: Pin<&mut Spelling>, request: i32, misses: QString);

        /// Up to five corrections for `word`, on the worker. Returns the request's number.
        #[qinvokable]
        fn suggest(self: Pin<&mut Spelling>, word: &QString) -> i32;
        /// The corrections of request `request`: JSON `["word"]`, the likeliest first.
        #[qsignal]
        fn suggested(self: Pin<&mut Spelling>, request: i32, words: QString);

        /// Adds `word` to the person's word list, for every language.
        #[qinvokable]
        #[cxx_name = "addWord"]
        fn add_word(self: Pin<&mut Spelling>, word: &QString);

        /// The language or the word list changed: every draft is checked again.
        #[qsignal]
        #[cxx_name = "wordsChanged"]
        fn words_changed(self: Pin<&mut Spelling>);
    }

    impl cxx_qt::Threading for Spelling {}
}

use std::collections::HashSet;
use std::pin::Pin;
use std::sync::mpsc;

use cxx_qt::{CxxQtThread, CxxQtType, Threading};
use cxx_qt_lib::QString;
use hyperbox_spell::{Checker, Dictionary, PersonalWords, dictionaries};

/// Most corrections a misspelled word's menu shows.
const SUGGESTIONS: usize = 5;

pub struct SpellingRust {
    languages: QString,
    choice: QString,
    language: QString,
    next_request: i32,
    worker: Option<mpsc::Sender<Job>>,
}

impl Default for SpellingRust {
    fn default() -> Self {
        Self {
            languages: QString::from("[]"),
            choice: QString::default(),
            language: QString::default(),
            next_request: 0,
            worker: None,
        }
    }
}

enum Job {
    Choose(String),
    Check {
        request: i32,
        text: String,
        ignored: HashSet<String>,
    },
    Suggest {
        request: i32,
        word: String,
    },
    Add(String),
}

impl qobject::Spelling {
    fn set_choice(mut self: Pin<&mut Self>, choice: QString) {
        if choice == self.choice {
            return;
        }
        let job = Job::Choose(choice.to_string());
        self.as_mut().rust_mut().choice = choice;
        self.as_mut().choice_changed();
        // Before the first check there is no worker: it starts with the choice.
        if self.worker.is_some() {
            self.send(job);
        }
    }

    fn check(self: Pin<&mut Self>, text: &QString, ignored: &QString) -> i32 {
        let ignored = serde_json::from_str::<Vec<String>>(&ignored.to_string())
            .unwrap_or_default()
            .into_iter()
            .collect();
        let text = text.to_string();
        self.request(|request| Job::Check {
            request,
            text,
            ignored,
        })
    }

    fn suggest(self: Pin<&mut Self>, word: &QString) -> i32 {
        let word = word.to_string();
        self.request(|request| Job::Suggest { request, word })
    }

    fn add_word(self: Pin<&mut Self>, word: &QString) {
        self.send(Job::Add(word.to_string()));
    }

    fn request(mut self: Pin<&mut Self>, job: impl FnOnce(i32) -> Job) -> i32 {
        let request = {
            let mut rust = self.as_mut().rust_mut();
            rust.next_request = rust.next_request.wrapping_add(1);
            rust.next_request
        };
        self.send(job(request));
        request
    }

    fn send(mut self: Pin<&mut Self>, job: Job) {
        if self.worker.is_none() {
            let (tx, rx) = mpsc::channel();
            let worker = Worker::new(self.choice.to_string(), self.qt_thread());
            std::thread::Builder::new()
                .name("spelling".into())
                .spawn(move || worker.run(rx))
                .expect("the spelling thread starts");
            self.as_mut().rust_mut().worker = Some(tx);
        }
        if let Some(worker) = &self.worker {
            // The worker only ends with the object.
            let _ = worker.send(job);
        }
    }

    fn publish(mut self: Pin<&mut Self>, languages: String, language: String) {
        let languages = QString::from(languages.as_str());
        if languages != self.languages {
            self.as_mut().rust_mut().languages = languages;
            self.as_mut().languages_changed();
        }
        let language = QString::from(language.as_str());
        if language != self.language {
            self.as_mut().rust_mut().language = language;
            self.as_mut().language_changed();
        }
        self.words_changed();
    }
}

/// The worker's state: the dictionaries, the loaded one and the person's words.
struct Worker {
    qt: CxxQtThread<qobject::Spelling>,
    choice: String,
    installed: Vec<Dictionary>,
    checker: Option<Checker>,
    language: String,
    personal: PersonalWords,
}

/// The person's own words, in the profile's folder.
pub(crate) fn personal_words() -> PersonalWords {
    PersonalWords::new(hyperbox_core::profile::home().join("spelling-words.txt"))
}

impl Worker {
    fn new(choice: String, qt: CxxQtThread<qobject::Spelling>) -> Self {
        Self {
            qt,
            choice,
            installed: Vec::new(),
            checker: None,
            language: String::new(),
            personal: personal_words(),
        }
    }

    fn run(mut self, jobs: mpsc::Receiver<Job>) {
        self.installed = dictionaries::installed(&dictionaries::search_dirs());
        self.load();
        while let Ok(job) = jobs.recv() {
            let sent = match job {
                Job::Choose(choice) => {
                    self.choice = choice;
                    self.load();
                    Ok(())
                }
                Job::Check {
                    request,
                    text,
                    ignored,
                } => {
                    let misses = self
                        .checker
                        .as_mut()
                        .map_or_else(Vec::new, |checker| checker.misspelled(&text, &ignored));
                    let json = serde_json::to_string(
                        &misses
                            .iter()
                            .map(|m| (m.start, m.end, m.word.as_str()))
                            .collect::<Vec<_>>(),
                    )
                    .unwrap_or_else(|_| "[]".into());
                    self.qt.queue(move |spelling| {
                        spelling.checked(request, QString::from(json.as_str()))
                    })
                }
                Job::Suggest { request, word } => {
                    let words = self
                        .checker
                        .as_ref()
                        .map_or_else(Vec::new, |c| c.suggest(&word, SUGGESTIONS));
                    let json = serde_json::to_string(&words).unwrap_or_else(|_| "[]".into());
                    self.qt.queue(move |spelling| {
                        spelling.suggested(request, QString::from(json.as_str()))
                    })
                }
                Job::Add(word) => {
                    if let Err(e) = self.personal.add(&word) {
                        log::warn!("Spelling: the word list cannot be written: {e}");
                    }
                    if let Some(checker) = &mut self.checker {
                        checker.add_word(&word);
                    }
                    self.qt.queue(|spelling| spelling.words_changed())
                }
            };
            if sent.is_err() {
                // The object is gone.
                return;
            }
        }
    }

    /// Loads the dictionary of the choice (when it is another one) and tells the object.
    fn load(&mut self) {
        let codes: Vec<String> = self.installed.iter().map(|d| d.code.clone()).collect();
        let wanted = dictionaries::chosen_language(
            &self.choice,
            dictionaries::system_locale().as_deref(),
            &codes,
        );
        if wanted.as_deref() != Some(self.language.as_str()) || self.checker.is_none() {
            self.checker = None;
            self.language.clear();
            if let Some(dictionary) = wanted
                .as_ref()
                .and_then(|code| self.installed.iter().find(|d| &d.code == code))
            {
                match dictionary.load() {
                    Ok(mut checker) => {
                        for word in self.personal.load() {
                            checker.add_word(&word);
                        }
                        self.checker = Some(checker);
                        self.language = dictionary.code.clone();
                    }
                    Err(e) => log::warn!("Spelling: {} does not load: {e}", dictionary.code),
                }
            }
        }
        let languages = serde_json::to_string(&codes).unwrap_or_else(|_| "[]".into());
        let language = self.language.clone();
        let _ = self
            .qt
            .queue(move |spelling| spelling.publish(languages, language));
    }
}
