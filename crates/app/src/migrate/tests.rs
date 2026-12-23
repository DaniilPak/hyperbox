//! The JSON of `Migrate.scanned`: each kind of account, POP, `needs_check`, `added`, and the
//! `found` that `AddAccount.fill()` takes, the same as `AccountSetup.found` gives.

use std::path::Path;

use hyperbox_core::contract::model::{Account, Address, Identity, Security};
use hyperbox_migrate::{AccountKind, FoundAccount, Platform, Roots, Server, SignIn};
use hyperbox_providers::discovery;
use serde_json::{Value, json};

use super::accounts::{account_json, added, apps_json, kept_names, setup_found};
use crate::account_setup::found_json;

fn server(host: &str, port: u16, security: Option<Security>, user: &str) -> Server {
    Server {
        host: host.into(),
        port,
        security,
        user: user.into(),
    }
}

fn found(address: &str, kind: AccountKind) -> FoundAccount {
    FoundAccount {
        address: address.into(),
        display_name: Some("Ana Lima".into()),
        label: "Work".into(),
        kind,
        sign_in: SignIn::Password,
        other_addresses: Vec::new(),
    }
}

fn imap(address: &str, host: &str, security: Option<Security>) -> FoundAccount {
    found(
        address,
        AccountKind::Imap {
            imap: server(host, 993, security, address),
            smtp: Some(server(
                &host.replace("imap", "smtp"),
                587,
                Some(Security::StartTls),
                address,
            )),
        },
    )
}

/// What `AccountSetup.find` answers in the demo for a typed address: a profile by domain.
fn typed(address: &str) -> Value {
    found_json(address, discovery::by_profile(address).ok())
}

#[test]
fn an_imap_account_keeps_the_other_apps_servers() {
    let json = account_json(
        &imap("ana@example.com", "imap.example.com", Some(Security::Tls)),
        &[],
    );
    assert_eq!(
        (&json["kind"], &json["sign_in"], &json["needs_check"]),
        (&json!("imap"), &json!("password"), &json!(false))
    );
    assert_eq!(
        (&json["address"], &json["name"], &json["label"]),
        (
            &json!("ana@example.com"),
            &json!("Ana Lima"),
            &json!("Work")
        )
    );
    let found = &json["found"];
    assert_eq!(
        found["settings"],
        json!({
            "imap": {"host": "imap.example.com", "port": 993, "security": "tls"},
            "smtp": {"host": "smtp.example.com", "port": 587, "security": "starttls"},
            "user": "ana@example.com",
            "sent_copy": true,
        })
    );
    assert_eq!(
        (&found["verified"], &found["from"], &found["source"]),
        (&json!(true), &json!("app"), &json!("autoconfig"))
    );
    assert_eq!(
        (&found["profile"], &found["known"], &found["duplicate"]),
        (&json!("generic"), &json!(""), &json!(false))
    );
    // The same keys as AccountSetup's answer for the address, so `fill()` takes it as is.
    let mut keys: Vec<_> = found.as_object().unwrap().keys().collect();
    let typed = typed("ana@example.com");
    let mut typed_keys: Vec<_> = typed.as_object().unwrap().keys().collect();
    keys.sort();
    typed_keys.sort();
    assert_eq!(keys, typed_keys);
}

#[test]
fn a_server_with_no_encryption_must_be_checked() {
    let plain = found(
        "dev@example.net",
        AccountKind::Imap {
            imap: server("mail.example.net", 143, None, "dev"),
            smtp: Some(server("mail.example.net", 25, None, "dev")),
        },
    );
    let json = account_json(&plain, &[]);
    assert_eq!(json["needs_check"], true);
    let found = &json["found"];
    assert_eq!(
        found["settings"]["imap"],
        json!({"host": "mail.example.net", "port": 993, "security": "tls"}),
        "Hyperbox has no plain-text option: TLS on its standard port"
    );
    assert_eq!(
        found["settings"]["smtp"],
        json!({"host": "mail.example.net", "port": 465, "security": "tls"})
    );
    assert_eq!(found["verified"], false);
}

