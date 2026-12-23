//! Aliases that hide an Account's address (docs/adr/0030). Hyperbox's alias service receives the
//! mail of an alias and passes it on to the person's own inbox; an answer goes back through the
//! service, which puts the alias in the From. The service is a separate program. No Qt.
//!
//! - [`Client`]: one method per call of the service, with [`Failure`] saying what the app does.
//! - [`Directory`]: what each Account knows: its aliases, its key and the people on the other
//!   side. It sends mail from an alias through the service ([`Directory::submission`]) and puts
//!   the real people back in the mail that comes in ([`Directory::translate`]).
//! - [`DemoService`]: an in-memory service for the demo, the captures and tests.

mod client;
pub mod demo;
mod directory;
mod error;
mod mail;
pub mod wire;

pub use client::{Alias, Client, Contact, Finished, Name, Started};
pub use demo::DemoService;
pub use directory::Directory;
pub use error::{Failure, Refusal, Result};
