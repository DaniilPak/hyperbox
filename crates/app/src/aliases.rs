//! `Aliases`, the QML singleton of the aliases that hide an address (docs/adr/0030). The aliases
//! themselves are in each Account's `addresses` (`hosted`); `snapshotJson` holds what is not in
//! the Account: whether its inbox is checked, where its setup is, and the next name. Every change
//! is `call(op, args)`, which answers with `answered(request, …)`.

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
        /// `{ offline, accounts: { "<id>": { ready, step, address, next: { name, address } } } }`,
        /// `step` one of none, check, slow, lost, offline, problem, yours, ready.
        #[qproperty(QString, snapshot_json, READ, NOTIFY, cxx_name = "snapshotJson")]
        type Aliases = super::AliasesRust;

        /// Starts `op` with `args` (JSON, always with `account`); the request id that `answered`
        /// names. `suggest { another }`, `refresh`, `begin { note }`, `retry`, `cancel`,
        /// `make { name, note }`, `rename { id, name }`, `note { id, note }`,
        /// `switch { id, on }`, `remove { id }`.
        #[qinvokable]
        fn call(self: Pin<&mut Aliases>, op: &QString, args: &QString) -> QString;
        /// The demo only: "online", "offline", "broken", "slow", "fast".
        #[qinvokable]
        #[cxx_name = "useDemo"]
        fn use_demo(self: &Aliases, state: &QString);

        /// `error`: empty, or offline, server, key, taken, reserved, short, characters, used,
        /// full, many or address. `json`: the alias `{ id, address }`, when the call gives one; the planned one has only
        /// its address.
        #[qsignal]
        fn answered(self: Pin<&mut Aliases>, request: QString, error: QString, json: QString);
    }
    impl cxx_qt::Initialize for Aliases {}
    impl cxx_qt::Threading for Aliases {}
}

use std::pin::Pin;

use cxx_qt::{CxxQtType, Threading};
use cxx_qt_lib::QString;
use hyperbox_aliases::{Alias, Failure, Refusal};
use hyperbox_core::contract::model::AccountId;
use serde_json::{Value, json};

use crate::service::aliases::{Answer, code};
use crate::service::service;

#[derive(Default)]
pub struct AliasesRust {
    snapshot_json: QString,
    next: u64,
}

impl cxx_qt::Initialize for qobject::Aliases {
    fn initialize(mut self: Pin<&mut Self>) {
        self.as_mut().rust_mut().snapshot_json = QString::from("{}");
        let qt = self.qt_thread();
        let mut snapshots = service().aliases.watch();
        service().spawn(async move {
            loop {
                let json =
                    serde_json::to_string(&*snapshots.borrow_and_update()).unwrap_or_default();
                let sent = qt.queue(move |mut a| {
                    a.as_mut().rust_mut().snapshot_json = QString::from(json.as_str());
                    a.snapshot_json_changed();
                });
                if sent.is_err() || snapshots.changed().await.is_err() {
                    break;
                }
            }
        });
    }
}

impl qobject::Aliases {
    fn call(mut self: Pin<&mut Self>, op: &QString, args: &QString) -> QString {
        let request = {
            let mut data = self.as_mut().rust_mut();
            data.next += 1;
            format!("alias-{}", data.next)
        };
        let (op, args) = (op.to_string(), args.to_string());
        let (qt, id) = (self.qt_thread(), request.clone());
        service().spawn(async move {
            let args = serde_json::from_str(&args).unwrap_or(Value::Null);
            let (error, json) = match dispatch(&op, &args).await {
                Ok(value) => ("", value.to_string()),
                Err(failure) => (code(failure), String::new()),
            };
            let _ = qt.queue(move |a| {
                a.answered(
                    QString::from(id.as_str()),
                    QString::from(error),
                    QString::from(json.as_str()),
                )
            });
        });
        QString::from(request.as_str())
    }

    fn use_demo(&self, state: &QString) {
        service().aliases.use_demo(&state.to_string());
    }
}

async fn dispatch(op: &str, args: &Value) -> Answer<Value> {
    let s = service();
    let account = AccountId(args["account"].as_i64().unwrap_or(-1));
    let id = args["id"].as_i64().unwrap_or(-1);
    let text = |key: &str| args[key].as_str().unwrap_or_default().trim();
    let done = |()| Value::Null;
    let alias = |a: Alias| json!({ "id": a.id, "address": a.address });
    match op {
        "suggest" => s
            .suggest_alias(account, args["another"] == true)
            .await
            .map(done),
        "refresh" => s.refresh_aliases(account).await.map(done),
        "begin" => {
            let address = s.begin_alias(account, text("note")).await;
            address.map(|address| json!({ "address": address }))
        }
        "retry" => {
            s.run_setup(account);
            Ok(Value::Null)
        }
        "cancel" => s.cancel_alias(account).await.map(done),
        "make" => {
            let name = Some(text("name")).filter(|n| !n.is_empty());
            s.make_alias(account, name, text("note")).await.map(alias)
        }
        "rename" => s.rename_alias(account, id, text("name")).await.map(alias),
        // The alias that Hyperbox still makes has no id: it takes the note along.
        "note" if id <= 0 => s.note_planned(account, text("note")).await.map(done),
        "note" => s.note_alias(account, id, text("note")).await.map(alias),
        "switch" => s
            .switch_alias(account, id, args["on"] == true)
            .await
            .map(alias),
        "remove" => s.remove_alias(account, id).await.map(done),
        _ => Err(Failure::Refused(Refusal::Other)),
    }
}
