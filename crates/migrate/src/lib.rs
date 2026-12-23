//! Brings a person's setup into Hyperbox, from two places. No Qt, no store, no network.
//!
//! - The accounts of other mail apps on this computer (docs/adr/0027): the rest of this page.
//!   The app shows what this crate finds, and the person signs in again in Hyperbox.
//! - The Hyperbox file that another Hyperbox exported (docs/adr/0030): the module [`file`].
//!
//! ```text
//! Roots ──scan──▶ for each client of CLIENTS, each Location of this platform:
//!                 profiles(folder) ──▶ accounts(profile) ──▶ FoundApp { app, install, accounts }
//! ```
//!
//! The scan reads only the config files that hold the account settings (address, name, label,
//! servers, sign-in kind), read-only, and never a password, a token or a message. Every reader
//! takes untrusted bytes and never panics.
//!
//! # Add a mail client
//!
//! 1. Add `src/clients/<app>.rs` with one struct that implements [`MailClient`]: its [`App`],
//!    its [`Location`]s (each folder where the app keeps its accounts, for each platform and
//!    install: this list is the support matrix), its profiles when a folder holds several, and
//!    its accounts. Read every file through [`Files`]: it has the size limits and notes a file
//!    that does not read.
//! 2. Add the struct to `CLIENTS` in `src/clients/mod.rs`, and its `mod` line.
//! 3. Add the files that the real app wrote, at their place in a home folder:
//!    `tests/fixtures/real/<id>/native/` (Linux; `macos/` for an app only on macOS), with the
//!    accounts the scan must find in `expected.txt` (`HYPERBOX_BLESS=<id> cargo test -p
//!    hyperbox-migrate --test conformance` writes it; compare it with what the app shows).
//! 4. Paste the table that `cargo test -p hyperbox-migrate --test conformance` prints into
//!    docs/adr/0027.
//!
//! The scan itself, its limits and the conformance tests (every location, broken and cut files)
//! need no change.

mod client;
mod clients;
mod config;
pub mod file;
mod found;
mod roots;
mod scan;

#[cfg(test)]
mod fuzz;

pub use client::{Base, Files, Location, MailClient, Profile};
pub use clients::CLIENTS;
pub use found::{
    AccountKind, App, Check, FoundAccount, FoundApp, Install, ScanProblem, Server, SignIn,
};
pub use roots::{Platform, Registry, Roots};
pub use scan::scan;
