# 0030: Import and export with one Hyperbox file

Date: 2026-12-23. Status: accepted. Relates to 0027 (accounts from other mail apps: the other way in), 0006 (contracts: no change), 0008 (threads).

## Context
A person who moves to another computer, or wants a copy, had to add each account and set each setting again. The owner decided: export is one operation with a check box for each part, it makes one file, and another Hyperbox imports that file. The file holds accounts, settings and sign-ins only: mail and events sync again from the accounts, so a copy of them would be large and slow for no gain. Export and import read and write local data and contact no server. The import from other mail apps stays as it is, beside it.

The strongest rule: an import into a Hyperbox that is in use **never doubles, changes or removes** what is there.

## Decision

### The file
- One file, `*.hyperbox`: an SQLite database (`application_id` `HyBx`, `user_version` 1). Any program can read it; `crates/migrate/src/file/schema.rs` documents each table. Not a ZIP: one format, one reader.
- Parts: accounts, settings (with the person's themes and dictionary words), sign-ins.
- With a password the whole file is encrypted in the `age` format (scrypt, ChaCha20-Poly1305). Sign-ins are only in a file with a password, and are encrypted once more inside, so the unlocked working copy never has them in the clear. Hyperbox cannot recover a lost password.
- The format is a module of `crates/migrate` (`file`), not a crate of its own: `migrate` already means "what comes from somewhere else".
- A file can come from anyone. The reader takes no database with a trigger, view, computed column or check, limits every size, checks every value, and takes only the settings it knows. A setting that names a program (the editor's or an AI backend's command) never moves. Snippet HTML goes through the composer's filter.
- A newer version of the format asks for an update; a new table or column does not raise the version.

### Export
The export reads the store, the settings and, for sign-ins, the keyring. The file gets its name only when it is complete.

### Import: how things join
- **Accounts** match by address, in any case, and by the other addresses of an account here. One that is here keeps its servers, sign-in, name, color, order and choices; only an empty sender name or a missing signature is filled. Its sign-in is replaced only when the keyring has none at all and the service is the same. A new account comes after the ones here, with a free name and color.
- **Settings** are off when this Hyperbox has accounts. One value replaces the one here; a list (snippets, senders with images, views, domains, notification choices, words, themes) gets what it does not have. A theme never writes over another.
- **The booking key** comes in only when there is none.
- The same file twice changes nothing the second time.

### Settings go through QML
Qt's `Settings` objects hold the live values, and a value that Rust wrote into the file would be lost at their next save. So QML gives every value (`MovedSettings.all`), Rust says what changes, and QML writes that through the same objects, which show it at once. `Main.qml` does it, so an import whose page is gone still ends well.

## Consequences
- `age` adds about 70 crates to the build.
- What does not move: mail, events, the search history, window places, agents and their keys, AI choices, and anything that belongs to one computer.
