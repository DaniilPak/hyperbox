# Contributing to Hyperbox

Thank you for your help. This file tells you how the code is set up, how to build and test it, and what a good change looks like.

## Before you start

- Read [`CONTEXT.md`](CONTEXT.md). It is the glossary: use its words in code and UI (account, thread, folder, draft, Outbox).
- Read the [decisions](docs/adr/) your change touches. They say why the code is the way it is. If one is wrong, say so in an issue before you change the code.
- To report a bug, use the bug report form. [docs/bug-report.md](docs/bug-report.md) tells you where the log and crash files are and what to remove from them.

## Before you open a pull request

Every pull request starts from an **accepted issue**: an issue with the `accepted` label. Only a maintainer adds that label. A pull request from someone outside the team that does not name an accepted issue closes on its own, with a link to this section. A bug fix gets a week first (see below).

- **A bug fix:** report the bug with the bug report form, with the steps that make it happen. A new report has the `triage` label until a maintainer looks at it. When a maintainer can make it happen too, the issue gets `accepted`, and a fix is welcome. A fix that comes before its report (its title starts with "Fix", or its description has "Steps to reproduce") stays open for 7 days with the `needs-issue` label while a maintainer checks the bug, and closes on its own if no accepted issue is named by then.
- **A feature, a UI change or a change in behavior:** describe it in [Discussions › Ideas](https://github.com/daedlock/hyperbox/discussions/categories/ideas) first, not as an issue. The UI comes from a design that a maintainer makes and approves (every screen and state), so a UI change without that design cannot merge, even when its code is good. When the idea and the design are ready, it moves to an issue with the `accepted` label.
- **Want to help, but have no idea yet?** Issues with the [`help wanted`](https://github.com/daedlock/hyperbox/labels/help%20wanted) label are accepted and have a plan. Say in the issue that you take it.
- Name the issue in the pull request: `Closes #123`. A pull request that the bot closed opens again when you add the link to an accepted issue and reopen it.
- Questions go to [Discussions › Q&A](https://github.com/daedlock/hyperbox/discussions/categories/q-a) or [Discord](https://discord.gg/SWndJDP7tn). [SUPPORT.md](SUPPORT.md) lists where each kind of request goes.
- Everyone who takes part follows the [Code of Conduct](CODE_OF_CONDUCT.md).

## The repository

| Path | Content |
| --- | --- |
| `crates/core/` | `hyperbox-core`: the mail core and the contracts (`src/contract/`, [ADR 0006](docs/adr/0006-mail-core-architecture.md)). No Qt. |
| `crates/store/` | The local store: SQLite with FTS5 search. |
| `crates/sync/` | The sync engine: cursors, paging, retry, backoff, the action queue. |
| `crates/imap/`, `crates/gmail/`, `crates/graph/`, `crates/caldav/`, `crates/jmap/` | One backend per protocol: IMAP and SMTP, the Gmail API and Google Calendar, Microsoft Graph, CalDAV, JMAP. |
| `crates/backends/` | The composition root: builds the session of one account from its record and secrets ([ADR 0016](docs/adr/0016-provider-architecture.md)). |
| `crates/providers/` | Provider profiles (servers, sign-in, limits) and account discovery. |
| `crates/auth/` | OAuth sign-in and the secrets in the system keyring. |
| `crates/net/` | Shared HTTP transport, rate limits and backoff. rustls only. |
| `crates/mime/`, `crates/ical/` | Mail parsing and iCalendar (recurrence, time zones, invitations). |
| `crates/avatars/` | Sender photos and their offline cache. |
| `crates/booking/` | The client of the booking service, with a local copy and a queue of edits. |
| `crates/aliases/` | The client of the alias service: the inbox check, the aliases, and the people behind the service's addresses ([ADR 0030](docs/adr/0030-aliases.md)). No Qt. |
| `crates/mcp/` | Agent access over MCP: keys, the access table, Recent activity, the tools, and the `hyperbox mcp` relay (docs/adr/0023). No Qt. |
| `crates/desktop/` | Reads the desktop's look (XDG portal, `kdeglobals`, matugen). Also the desktop entry, D-Bus service and icons (`data/`). |
| `crates/tokens/` | Design tokens: reads `tokens.json`, converts OKLCH to sRGB, writes `Theme.qml` and `Icons.qml`, and checks color contrast. |
| `crates/ui/` | `Hyperbox.Ui`, the QML component kit that screens are built from. See [`crates/ui/README.md`](crates/ui/README.md). |
| `crates/app/` | The app: QML screens, the cxx-qt bridge, and the dev tools `hyperbox-capture` and `hyperbox-bench`. |
| `crates/demo/`, `crates/conformance/` | Demo data, and the test suite and fakes that every backend passes. |
| `services/booking/` | The booking web service (Cloudflare Workers, D1). See `services/booking/API.md`. |
| `docs/adr/` | Architecture decisions. |
| `tools/` | Dev tools: `hb.py` (fast build, check, QML tests, captures), `bench.py` (frame times). |

The web domain is set in two places only: `HYPERBOX_DOMAIN` in `.cargo/config.toml` for the app (an environment variable of the same name wins at build time), and the `vars` in `services/booking/wrangler.jsonc` for the booking service. DNS and mail routing are in [`docs/domain.md`](docs/domain.md).

## Build and run

You need Rust 1.89 or later, Qt 6 with Qt Quick, Qt Multimedia (it plays attachments), and clang. On Arch Linux:

```sh
sudo pacman -S --needed base-devel git clang rustup sqlite \
    qt6-base qt6-declarative qt6-shadertools qt6-svg qt6-multimedia
rustup default stable
```

On other systems, install the same Qt 6 modules from your package manager. Optional: the `libebook-1.2` development files let Hyperbox show photos from your Evolution address books.

The build uses [sccache](https://github.com/mozilla/sccache) to share compiled crates between builds. Install it with `cargo install sccache --locked`, or build without it: `export CARGO_BUILD_RUSTC_WRAPPER=""`.

Then:

```sh
cargo run -- --demo                         # the app with demo accounts; never touches real data
python3 tools/hb.py run                     # the same, with QML read from the source tree
python3 tools/hb.py run --fresh             # first-run setup, in a temp folder with its own keyring
```

`tools/hb.py` keeps the loop fast. It runs cargo with low priority and prints the time of each step.

| Command | What it does |
| --- | --- |
| `hb.py check` | `cargo check --tests` for only the crates your branch changed. |
| `hb.py build [app\|capture\|bench]` | Builds one binary. Each binary links all of Qt, so build only the one you need. |
| `hb.py test <crate> [filter]` | One crate's tests. |
| `hb.py qmltest tst_Name` | A QML test, with QML from the source tree: no build. `--changed` runs the tests that use what you changed. |
| `hb.py gate` | The checks CI runs, on what your branch changed: fmt, clippy, tests and the QML tests ([docs/ci.md](docs/ci.md)). |
| `hb.py capture driver.qml out.png [w h theme]` | Renders a QML driver offscreen to a PNG. |

QML changes need no build: run the command again. Only Rust changes need a build. QML tests, captures and `hb.py run` use a private D-Bus session, so they never meet a Hyperbox that runs on your desktop.

The JMAP backend also has tests against a real server: Stalwart in Docker, with two test accounts and fixture mail. Without the server they do nothing.

```sh
eval "$(python3 tools/jmap_server.py up)"   # a fresh server, about 2 s; prints the test environment
python3 tools/hb.py test hyperbox-jmap stalwart
python3 tools/jmap_server.py down
```

The README film and screenshots come from capture drivers, so they stay true to the app:

```sh
python3 tools/hb.py capture crates/app/tests/capture/Readme.qml $PWD/docs/images/x.png 1440 900 dark   # and light
python3 tools/readme_film.py   # the film at the top: docs/images/dark-film.webp and light-film.webp
python3 tools/hb.py capture crates/app/tests/capture/ReadmeBanner.qml $PWD/docs/images/banner-dark.png 2560 1440 dark   # after Readme.qml: it shows the inbox
HYPERBOX_CAPTURE_TZ=Europe/Berlin python3 tools/hb.py capture crates/app/tests/capture/BookingApp.qml /tmp/BookAppHubDark.png 1440 900 dark
```

### Develop beside an installed Hyperbox

A debug build (`cargo run`, `tools/hb.py run`) is the **Devel profile**: a separate app that runs at the same time as an installed Hyperbox and never reads or changes its data.

| | Release build | Debug build (Devel profile) |
| --- | --- | --- |
| App ID, D-Bus name, Wayland app ID | `email.hyperbox.Hyperbox` | `email.hyperbox.Hyperbox.Devel` |
| Home folder: settings, mail, caches, client files | `~/.hyperbox` | `~/.hyperbox-devel` |
| Keyring items | `application=hyperbox` | `application=hyperbox-devel` |

Each profile keeps every file in its home folder, on every platform (`%USERPROFILE%\.hyperbox` on Windows):

```
~/.hyperbox/
├── settings.conf       the app's settings (INI)
├── google.env          optional OAuth clients (mode 600)
├── microsoft.env
├── material.json       optional Material palette (matugen)
├── mail.sqlite         the mail store, with its -wal and -shm files
├── queue.sqlite        changes that wait for the server
├── booking.json
├── spelling-words.txt  words added with "Add to dictionary", one per line
├── attachments/        downloaded attachments
├── cache/avatars/      sender photos
├── opened/             files opened in another app, cleared at each start
└── launcher.sock       the running app's launch socket
```

Only the keyring items and the desktop's launcher files (the desktop entry, the D-Bus service and the icons in `~/.local/share`) are outside it. A build from before 2026-11-30 kept the files in `~/.local/share/Hyperbox`, `~/.config/Hyperbox` and `~/.config/hyperbox`; Hyperbox does not move them. `HYPERBOX_HOME=<folder>` (an absolute path) names another home folder.

Set `HYPERBOX_PROFILE` in `.env` (or in the build environment) to choose another profile: a name (letters, digits, `_`) such as `HYPERBOX_PROFILE=Test2` gives a second separate copy, and `HYPERBOX_PROFILE=release` makes any build the release app. Rebuild after a change. Each profile has its own OAuth client files and Material palette. A dev profile installs its own launcher files at each start (the desktop entry "Hyperbox (Devel)", its D-Bus service file and the dev icon: the app icon with a "DEV" pill, `crates/desktop/data/icons/dev/`), so the launcher and the taskbar tell it from the release app; the entry runs the build that started last. Its window shows a "DEV" badge at the foot of the app rail. Notifications and the tray still show the release app's icon. `HYPERBOX_DATA_DIR=<folder>` still points any profile at another data folder (for example, a copy of real mail).

### Sign-in clients for source builds

Google and Microsoft sign-in need an OAuth client. The release packages have one built in. For a source build, copy `.env.example` to `.env` and fill in your own client: the build reads it, and `tools/slot.py` copies it to each build slot. Rebuild after a change. Hyperbox also reads the same names from the environment, or from a private file (mode 600) in the profile's home folder (`~/.hyperbox/`, or `~/.hyperbox-devel/` for a debug build), at run time; these come before the built-in client:

| Provider | File | Keys |
| --- | --- | --- |
| Google | `google.env` | `HYPERBOX_GOOGLE_CLIENT_ID`, `HYPERBOX_GOOGLE_CLIENT_SECRET` |
| Microsoft | `microsoft.env` | `HYPERBOX_MICROSOFT_CLIENT_ID` |

Make a "Desktop app" client in your own Google Cloud project (enable the Gmail API and the Google Calendar API), or a public client in Microsoft Entra. Accounts with an app password need no client.

## Architecture

```mermaid
flowchart LR
    UI["QML UI<br/><sub>Hyperbox.Ui kit · screens</sub>"] <-->|cxx-qt bridge| APP["App<br/><sub>Rust</sub>"]
    APP --> STORE[("Local store<br/><sub>SQLite · FTS5</sub>")]
    APP --> SYNC["Sync engine<br/><sub>queue · retry · cursors</sub>"]
    SYNC --> STORE
    SYNC --> B["Backends<br/><sub>IMAP · SMTP · Gmail · Graph · CalDAV</sub>"]
    B --> NET["Providers' servers"]
```

- **The UI reads only the local store.** The sync engine brings server changes into the store and sends queued actions out, with retry and backoff. A backend never sleeps, retries or stores: the engine owns every policy.
- **Rust core, thin bridge.** The mail core, the store, sync and every protocol are plain Rust crates with no Qt. A thin [cxx-qt](https://github.com/KDAB/cxx-qt) bridge connects them to QML.
- **Every frame on time.** Qt Quick renders on the GPU through RHI with the threaded render loop. Blocking work never runs on the GUI thread.
- **HTML mail drawn by the app.** A small HTML and CSS engine ([litehtml](https://github.com/litehtml/litehtml)) lays out each mail, and Qt Quick draws it: no browser, no script, no process per message ([ADR 0022](docs/adr/0022-mail-pages-drawn-by-the-app.md)).

The decisions behind the design are in [`docs/adr/`](docs/adr/), and the crate map is in [The repository](#the-repository).

## What a good change looks like

- **Small and focused.** One change per pull request, with a clear description and a screenshot for UI changes, in the dark and the light theme.
- **`python3 tools/hb.py gate`** before you push. Your pull request gets fmt, clippy (`-D warnings`) and the plain Rust tests on GitHub's runner; the maintainers run the rest, the QML tests too, before it lands ([docs/ci.md](docs/ci.md)).
- **Tests that can fail.** Break the code once and see the new test fail.
- **Untrusted input never panics.** Mail bytes, server JSON and search queries never reach SQL, headers or FTS syntax unescaped.
- **Errors map to the contract.** `Auth`, `Offline`, `Server` (retry), `Rejected` (never retry), `CursorExpired` (full sync). A retried permanent error is a bug.
- **Mail is never lost.** Code that deletes or moves mail gets a test of its worst interrupted case: cut off midway, offline, restarted.
- **No real data.** No real accounts, passwords, tokens or mail in code, tests or fixtures. Use the fakes and example.com addresses.
- **Network clients** use rustls only, never follow redirects to other hosts, and put no URLs, tokens or ids in error text.
- **Logs** use the `log` macros (`log::warn!`), never `eprintln!`. A line names an account by its number, never by its address, and holds no subject, body, token or server id ([ADR 0018](docs/adr/0018-logs-and-crash-reports.md)).

### UI rules

- **Think Qt Quick, not web.** Use layouts (`RowLayout`, `ColumnLayout`, anchors), not computed `x`, `y`, `width`, `height` ([ADR 0003](docs/adr/0003-qml-component-rules.md)).
- **Every frame fits the display refresh.** Rendering is on the GPU through RHI with the threaded render loop ([ADR 0002](docs/adr/0002-gpu-rendering-and-shader-shadows.md), [ADR 0004](docs/adr/0004-native-text-and-threaded-render-loop.md)). Blocking work (D-Bus, files, network, SQLite) never runs on the GUI thread ([ADR 0008](docs/adr/0008-threading-and-responsiveness.md)).
- **Colors come from tokens**, authored in OKLCH. Text meets 7:1 contrast on every surface; `python3 tools/hb.py test hyperbox-tokens audit` checks it.
- **Design every state**: hover, pressed, focus, selected, disabled, loading, empty, error.
- **Full keyboard support**, but shortcuts show only in tooltips, menus, the command palette and the <kbd>?</kbd> sheet.
- **Copy**: short sentences, no contractions, lowercase glossary words (CLAUDE.md, "Design rules").

## License

By contributing, you agree that your contribution is licensed under the [GNU General Public License v3.0 or later](LICENSE).