#[test]
fn a_missing_smtp_server_is_a_suggestion() {
    let account = found(
        "ana@example.org",
        AccountKind::Imap {
            imap: server("imap.example.org", 993, Some(Security::Tls), ""),
            smtp: None,
        },
    );
    let found = setup_found(&account);
    assert_eq!(
        found["settings"]["smtp"],
        json!({"host": "smtp.example.org", "port": 465, "security": "tls"})
    );
    assert_eq!(found["settings"]["user"], "ana@example.org", "the address");
    assert_eq!(found["verified"], false);
}

#[test]
fn no_smtp_server_with_a_known_provider_is_not_missing() {
    let no_smtp = |address: &str, host: &str, security| {
        let kind = AccountKind::Imap {
            imap: server(host, 993, security, ""),
            smtp: None,
        };
        account_json(&found(address, kind), &[])
    };
    let check = |json: &Value| (json["needs_check"].clone(), json["check"].clone());
    let json = no_smtp("ana@fastmail.com", "imap.fastmail.com", Some(Security::Tls));
    assert_eq!(check(&json), (json!(false), json!("")));
    assert_eq!(json["found"]["verified"], true);
    // No encryption still needs the check, for that reason.
    let json = no_smtp("ana@fastmail.com", "imap.fastmail.com", None);
    assert_eq!(check(&json), (json!(true), json!("security")));
    // An unknown provider: the SMTP server is a guess.
    let json = no_smtp("ana@example.org", "imap.example.org", Some(Security::Tls));
    assert_eq!(check(&json), (json!(true), json!("missing")));
}

#[test]
fn a_proton_account_goes_through_bridge() {
    let bridge = |security| {
        let kind = AccountKind::Imap {
            imap: server("127.0.0.1", 1143, security, ""),
            smtp: Some(server("127.0.0.1", 1025, security, "")),
        };
        account_json(&found("pia@proton.me", kind), &[])
    };
    let json = bridge(Some(Security::StartTls));
    assert_eq!(
        (&json["needs_check"], &json["found"]["profile"]),
        (&json!(false), &json!("proton"))
    );
    // Bridge with no encryption in the other app: Bridge's own servers, with no check, so its
    // steps check them with its certificate.
    let json = bridge(None);
    assert_eq!(
        (&json["needs_check"], &json["check"]),
        (&json!(false), &json!(""))
    );
    assert_eq!(
        json["found"]["settings"]["imap"],
        json!({"host": "127.0.0.1", "port": 1143, "security": "starttls"})
    );
}

#[test]
fn a_pop_account_cannot_be_added() {
    let json = account_json(&found("bruno@example.org", AccountKind::Pop), &[]);
    assert_eq!(
        (&json["kind"], &json["found"]),
        (&json!("pop"), &Value::Null)
    );
}

#[test]
fn gmail_and_outlook_get_what_a_typed_address_gets() {
    for (address, kind, name) in [
        ("carla@gmail.com", AccountKind::Google, "google"),
        ("eva@outlook.com", AccountKind::Microsoft, "microsoft"),
    ] {
        let json = account_json(&found(address, kind), &[]);
        assert_eq!(json["kind"], name);
        assert_eq!(json["found"], typed(address), "{address}");
    }
    let gmail = &setup_found(&found("carla@gmail.com", AccountKind::Google));
    assert_eq!(
        (&gmail["known"], &gmail["profile"]),
        (&json!("gmail"), &json!("google"))
    );
}

#[test]
fn google_and_microsoft_on_their_own_domain() {
    let workspace = setup_found(&found("ana@example.com", AccountKind::Google));
    assert_eq!(
        (
            &workspace["known"],
            &workspace["profile"],
            &workspace["from"]
        ),
        (&json!("gmail"), &json!("google"), &json!("app"))
    );
    assert_eq!(workspace["settings"]["imap"]["host"], "imap.gmail.com");
    assert_eq!(workspace["verified"], true);
    let work = setup_found(&found("eva@example.com", AccountKind::Microsoft));
    assert_eq!(
        (&work["known"], &work["profile"]),
        (&json!("microsoft365"), &json!("microsoft"))
    );
}

