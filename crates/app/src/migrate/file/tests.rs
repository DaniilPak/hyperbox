//! The whole way: out of one Hyperbox and into others. The rule: what is there is never doubled,
//! changed or removed.

use std::path::Path;
use std::sync::Arc;

use hyperbox_auth::MemorySecrets;
use hyperbox_core::contract::model::{Account, AccountId};
use hyperbox_migrate::file::{Holder, Part, SignIn};
use serde_json::{Map, Value, json};

use super::export::{Wanted, export};
use super::import::{Done, Opened, Take, apply};
use super::*;
use crate::service::Service;
use crate::service::tests::{imap_account, real_service};

const ALL: Take = Take {
    accounts: true,
    sign_ins: true,
    settings: true,
};

fn hyperbox(dir: &Path, accounts: &[&str]) -> Service {
    let service = real_service(dir, Arc::new(MemorySecrets::new()));
    for (at, address) in accounts.iter().enumerate() {
        let account = Account {
            id: AccountId(at as i64 + 1),
            address: (*address).into(),
            name: (*address).into(),
            ..imap_account()
        };
        let row = accounts::row(&account, true);
        let sign_in = SignIn {
            holder: Holder::Account(row.key),
            kind: "password".into(),
            secret: format!("{address} at {}", dir.display()),
        };
        service.block_on(async { service.join_account(&row, &[sign_in]).await.unwrap() });
    }
    service
}

fn file_of(service: &Service, dir: &Path, parts: &[Part]) -> Opened {
    let target = dir.join("my.hyperbox");
    let wanted = Wanted {
        parts: parts.to_vec(),
        password: Some("p".into()),
        target: target.clone(),
    };
    let values = vec![("appearance/mode".to_owned(), json!("dark"))];
    let working = dir.join("working");
    service
        .block_on(export(service, wanted, values, working, 5, Stop::default()))
        .unwrap();
    Opened::open(&target, Some("p"), &dir.join("open")).unwrap()
}

fn take(service: &Service, opened: &Opened, take: Take, here: &Map<String, Value>) -> Done {
    let stop = Stop::default();
    service
        .block_on(apply(service, opened, take, here.clone(), &stop))
        .unwrap()
}

fn sign_ins(service: &Service) -> Vec<String> {
    let ids: Vec<AccountId> = service.accounts().iter().map(|a| a.id).collect();
    let all = service.block_on(service.sign_ins(&ids)).unwrap();
    all.into_iter().map(|s| s.secret).collect()
}

#[test]
fn a_file_joins_a_hyperbox_with_accounts_and_the_second_time_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let [old, new] = ["old", "new"].map(|n| dir.path().join(n));
    let from = hyperbox(&old, &["ana@example.com", "zoe@example.com"]);
    let opened = file_of(
        &from,
        dir.path(),
        &[Part::Accounts, Part::SignIns, Part::Settings],
    );

    let to = hyperbox(&new, &["zoe@example.com"]);
    let (mine, my_sign_ins) = (to.accounts(), sign_ins(&to));
    let plan = opened.plan(&mine).unwrap();
    assert_eq!((&plan["accounts"], &plan["known"]), (&json!(2), &json!(1)));

    let mut here = Map::new();
    here.insert("appearance/mode".into(), json!("light"));
    let done = take(&to, &opened, ALL, &here);
    assert_eq!(
        (done.added, done.name.as_str(), done.ask_sign_in),
        (1, "ana@example.com", 0)
    );
    assert_eq!(done.settings, [("appearance/mode".into(), json!("dark"))]);
    here.extend(done.settings);
    let after = (to.accounts(), sign_ins(&to));
    assert_eq!(after.0.len(), 2);
    assert!(mine.iter().all(|a| after.0.contains(a)));
    assert!(my_sign_ins.iter().all(|s| after.1.contains(s)));

    let done = take(&to, &opened, ALL, &here);
    assert_eq!((done.added, done.failed.len()), (0, 0));
    assert_eq!(done.settings, []);
    assert_eq!((to.accounts(), sign_ins(&to)), after);
    for service in [from, to] {
        service.block_on(service.engine.shutdown());
    }
}

#[test]
fn only_the_chosen_parts_go_out_and_come_in() {
    let dir = tempfile::tempdir().unwrap();
    let [old, new] = ["old", "new"].map(|n| dir.path().join(n));
    let from = hyperbox(&old, &["ana@example.com"]);
    let to = hyperbox(&new, &[]);

    let settings = file_of(&from, dir.path(), &[Part::Settings]);
    let plan = settings.plan(&[]).unwrap();
    assert_eq!(plan["accounts"], 0);
    assert_eq!(
        plan["parts"],
        json!({ "accounts": false, "signIns": false, "settings": true })
    );

    let accounts = file_of(&from, dir.path(), &[Part::Accounts]);
    let none = take(&to, &accounts, Take::default(), &Map::new());
    assert_eq!((none.added, to.accounts().len()), (0, 0));
    let done = take(&to, &accounts, ALL, &Map::new());
    assert_eq!((done.added, done.ask_sign_in), (1, 1));
    assert_eq!(done.settings, []);
    for service in [from, to] {
        service.block_on(service.engine.shutdown());
    }
}
