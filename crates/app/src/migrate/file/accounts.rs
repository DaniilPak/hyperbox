//! An account as a row of a Hyperbox file, and a row as an account here. The accounts that are
//! here win: a file adds what is missing, and changes nothing the person has.

use hyperbox_auth::SecretKind;
use hyperbox_backends::{CERTIFICATE, SyncWindow};
use hyperbox_core::contract::model::{Account, AccountId, ProfileId};
use hyperbox_migrate::file::AccountRow;
use serde_json::{Map, Value, json};

use crate::compose::{sender, valid_address};
use crate::migrate::accounts::kept_label;
use crate::service::bridge::VALID_FROM;
use crate::{account_icons, mailbox};

/// The account choices that move, by their name in `Account::settings`.
const SYNC_DAYS: &str = "sync_days";
const UNIFIED: &str = "unified";
const ARCHIVE: &str = "archive_folder";
/// The client that this computer registered for its sign-in (Fastmail): the sign-in works only
/// with it.
const CLIENT: &str = "oauth_client";

/// `account` as it goes in a file. What belongs to this computer stays out: the certificate of
/// a mail server that runs on it (Proton Bridge), and without `sign_ins` the client its sign-in
/// belongs to.
pub fn row(account: &Account, sign_ins: bool) -> AccountRow {
    let mut mail = account.mail.clone();
    let mut submit = account.submit.clone();
    let mut calendar = account.calendar.clone();
    let mut discovered = vec![&mut mail.discovered, &mut submit.discovered];
    discovered.extend(calendar.as_mut().map(|c| &mut c.discovered));
    for facts in discovered {
        local_facts(facts, sign_ins);
    }
    let setting = |name: &str| account.settings.get(name).filter(|v| !v.is_null()).cloned();
    let choices = [SYNC_DAYS, UNIFIED, ARCHIVE]
        .into_iter()
        .filter_map(|name| Some((name.to_owned(), setting(name)?)))
        .collect();
    AccountRow {
        key: account.id.0,
        address: account.address.clone(),
        name: account.name.clone(),
        tone: account.tone,
        profile: account.profile,
        sender_name: sender::sender_name(account),
        identities: account.identities.clone(),
        mail,
        submit,
        calendar,
        semantics: account.semantics.clone(),
        signatures: setting(sender::SIGNATURES),
        icon: account.settings["icon"]["name"]
            .as_str()
            .map(|name| json!({ "name": name })),
        choices,
    }
}

fn local_facts(facts: &mut Value, sign_ins: bool) {
    if let Some(facts) = facts.as_object_mut() {
        facts.remove(CERTIFICATE);
        facts.remove(VALID_FROM);
        if !sign_ins {
            facts.remove(CLIENT);
        }
    }
}

/// The account here that `row` is: the one with its address, as the account's own address or
/// as one it also sends from, in any case.
pub fn here<'a>(row: &AccountRow, accounts: &'a [Account]) -> Option<&'a Account> {
    let same = |email: &str| email.trim().eq_ignore_ascii_case(row.address.trim());
    accounts
        .iter()
        .find(|a| same(&a.address))
        .or_else(|| (accounts.iter()).find(|a| a.identities.iter().any(|i| same(&i.address.email))))
}

/// The row can become an account: its address is one.
pub fn usable(row: &AccountRow) -> bool {
    valid_address(row.address.trim())
}

