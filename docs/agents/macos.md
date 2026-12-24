# macOS (docs/adr/0021)

## Build on the Mac mini
- `ssh mac-mini` (the `mac-mini` skill); `source ~/hyperbox-env.sh` sets the paths. Always source it before `hb.py`: without `QMAKE`, `hb.py` finds Homebrew's Qt and cleans the C++ packages.
- Qt 6.12.0 comes from Qt's own builds in `~/Qt` (`QMAKE=~/Qt/6.12.0/macos/bin/qmake`). Homebrew's Qt packages do not match each other and crash QML at load. Also `brew install icu4c dotnet@10`, and Rust from rustup. The source is an rsync copy in `~/code/hyperbox`.
- `tools/hb.py run` there makes the dev bundle (`target/debug/Hyperbox Devel.app`, signed ad hoc) and starts the binary inside it: macOS gives notifications, the Keychain's app name and the Dock icon only to a signed app bundle. `hb.py run` builds only a missing binary: after a Rust or `build.rs` change, run `hb.py build app` first.
- Qt's private headers (`qpa/`, `private/`) are inside each framework (`QtGui.framework/Headers/<version>`); `crates/app/build.rs` looks in both places.
- Apple's linker takes a dylib before an archive of the same name: `crates/ui/build.rs` links ICU from a folder with the archives only.
- `cargo check --target aarch64-apple-darwin -p hyperbox-desktop` type-checks the objc2 code from Linux (the auth crate's `ring` needs a Mac).
- Keep an `objc2` object out of an `async fn`'s awaited scope: `Retained<T>` is not `Send`, and the `Notifier` futures must be.

## Objective-C++
- The `.mm` files build with ARC (`-fobjc-arc` in `crates/app/build.rs`; each file has an `#error` guard). Without ARC, an autoreleased object (`statusItemWithLength:`) was freed and the app crashed.
- A crash report is in `~/Library/Logs/DiagnosticReports/hyperbox-*.ips`; `NSZombieEnabled=YES` turns a freed object into a clear error.
- Read a system state (Login Items, notifications) at start and follow it; never write a stored choice back over what the person changed in System Settings.

## Run and check on the Mac
- A shell over SSH is not in the GUI session. Run `screencapture`, `open` and the app through the GUI session (`launchctl asuser 501 …` with root, or `launchctl bootstrap gui/501` without). The Keychain answers "User interaction is not allowed" outside it.
- QML tests on the Mac need `HYPERBOX_CAPTURE_PLATFORM=cocoa` (the offscreen platform has no OpenGL there).
- Never send a system key to the Mac in a test (Command Shift Q, Command Tab, Command Space, the screenshot keys): a test Command Shift Q logged the owner out. The keymap refuses these keys (`crates/keymap/src/system.rs`).
- Never drive the owner's pointer or use System Events (it asks for Accessibility).
- The system save and open panels run in another process: code in the app cannot press their buttons. Use a click over VNC, with the owner's permission.
- `macvnc.py` key names are `esc`, not `escape`: a wrong name wedges the session; only `pkill -f macvnc.py` and a new `start` recover it.

## Icons and the disk image
- The macOS icons come from `crates/desktop/data/icons/macos/build.py`. `ictool` (inside Xcode's Icon Composer.app) renders an `.icon` as macOS draws each look (Default, Dark, Clear, Tinted): design reviews use it, not mockups.
- `actool --app-icon` must equal the `.icon` file's name, or it compiles nothing and says nothing.
- The Finder draws a DMG's labels in black on a picture background, in Dark mode too: the background stays light.
- Detach a test disk image by its image path, never by its volume name: the owner's own Hyperbox DMG may be mounted.
- `slot.py` and `disk_clean.py` find busy worktrees with `lsof` and `ps` on macOS (no `/proc`).
