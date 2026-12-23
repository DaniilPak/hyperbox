# 0030: Aliases that hide the address

Date: 2026-12-23. Status: accepted. Relates to 0006 (contracts), 0014 (secrets) and 0028 (optimistic send).

## Context
A person gives their real address to each shop and each site, and cannot take it back. An alias is a second address: mail to it arrives in the person's own inbox, an answer leaves from the alias, and one switch stops the mail. Other mail programs leave this to a web page of another service. In Hyperbox it is a choice in From.

## Decision

### 1. A service of our own, apart from the app
- The mail server is SimpleLogin's open source one. A small service of ours stands beside it, in its own repository: it proves that an inbox belongs to the person, gives each installation a key, and makes the aliases. The app talks only to that service.
- `HYPERBOX_ALIASES_URL` in `.cargo/config.toml` is the one place the app names the service. The app never names the domain of an alias: the service says it. A new domain is a change on the server.

### 2. The inbox check
- An alias sends its mail to an address, so the person must own that address. There is no sign-up and no password: the service mails a code to the inbox and Hyperbox, which reads that inbox already, finds it. Nobody ever types the code, and no screen shows it.
- The code is in the Message-ID of the mail, so the app needs only the headers. The app also looks in Spam. The mail is archived after the check.
- The service then gives a key to this installation. The key goes in the system keyring (`SecretKind::AliasKey`), one for each account. Each later call uses it. A new computer runs the check again, by itself.

### 3. An alias is an identity of its account
- `Identity::hosted` marks an address that the service made: its id there, the person's note, whether it is on, whether anybody used it, and the names it had (contract change approved by the owner). So From, replies, the Outbox and the signatures work with an alias as with any other address.
- A name can change until somebody uses the alias. A Draft that has the former name still finds it.
- The copy at the service wins: the app reads the list again when the account page opens.

### 4. Mail
- **In:** the service puts an address of its own in place of the sender, so that an answer goes back through it. `MailNames` puts the real person back before the engine saves the mail: the list, the search and the avatars know no difference.
- **Out:** mail from an alias goes to the service's addresses for these people (`Directory::submission`), through the account's own server. The name of the person, the real address and the account's domain are not in the mail (From, Message-ID, Reply-To).
- **The real address never leaves by itself.** Mail from an alias that is not made yet waits in the Outbox. Mail whose alias is gone fails with a reason. No failure falls back to the account's address: only the person chooses that ("Use my real address").

### 5. The screens
- Two ways in, and no others: From in a composition, and the account's page in Settings. Hyperbox never offers an alias by itself.
- The first alias of the first account opens a dialog: what an alias is, the check, the alias. It shows once. The dialog is the only place with a picture (`AliasScene`). Esc leaves it at any time and the check goes on.
- Later aliases are one click, with a name that Hyperbox picks. The person can type one.
- Undo after "Make an alias" takes the alias back.

## Consequences
- The service sees the mail that passes through it. Without the service, mail to an alias does not arrive. The app says "alias" and never "anonymous".
- The app works in full with no service: From then offers no name, and says why.
- The demo and the tests use `DemoService`, which has the same rules in memory (`HYPERBOX_DEMO_ALIASES=on` starts with some aliases).