/// A new account from `row`, with an id of 0. `others` are the accounts here, `tone` a color
/// that none of them has.
pub fn made(row: &AccountRow, others: &[Account], tone: u8, sign_ins: bool) -> Account {
    let address = row.address.trim().to_owned();
    let taken = |name: &str| {
        (others.iter()).any(|a| a.name.trim().to_lowercase() == name.trim().to_lowercase())
    };
    let own_color = (1..=crate::service::MARKS).contains(&row.tone)
        && others.iter().all(|a| a.tone != row.tone);
    let mut mail = row.mail.clone();
    let mut submit = row.submit.clone();
    let mut calendar = row.calendar.clone();
    local_facts(&mut mail.discovered, sign_ins);
    local_facts(&mut submit.discovered, sign_ins);
    if let Some(calendar) = &mut calendar {
        local_facts(&mut calendar.discovered, sign_ins);
    }
    let mut account = Account {
        id: AccountId(0),
        name: kept_label(&address, &row.name)
            .filter(|name| !taken(name))
            .unwrap_or_else(|| address.clone()),
        address,
        tone: if own_color { row.tone } else { tone },
        profile: row.profile,
        identities: Vec::new(),
        mail,
        submit,
        calendar,
        semantics: row.semantics.clone(),
        settings: json!({}),
    };
    for identity in &row.identities {
        // An address that is not one, or the account's own, stays out.
        let _ = sender::save_identity(
            &mut account,
            &identity.address.email,
            identity.address.name.as_deref().unwrap_or_default(),
        );
    }
    let icon = (row.icon.as_ref()).and_then(|icon| icon["name"].as_str());
    if let Some(settings) = icon.and_then(|name| account_icons::with_icon(&account.settings, name))
    {
        account.settings = settings;
    }
    choices(&mut account, &row.choices);
    fill(&mut account, row);
    account
}

/// The choices of a new account, each one valid.
fn choices(account: &mut Account, choices: &Map<String, Value>) {
    let days = choices.get(SYNC_DAYS).and_then(|v| match v {
        Value::String(text) => SyncWindow::parse(text),
        v => SyncWindow::parse(&v.as_u64()?.to_string()),
    });
    if let Some(days) = days {
        days.apply(&mut account.settings);
    }
    if choices.get(UNIFIED) == Some(&json!(false)) {
        account.settings = mailbox::with_unified(&account.settings, false);
    }
    let folder = hyperbox_core::archive::choice(&Value::Object(choices.clone()));
    if folder.is_some() {
        account.settings = hyperbox_core::archive::with_choice(&account.settings, folder.as_ref());
    }
}

/// Gives `account` the sender name and the signatures that it does not have. Says whether that
/// changed it.
pub fn fill(account: &mut Account, row: &AccountRow) -> bool {
    let mut changed = false;
    if let Some(name) = row.sender_name.as_deref().map(str::trim)
        && !name.is_empty()
        && name.chars().count() <= 200
        && sender::sender_name(account).is_none()
    {
        sender::set_sender_name(account, name);
        changed = true;
    }
    let signatures = row.signatures.as_ref().and_then(Value::as_object);
    for (email, stored) in signatures.into_iter().flatten() {
        if sender::stored_signature(account, email).is_none()
            && sender::set_stored_signature(account, email, stored.clone()).is_ok()
        {
            changed = true;
        }
    }
    changed
}

/// The sign-in of `row` fits the account here: the same service with the same kind of sign-in,
/// so a sign-in that the account has lost can come from the file.
pub fn same_service(account: &Account, row: &AccountRow) -> bool {
    account.profile == row.profile
        && account.mail.backend == row.mail.backend
        && account.mail.credential == row.mail.credential
        && account.address.trim().eq_ignore_ascii_case(row.address.trim())
        // A registered client is this computer's: another one's token does not refresh with it.
        && account.profile != ProfileId::Fastmail
}