#[test]
fn a_known_provider_gets_its_profile() {
    // A Fastmail address with Fastmail's servers: the same answer as the typed address.
    let fastmail = found(
        "ana@fastmail.com",
        AccountKind::Imap {
            imap: server(
                "imap.fastmail.com",
                993,
                Some(Security::Tls),
                "ana@fastmail.com",
            ),
            smtp: Some(server(
                "smtp.fastmail.com",
                465,
                Some(Security::Tls),
                "ana@fastmail.com",
            )),
        },
    );
    assert_eq!(setup_found(&fastmail), typed("ana@fastmail.com"));
    // Its own domain on Fastmail's server: Hyperbox knows the provider by the server's host.
    let custom = setup_found(&imap(
        "ana@example.org",
        "imap.fastmail.com",
        Some(Security::Tls),
    ));
    assert_eq!(
        (&custom["known"], &custom["profile"], &custom["from"]),
        (&json!("fastmail"), &json!("fastmail"), &json!("app"))
    );
    assert_eq!(custom["source"], "preset");
}

#[test]
fn added_compares_the_addresses_of_every_account_in_any_case() {
    let mut account = hyperbox_conformance::engine::imap_account();
    account.address = "Ana@Example.com".into();
    account.identities.push(Identity {
        address: Address {
            name: None,
            email: "info@example.com".into(),
        },
        hosted: None,
    });
    let accounts = [account];
    assert!(added("ana@example.COM", &accounts));
    assert!(added("INFO@example.com", &accounts), "another address");
    assert!(!added("bruno@example.com", &accounts));
    let json = account_json(
        &imap("ana@example.com", "imap.example.com", Some(Security::Tls)),
        &accounts,
    );
    assert_eq!(json["added"], true);
}

#[test]
fn the_scan_of_a_fixture_home() {
    let home = Path::new(env!("CARGO_MANIFEST_DIR")).join("../migrate/tests/fixtures/claws");
    let apps = hyperbox_migrate::scan(&Roots::under(&home, Platform::Linux));
    let json = apps_json(&apps, Some(&home), &[]);
    assert_eq!(json.as_array().unwrap().len(), 1);
    let claws = &json[0];
    assert_eq!(
        (
            &claws["app"],
            &claws["name"],
            &claws["install"],
            &claws["place"],
            &claws["profile_name"]
        ),
        (
            &json!("claws"),
            &json!("Claws Mail"),
            &json!(""),
            &json!("~/.claws-mail"),
            &json!("")
        )
    );
    let kinds: Vec<&Value> = claws["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| &a["kind"])
        .collect();
    assert_eq!(
        kinds,
        [
            &json!("imap"),
            &json!("pop"),
            &json!("google"),
            &json!("pop"),
            // The two accounts of a Claws Mail before 3.14 (no config_version).
            &json!("imap"),
            &json!("pop")
        ]
    );
}

#[test]
fn an_app_with_no_account_is_left_out() {
    let mut apps = hyperbox_migrate::scan(&Roots::under(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../migrate/tests/fixtures/claws"),
        Platform::Linux,
    ));
    apps[0].accounts.clear();
    assert_eq!(apps_json(&apps, None, &[]), json!([]));
}

#[test]
fn a_slow_scan_ends_at_its_time_limit() {
    use std::time::{Duration, Instant};
    let start = Instant::now();
    let late = super::within(Duration::from_millis(50), || {
        std::thread::sleep(Duration::from_secs(2));
        1
    });
    assert_eq!(late, None, "a scan past its limit answers nothing");
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "the answer does not wait for the scan"
    );
    assert_eq!(
        super::within(Duration::from_secs(5), || 2),
        Some(2),
        "a scan in time answers"
    );
}

