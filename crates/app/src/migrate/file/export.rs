//! Makes a Hyperbox file from what is on this computer.

use std::path::PathBuf;

use hyperbox_core::contract::model::{AccountId, Timestamp};
use hyperbox_migrate::file::{self, About, Part, Writer};
use serde_json::{Value, json};

use super::{Failed, Stop, accounts, blocking, settings};
use crate::service::Service;
use crate::themes;

/// What the person chose.
#[derive(Debug, Clone)]
pub struct Wanted {
    pub parts: Vec<Part>,
    /// Locks the file.
    pub password: Option<String>,
    pub target: PathBuf,
}

/// Writes the file that `wanted` names, and gives its size. `values`: the settings by
/// "category/key", from QML.
pub async fn export(
    service: &Service,
    wanted: Wanted,
    values: Vec<(String, Value)>,
    working: PathBuf,
    now: Timestamp,
    stop: Stop,
) -> Result<u64, Failed> {
    let has = |part| wanted.parts.contains(&part);
    let (with_accounts, with_settings) = (has(Part::Accounts), has(Part::Settings));
    let with_sign_ins = has(Part::SignIns);
    let all = if with_accounts {
        service.accounts()
    } else {
        Vec::new()
    };
    let ids: Vec<AccountId> = all.iter().map(|a| a.id).collect();
    let sign_ins = if with_sign_ins {
        service.sign_ins(&ids).await?
    } else {
        Vec::new()
    };
    blocking(move || {
        let about = About {
            exported_at: now,
            app_version: hyperbox_core::version().to_owned(),
            parts: wanted.parts,
        };
        let writer = Writer::create(&working, &about, wanted.password.as_deref())?;
        if with_settings {
            write_settings(&writer, &values)?;
        }
        for account in &all {
            writer.account(&accounts::row(account, with_sign_ins))?;
        }
        if with_sign_ins {
            writer.sign_ins(&sign_ins)?;
        }
        writer.finish(&wanted.target, &|| !stop.is_stopped())
    })
    .await
}

fn write_settings(writer: &Writer, values: &[(String, Value)]) -> file::Result<()> {
    for (name, value) in settings::taken(values.iter().map(|(n, v)| (n.as_str(), v))) {
        writer.setting(&name, &value)?;
    }
    let words = crate::spelling::personal_words().load();
    if !words.is_empty() {
        writer.setting(settings::WORDS, &json!(words))?;
    }
    for theme in themes::summaries() {
        if let Some(id) = theme["id"].as_str().filter(|id| id.starts_with("custom:"))
            && let Ok(text) = themes::custom_text(id)
        {
            writer.theme(id, &text)?;
        }
    }
    Ok(())
}