/// The keyring's kind with this name, for a secret of an account.
pub fn secret_kind(name: &str) -> Option<SecretKind> {
    SecretKind::OF_ACCOUNT
        .into_iter()
        .find(|k| k.name() == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyperbox_core::contract::model::{Address, Identity};

    fn account(id: i64, address: &str) -> Account {
        let mut account = hyperbox_demo::demo_accounts().remove(0);
        account.id = AccountId(id);
        account.address = address.into();
        account.name = "Work".into();
        account.tone = 3;
        account.identities.clear();
        account.settings = json!({ "sync_days": "all", "sort_order": 4, "avatar": {"file": "x"} });
        account
    }

    #[test]
    fn a_row_leaves_out_what_belongs_to_this_computer() {
        let mut a = account(5, "ana@example.com");
        a.mail.discovered =
            json!({ CERTIFICATE: "ab", VALID_FROM: "2026-01-01", CLIENT: {}, "quota": 1 });
        let without = row(&a, false);
        assert_eq!(without.mail.discovered, json!({ "quota": 1 }));
        assert!(row(&a, true).mail.discovered[CLIENT].is_object());
        assert_eq!(
            Value::Object(without.choices),
            json!({ "sync_days": "all" }),
            "the order and the photo stay"
        );
    }

    #[test]
    fn an_account_comes_back_as_it_was() {
        let mut a = account(5, "ana@example.com");
        a.identities.push(Identity {
            address: Address {
                name: Some("Help".into()),
                email: "help@example.com".into(),
            },
        });
        a.settings["unified"] = json!(false);
        a.settings = account_icons::with_icon(&a.settings, "house").unwrap();
        sender::set_sender_name(&mut a, "Ana");
        let html = json!({ "html": "<p>Ana</p>", "forNew": true });
        sender::set_stored_signature(&mut a, "help@example.com", html).unwrap();
        let made = made(&row(&a, false), &[], 1, false);
        for lost in ["sort_order", "avatar"] {
            a.settings.as_object_mut().unwrap().remove(lost);
        }
        a.id = AccountId(0);
        assert_eq!(made, a);
    }

    #[test]
    fn an_account_here_is_found_by_any_of_its_addresses() {
        let mut a = account(5, "Ana@Example.com");
        a.identities.push(Identity {
            address: Address {
                name: None,
                email: "help@example.com".into(),
            },
        });
        let list = [account(4, "other@example.com"), a];
        for address in [" ana@example.com", "HELP@example.com "] {
            let found = here(&row(&account(1, address), false), &list);
            assert_eq!(found.unwrap().id, AccountId(5), "{address}");
        }
        assert!(here(&row(&account(1, "new@example.com"), false), &list).is_none());
    }

    #[test]
    fn a_new_account_takes_no_name_and_color_of_another_one() {
        let others = [account(4, "other@example.com")];
        let made = made(
            &row(&account(1, "ana@example.com"), false),
            &others,
            7,
            false,
        );
        assert_eq!((made.name.as_str(), made.tone), ("ana@example.com", 7));
    }

    #[test]
    fn what_the_person_set_here_stays() {
        let mut here = account(5, "ana@example.com");
        let mut there = here.clone();
        sender::set_sender_name(&mut here, "Ana here");
        sender::set_sender_name(&mut there, "Ana there");
        let html = |t: &str| json!({ "html": t, "forNew": true });
        sender::set_stored_signature(&mut there, "ana@example.com", html("<p>There</p>")).unwrap();
        let row = row(&there, false);
        assert!(fill(&mut here, &row), "the signature was missing");
        assert_eq!(sender::sender_name(&here).as_deref(), Some("Ana here"));
        let before = here.clone();
        assert!(!fill(&mut here, &row), "a second time changes nothing");
        assert_eq!(here, before);
    }

    #[test]
    fn a_file_that_anyone_made_gives_no_bad_choices() {
        let mut row = row(&account(1, "ana@example.com"), false);
        row.icon = Some(json!({ "name": "../../x", "path": "M0 0" }));
        row.tone = 200;
        row.choices = json!({ "sync_days": -4, "unified": "no", "archive_folder": 3, "x": 1 })
            .as_object()
            .unwrap()
            .clone();
        row.signatures = Some(json!({ "eve@example.com": {"html": "x"}, "ana@example.com": 7 }));
        let made = made(&row, &[], 1, false);
        assert_eq!((made.tone, &made.settings), (1, &json!({})));
        row.address = "not an address".into();
        assert!(!usable(&row));
    }
}