#[test]
fn one_scan_runs_at_a_time() {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};
    let roots = || {
        Roots::under(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../migrate/tests/fixtures/claws"),
            Platform::Linux,
        )
    };
    // A scan that never ends: the next one waits for it up to its limit, and adds no thread.
    super::SCANNING.store(true, Ordering::SeqCst);
    let start = Instant::now();
    assert!(super::scan_within(roots(), Duration::from_millis(100)).is_empty());
    assert!(start.elapsed() >= Duration::from_millis(100));
    // When it ends, the next scan runs.
    super::SCANNING.store(false, Ordering::SeqCst);
    assert_eq!(super::scan_within(roots(), Duration::from_secs(5)).len(), 1);
    assert!(
        !super::SCANNING.load(Ordering::SeqCst),
        "a scan that ends lets the next one run"
    );
    // A scan that panics ends too: the page does not lose the card for the rest of the session.
    super::SCANNING.store(true, Ordering::SeqCst);
    let ends = super::ScanEnds;
    let panicked = super::within(Duration::from_secs(5), move || {
        let _ends = ends;
        panic!("a parser bug");
    });
    assert_eq!(panicked, None::<()>);
    assert!(
        !super::SCANNING.load(Ordering::SeqCst),
        "a scan that panics lets the next one run"
    );
}

#[test]
fn a_saved_account_keeps_the_other_apps_label_and_name() {
    let mut account = hyperbox_conformance::engine::imap_account();
    account.address = "ana@example.com".into();
    account.name = "example.com".into();
    let kept = |account: &Account, label: &str, name: &str| kept_names(account, &[], label, name);
    assert_eq!(
        kept(&account, " Work ", "Ana  Example"),
        (Some("Work".into()), Some("Ana Example".into()))
    );
    // A label that is the address, or the name the account has, changes nothing.
    assert_eq!(kept(&account, "ANA@example.com", "").0, None);
    assert_eq!(kept(&account, "example.com", "").0, None);
    // Bytes from another app's file: no control characters, nothing empty or too long.
    assert_eq!(
        kept(&account, "Wo\u{7}rk\nHome", "").0,
        Some("Wo rk Home".into())
    );
    assert_eq!(kept(&account, "\u{0}\t ", " ").0, None);
    assert_eq!(
        kept(&account, &"x".repeat(81), &"y".repeat(81)),
        (None, None)
    );
    // A sender name that is set stays.
    crate::compose::sender::set_sender_name(&mut account, "Ana");
    assert_eq!(kept(&account, "", "Ana Example").1, None);
}

/// Two accounts never share a name. Two accounts on one domain both got the domain as their
/// name when the other app's label was the address, and could not be told apart; one whose
/// label another account has would look the same. The account then takes its address.
#[test]
fn an_imported_account_takes_no_name_that_another_has() {
    let mut bob = hyperbox_conformance::engine::imap_account();
    bob.address = "bob@example.org".into();
    bob.name = "example.org".into();
    let taken = ["Example.org ".to_owned(), "Work".to_owned()];
    assert_eq!(
        kept_names(&bob, &taken, "bob@example.org", "").0,
        Some("bob@example.org".into())
    );
    assert_eq!(
        kept_names(&bob, &taken, "work", "").0,
        Some("bob@example.org".into())
    );
    assert_eq!(kept_names(&bob, &taken, "Home", "").0, Some("Home".into()));
    // Its own name, when no other account has it, stays.
    assert_eq!(kept_names(&bob, &["Work".to_owned()], "", "").0, None);
}

#[test]
fn a_flatpak_says_its_install_and_place() {
    let home =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../migrate/tests/fixtures/real/geary/flatpak");
    let apps = hyperbox_migrate::scan(&Roots::under(&home, Platform::Linux));
    let json = apps_json(&apps, Some(&home), &[]);
    assert_eq!(
        (&json[0]["app"], &json[0]["install"], &json[0]["place"]),
        (
            &json!("geary"),
            &json!("flatpak"),
            &json!("~/.var/app/org.gnome.Geary/config/geary")
        )
    );
}
