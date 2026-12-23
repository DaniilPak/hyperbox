use super::*;
use hyperbox_core::contract::model::Draft;
use hyperbox_sync::OutboxState;

fn alias(id: i64, name: &str) -> Alias {
    Alias {
        id,
        address: format!("{name}@alias.example"),
        note: format!("note {id}"),
        enabled: true,
        used: false,
        last_used: None,
    }
}

fn provider(address: &str) -> Identity {
    Identity {
        address: Address {
            name: Some("Support".into()),
            email: address.into(),
        },
        hosted: None,
    }
}

fn addresses(account: &Account) -> Vec<&str> {
    let all = account.identities.iter();
    all.map(|i| i.address.email.as_str()).collect()
}

#[test]
fn the_services_list_replaces_only_its_own_aliases() {
    let mut account = hyperbox_demo::demo_accounts().remove(0);
    account.identities = vec![provider("help@example.com")];
    put_all(&mut account, &[alias(2, "b.two"), alias(1, "a.one")]);
    let expected = [
        "help@example.com",
        "b.two@alias.example",
        "a.one@alias.example",
    ];
    assert_eq!(addresses(&account), expected);

    // Renamed, one gone, one new; another computer did it.
    put_all(&mut account, &[alias(3, "c.three"), alias(1, "one.new")]);
    let expected = [
        "help@example.com",
        "c.three@alias.example",
        "one.new@alias.example",
    ];
    assert_eq!(addresses(&account), expected);
    let renamed = account.identities[2].hosted.as_ref().unwrap();
    assert_eq!(renamed.former, ["a.one@alias.example"]);
    // The composer still finds it by the name a draft has.
    let from = crate::compose::sender::from(&account, Some("a.one@alias.example"));
    assert_eq!(from.email, "one.new@alias.example");
}

/// Waits for the setup to be at `step`.
async fn reaches(s: &Service, id: AccountId, step: Step) -> View {
    let mut snapshots = s.aliases.watch();
    let at = snapshots.wait_for(|s| s.accounts.get(&id.0).is_some_and(|v| v.step == step));
    let at = tokio::time::timeout(Duration::from_secs(20), at).await;
    at.unwrap_or_else(|_| panic!("the setup never got to {step:?}"))
        .unwrap()
        .accounts[&id.0]
        .clone()
}

/// The whole first setup in the demo service: mail waits for the alias, and leaves through it.
#[test]
fn the_first_alias_checks_the_inbox_and_then_sends_the_mail_that_waited() {
    let s = service();
    s.runtime.block_on(async {
        let id = s.accounts().iter().map(|a| a.id).max().unwrap();
        s.begin_alias(id, "City Flats").await.unwrap();
        let account = s.account(id).unwrap();
        let (address, note) = planned(&account).expect("the account has it at once");
        assert_eq!(note, "City Flats");
        let draft = Draft {
            from: Some(crate::compose::sender::sending_from(
                &account,
                Some(&address),
            )),
            to: vec![Address {
                name: None,
                email: "rentals@example.com".into(),
            }],
            subject: "The flat".into(),
            text: "Is it free?".into(),
            ..Draft::default()
        };
        let mut events = s.engine.events();
        let sent = s.engine.send_watched(
            id,
            draft,
            None,
            None,
            Default::default(),
            Some(Duration::ZERO),
        );
        let row = sent.await.unwrap();

        reaches(s, id, Step::Check).await;
        let view = reaches(s, id, Step::Ready).await;
        assert!(view.ready && view.next.is_some());
        let made = s.account(id).unwrap();
        let hosted = made.identities[0].hosted.clone().unwrap();
        assert!(hosted.service_id.is_some() && planned(&made).is_none());
        loop {
            let event = tokio::time::timeout(Duration::from_secs(10), events.recv()).await;
            if let Event::Outbox { id, state, .. } = event.expect("it leaves").unwrap()
                && id == row
            {
                assert!(!matches!(state, OutboxState::Failed(_)), "{state:?}");
                if state == OutboxState::Sent {
                    break;
                }
            }
        }

        // The next one is one call, and Undo takes it back.
        let second = s.make_alias(id, None, "").await.unwrap();
        s.remove_alias(id, second.id).await.unwrap();
        assert_eq!(
            s.account(id).unwrap().identities.len(),
            made.identities.len()
        );

        // The first is used now: its name stays.
        let first = hosted.service_id.unwrap();
        let refused = s.rename_alias(id, first, "other.name").await;
        assert_eq!(refused.unwrap_err(), Failure::Refused(Refusal::AliasUsed));
        let off = s.switch_alias(id, first, false).await.unwrap();
        assert!(!off.enabled);
    });
}
