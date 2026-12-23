//! Brings a Hyperbox file in: what the page shows of it before the person chooses, and the
//! import. Accounts and settings come in at once; events and mail go to [`super::restore`].

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use hyperbox_core::contract::model::Account;
use hyperbox_migrate::file::{AccountRow, Archive, OpenError, Part, SignIn};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::restore::{Store, takes_mail};
use super::{Failed, Progress, Remap, Stop, Tell, accounts, blocking, settings};
use crate::platform::disk;
use crate::service::{Joined, Service};
use crate::themes;

/// An open file.
#[derive(Clone)]
pub struct Opened {
    archive: Arc<Mutex<Archive>>,
    rows: Arc<Vec<AccountRow>>,
    sign_ins: Arc<Vec<SignIn>>,
}

/// What the person takes from the file.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Take {
    pub accounts: bool,
    pub sign_ins: bool,
    pub settings: bool,
    pub events: bool,
    pub mail: bool,
}

/// What came in.
#[derive(Debug, Default)]
pub struct Done {
    pub added: usize,
    /// The name of the first new account here.
    pub name: String,
    /// New accounts that ask for a sign-in.
    pub ask_sign_in: usize,
    /// The addresses of accounts that did not come in, with the reason.
    pub failed: Vec<(String, String)>,
    /// The settings that QML writes: "category/key" and the value.
    pub settings: Vec<(String, Value)>,
    /// Words for the dictionary.
    pub words: Vec<String>,
    /// The booking key that came in: the booking page starts with it.
    pub booking: Option<String>,
    /// Messages that cannot go back: nothing tells them apart, or their service takes none.
    pub mail_left_out: u64,
    /// Events or mail wait for [`super::restore`].
    pub restores: bool,
}

impl Done {
    pub fn json(&self) -> Value {
        let settings: Map<String, Value> = self.settings.iter().cloned().collect();
        json!({
            "added": self.added,
            "name": self.name,
            "askSignIn": self.ask_sign_in,
            "failed": self.failed.iter().map(|(a, _)| a).collect::<Vec<_>>(),
            "why": self.failed.first().map_or("", |(_, why)| why),
            "settings": settings,
            "words": self.words,
            "mailLeftOut": self.mail_left_out,
            "restores": self.restores,
        })
    }
}

/// The page for an error of [`Opened::open`].
pub fn open_error(e: &OpenError) -> &'static str {
    match e {
        OpenError::Locked => "locked",
        OpenError::WrongPassword => "wrong",
        OpenError::Newer => "newer",
        OpenError::NoRoom => "full",
        OpenError::Damaged => "damaged",
        OpenError::Io(_) => "unreadable",
    }
}

impl Opened {
    /// Opens and checks the whole file. Blocks.
    pub fn open(
        path: &Path,
        password: Option<&str>,
        working: &Path,
    ) -> std::result::Result<Self, OpenError> {
        let archive = Archive::open(path, password, working)?;
        let rows = archive.accounts()?;
        let sign_ins = archive.sign_ins()?;
        Ok(Self {
            archive: Arc::new(Mutex::new(archive)),
            rows: Arc::new(rows),
            sign_ins: Arc::new(sign_ins),
        })
    }

    /// What is in the file, next to the accounts `here`.
    pub fn plan(&self, here: &[Account]) -> hyperbox_migrate::file::Result<Value> {
        let archive = self.archive.lock().unwrap();
        let has = |part| archive.about().parts.contains(&part);
        let usable = || self.rows.iter().filter(|r| accounts::usable(r));
        let known = usable()
            .filter(|r| accounts::here(r, here).is_some())
            .count();
        let (mut mail, mut events) = (0, 0);
        for row in self.rows.iter() {
            mail += archive.mail_size(row.key)?.0;
            events += archive.event_count(row.key)?;
        }
        Ok(json!({
            "exportedAt": archive.about().exported_at,
            "parts": {
                "accounts": has(Part::Accounts) && usable().next().is_some(),
                "signIns": !self.sign_ins.is_empty(),
                "settings": has(Part::Settings),
                "events": events > 0,
                "mail": mail > 0,
            },
            "accounts": usable().count(),
            "known": known,
            "events": events,
            "mail": mail,
        }))
    }
}

