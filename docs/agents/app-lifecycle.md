# Start, quit and the window

## Start
- Every app binary calls `hyperbox::configure_rendering()` first: Qt picks the basic render loop on NVIDIA + Wayland (60 Hz animations), and this asks for the threaded loop.
- Call `hyperbox::set_desktop_identity()` before the QGuiApplication exists: it is the Wayland app ID that matches the window to its icon, and Qt registers it with the portal only at start.
- The binary loads 266 libraries (about 75 ms) before `main()`. Launching a running Hyperbox goes through D-Bus activation (`DBusActivatable=true`, `org.freedesktop.Application`). Never add a second launcher binary (docs/adr/0009).
- The mail store opens on a worker (`Startup`, `service::start_in_background`), the demo too (`tst_StartupOffGui`). In `Main.qml`, touch a singleton that uses the mail service (MailService, AccountSetup, Booking, DesktopNotifications, `Tray.start`) only behind `window.mailOpen`: a reference at load waits for the store on the GUI thread. A store that does not open is a `Startup.problem`, never the demo: Main shows `StartupProblem.qml` in place of the mail (`tst_StartupProblemMain` starts Main on a damaged store).
- When Qt cannot start the graphics (the main window's `sceneGraphError`), Hyperbox starts again once in the same process with `QT_QUICK_BACKEND=software` (`crates/app/src/graphics.rs`). Without a connection to that signal Qt aborts. To see it: preload an `eglCreateContext` that returns null, with `QT_QPA_PLATFORM=xcb QT_XCB_GL_INTEGRATION=xcb_egl` (`crates/app/tests/graphics_fallback.rs`). Vulkan without a driver crashes inside Qt before the signal.
- The software backend needs the basic render loop: with `QSG_RENDER_LOOP=threaded`, Qt Quick Shapes crashes on the render thread.
- A frozen app writes `hang-*.txt` in the logs folder. For a crash of the installed app, read `coredumpctl list` and `journalctl --user` first.
- A release core has no symbols: extract the AppImage (`--appimage-extract`), load the core in gdb with its `usr/lib` as sysroot, and map the frame to the nearest exported Qt symbol.

## Quit
- Closing a hidden window does not end a Qt app: it quits only when the last visible window closes.
- `Qt.quit()` first closes every window, and a window that refuses its close cancels the quit. Main refuses while it runs in the background or while a compose window is open; a compose window refuses unless the quit flow runs.
- A reader window (a thread in a window of its own) keeps the app open as a compose window does: `AppShell.secondaryWindows` counts both kinds, and Main asks it. Both refuse their close, hide, and unload in a later turn, because Qt crashes when a window goes with a popup still in its exit transition.
- **Every explicit quit goes through `Main.requestQuit()`** (Ctrl Q, the app menu, the tray's or the menu bar item's Quit, the More menu, the Dock menu). It runs the quit flow, which sets `compose.quitting`. The flow ends the app with `Platform.quit()` (Main's `quitApp`), never `Qt.quit()`: on macOS `Qt.quit()` goes through `[NSApp terminate:]`, which AppKit sends back to the app as a new quit request.
- On macOS, a quit from the system (the Dock, AppleScript, a logout) is the quit Apple event: `menubar.mm` takes it, suspends it, runs the quit flow, and resumes it when the process ends (`Platform::ended`) or the person keeps working (`Platform.cancelQuit`). Never answer `NSTerminateLater` in `applicationShouldTerminate:`: AppKit then runs a modal loop that Qt's event loop cannot leave.
- `QCoreApplication::exit()` emits `aboutToQuit` at once (Qt 6.7 and later), so a quit from C++ is queued, as `Qt.quit()` is.

## Window chrome
- On macOS the window draws under the title bar, which keeps only its three buttons (`Platform.contentUnderTitleBar`, `WindowChrome.qml`). The 76 px rail's top is the buttons' room. The top 50 px move the window and answer a double click where no control is. `WindowChrome.controlAt` walks every child at the point: `childAt` alone stops at the first full-window item (an empty Loader covers the whole window).
- Windows: see `windows.md` (title bar).
