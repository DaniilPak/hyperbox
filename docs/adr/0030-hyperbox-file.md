# 0030: Import and export with one Hyperbox file

Date: 2026-12-23. Status: accepted. Relates to 0027 (accounts from other mail apps: the other way in), 0006 (contracts: no change), 0008 (threads).

## Context
A person who moves to another computer, or wants a copy, had to add each account and set each setting again. The owner decided: export is one operation with a check box for each part, it makes one file, and another Hyperbox imports that file. The import from other mail apps stays as it is, beside it.

The strongest rule: an import into a Hyperbox that is in use **never doubles, changes or removes** what is there.

## Decision

### The file
- One file, `*.hyperbox`: an SQLite database (`application_id` `HyBx`, `user_version` 1). Any program can read it; `crates/migrate/src/file/schema.rs` documents each table. Not a ZIP: one format, one reader, and rows that go in and out one at a time, so a file of many gigabytes needs little memory.
- Parts: accounts, settings (with the person's themes and dictionary words), events (iCalendar), mail (RFC 5322, compressed, each message once with the folders it is in), sign-ins.
- With a password the whole file is encrypted in the `age` format (scrypt, ChaCha20-Poly1305). Sign-ins are only in a file with a password, and are encrypted once more inside, so the unlocked working copy never has them in the clear. Hyperbox cannot recover a lost password.
- The format is a module of `crates/migrate` (`file`), not a crate of its own: `migrate` already means "what comes from somewhere else".
- A file can come from anyone. The reader takes no database with a trigger, view, computed column or check, limits every size, checks every value, and takes only the settings it knows. A setting that names a program (the editor's or an AI backend's command) never moves. Snippet HTML goes through the composer's filter.
- A newer version of the format asks for an update; a new table or column does not raise the version.

### Export
Mail comes from the server, not from the store: the store keeps no original messages. When an account does not answer, the file is ready without its mail, the page says which and how many, and "Try them again" adds only what is missing. The file gets its name only when it is complete.

Events come from the store. Only calendars that the account can write to go in: the events of a holiday or a followed calendar would land in the main calendar of an account that does not have it.

### Import: how things join
- **Accounts** match by address, in any case, and by the other addresses of an account here. One that is here keeps its servers, sign-in, name, color, order and choices; only an empty sender name or a missing signature is filled. Its sign-in is replaced only when the keyring has none at all and the service is the same. A new account comes after the ones here, with a free name and color.
- **Settings** are off when this Hyperbox has accounts. One value replaces the one here; a list (snippets, senders with images, views, domains, notification choices, words, themes) gets what it does not have. A theme never writes over another.
- **The booking key** comes in only when there is none.
- **Mail** and **events** are off at first, because they also come from the accounts. Hyperbox reads what the account has, then puts back only what is missing: mail by Message-ID (else a hash of its fields), an event by its UID, or by its title and time in any calendar. It never changes the flags of a message that is there.
- An event never sends an invitation: where the provider would invite the guests, an event with guests is left out. Microsoft does not let an app put old mail back, so that mail is left out too. The page counts both.
- The same file twice changes nothing the second time.

### Import: the order
Accounts, settings, then a copy of the events and mail into a store of the restore (`restore.sqlite` in the data folder). The restore works in the background: the events of every account, then the mail. It goes on after a restart, and waits when an account is offline. A message whose answer was lost is looked for before it is sent again. Mail that comes back from more than a day ago shows no notification.

### Settings go through QML
Qt's `Settings` objects hold the live values, and a value that Rust wrote into the file would be lost at their next save. So QML gives every value (`MovedSettings.all`), Rust says what changes, and QML writes that through the same objects, which show it at once. `Main.qml` does it, so an import whose page is gone still ends well.

## Consequences
- `age` adds about 70 crates to the build.
- An export of mail takes as long as the download; Gmail's quota limits it most.
- A message goes back into one folder (Trash, Spam, Drafts, Sent or Inbox first, then its own folder), so no server keeps two copies; other labels do not come back.
- IMAP and JMAP get the date of a restored message from its Date header, so it sorts in its old place.
- What does not move: the search history, window places, agents and their keys, AI choices, and anything that belongs to one computer.