/// Takes `take` from the file. `here` holds the settings now, by "category/key"; `waiting` is
/// the restore store. The accounts here are matched, never doubled or changed.
pub async fn apply(
    service: &Service,
    opened: &Opened,
    take: Take,
    here: Map<String, Value>,
    waiting: PathBuf,
    tell: &Tell,
    stop: &Stop,
) -> Result<Done, Failed> {
    let mut done = Done::default();
    if take.mail {
        // Before the first change: the messages wait on this disk.
        let (archive, rows, path) = (opened.archive.clone(), opened.rows.clone(), waiting.clone());
        blocking(move || check_room(&archive.lock().unwrap(), &rows, &path)).await?;
    }
    let none = Vec::new();
    let sign_ins = if take.sign_ins {
        &*opened.sign_ins
    } else {
        &none
    };
    let mut remap = Remap::new();
    let total = opened.rows.len() as u64;
    for (at, row) in opened.rows.iter().enumerate() {
        if stop.is_stopped() {
            return Err(Failed::Stopped);
        }
        tell(Progress::new("accounts", &row.name, at as u64, total));
        if !take.accounts {
            if let Some(account) = accounts::here(row, &service.accounts()) {
                remap.insert(row.key, account.id);
            }
            continue;
        }
        match service.join_account(row, sign_ins).await {
            Ok(joined) => {
                remap.insert(row.key, joined.id());
                if let Joined::Added(id) = joined {
                    if done.added == 0 {
                        done.name = service.account(id).map_or_else(String::new, |a| a.name);
                    }
                    done.added += 1;
                    let signed_in = (sign_ins.iter())
                        .any(|s| s.holder == hyperbox_migrate::file::Holder::Account(row.key));
                    done.ask_sign_in += usize::from(!signed_in);
                }
            }
            Err(e) => {
                log::warn!("an account of the file did not come in: {e}");
                done.failed.push((row.address.clone(), e.to_string()));
            }
        }
    }
    if take.sign_ins {
        match service.join_booking(sign_ins).await {
            Ok(came) => done.booking = came,
            Err(e) => log::warn!("the booking key of the file did not come in: {e}"),
        }
    }
    if stop.is_stopped() {
        return Err(Failed::Stopped);
    }
    if take.settings {
        tell(Progress::new("settings", "", 0, 0));
        let (archive, map, all) = (opened.archive.clone(), remap.clone(), service.accounts());
        (done.settings, done.words) = blocking(move || {
            let archive = archive.lock().unwrap();
            let file = archive.settings()?;
            let themes = join_themes(&archive.themes()?);
            let words = (file.iter())
                .find(|(name, _)| name == settings::WORDS)
                .map(|(_, v)| settings::words(v))
                .unwrap_or_default();
            let writes = settings::merged(&file, &here, &map, &all, &themes);
            Ok::<_, hyperbox_migrate::file::Error>((writes, words))
        })
        .await?;
    }
    if take.events || take.mail {
        tell(Progress::new("copy", "", 0, 0));
        let all = service.accounts();
        let takes = |key: &i64| {
            let id = remap.get(key);
            all.iter().any(|a| Some(&a.id) == id && takes_mail(a))
        };
        let keys = || opened.rows.iter().map(|r| r.key);
        let mail: HashSet<i64> = keys().filter(|k| take.mail && takes(k)).collect();
        let events: HashSet<i64> = keys().filter(|_| take.events).collect();
        let refused: Vec<i64> = keys().filter(|k| take.mail && !takes(k)).collect();
        let (archive, map, stop) = (opened.archive.clone(), remap.clone(), stop.clone());
        (done.mail_left_out, done.restores) = blocking(move || {
            let archive = archive.lock().unwrap();
            let mut store = Store::open(&waiting)?;
            let mut left_out =
                store.take(&archive, &map, &mail, &events, &|| !stop.is_stopped())?;
            for key in refused {
                left_out += archive.mail_size(key)?.0;
            }
            Ok::<_, Failed>((left_out, !store.waiting()?.is_empty()))
        })
        .await?;
    }
    Ok(done)
}

fn check_room(archive: &Archive, rows: &[AccountRow], path: &Path) -> Result<(), Failed> {
    let mut needs = 0;
    for row in rows {
        needs += archive.mail_size(row.key)?.1;
    }
    match disk::free_space(path) {
        Some(free) if free < needs => Err(Failed::NoRoom { needs, free }),
        _ => Ok(()),
    }
}

/// Saves the themes that are not here, and gives each theme of the file its id here. A theme
/// here is never written over: another one with its id gets a new id.
fn join_themes(list: &[(String, String)]) -> HashMap<String, String> {
    let mine: Vec<(String, String)> = (themes::summaries().iter())
        .filter_map(|t| t["id"].as_str().filter(|id| id.starts_with("custom:")))
        .filter_map(|id| Some((id.to_owned(), plain(&themes::custom_text(id).ok()?)?)))
        .collect();
    let mut ids = HashMap::new();
    for (id, text) in list {
        let Ok(theme) = themes::read_text(text) else {
            continue;
        };
        let same = Some(theme.to_json());
        let known = mine.iter().find(|(_, t)| Some(t) == same.as_ref());
        let here = match known {
            Some((here, _)) => Ok(here.clone()),
            None => themes::save_custom(None, &theme),
        };
        match here {
            Ok(here) => {
                ids.insert(id.clone(), here);
            }
            Err(_) => log::warn!("a theme of the file was not saved"),
        }
    }
    ids
}

/// A theme file in one form, so that two files with one theme are equal.
fn plain(text: &str) -> Option<String> {
    themes::read_text(text).ok().map(|t| t.to_json())
}
