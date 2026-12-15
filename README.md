<div align="center">

<img src="ui/icon.png" width="96" alt="Helm">

# Helm

**A Windows 11 taskbar replacement, in Rust.**

One dark, fast bar per monitor with your windows, tray, quick settings, launcher, calendar and web mail/chat, all in a single small process.

![Windows 11](https://img.shields.io/badge/Windows-11-0078D4?logo=windows11&logoColor=white)
![Rust](https://img.shields.io/badge/Rust-2024-orange?logo=rust)
![UI](https://img.shields.io/badge/UI-Slint-2379F4)

</div>

![Helm: calendar and quick settings, launcher, settings and the bar](docs/hero.png)

---

Helm hides the native taskbars and draws its own on every monitor. It is built with [Slint](https://slint.dev) (winit, software renderer) for the UI and Win32 for windows, tray, audio, network and input. Native taskbars are restored on quit, and a watchdog process restores them if Helm ever crashes.

> **Requires Windows 11** and the [WebView2 runtime](https://developer.microsoft.com/microsoft-edge/webview2/) (preinstalled on Windows 11) for the web services.

## Features

**Taskbar**
- A bar per monitor, with per-monitor pinned apps, icon-only buttons, drag-to-reorder and remembered order
- Bars yield to fullscreen windows per monitor, including when another monitor has focus
- Taskbar progress, overlay badges and attention flashing
- App buttons and previews share foreground recovery when Windows rejects an ordinary activation request; visible modal dialogs receive focus instead of their blocked parent
- Clicking an app also recovers a window stranded completely outside all monitors, including windows stuck at minimized parking coordinates without a minimized flag
- Icon overrides by exe and window title
- Clock with optional seconds and date; tray, language and clock can sit on either side

**System**
- Own system tray with an overflow flyout and tooltips
- Quick settings: volume and per-app mixer, output device, Wi-Fi / Ethernet, Bluetooth with battery, keyboard language, and a calendar
- Start launcher with app search, pinned grid and power buttons; replaces the Win key behaviour

**Services as plugins (replaces a Ferdium-style app)**
- Every service is a plugin: a separate process Helm starts and talks to over JSON-RPC on stdin/stdout. Plugins live in `plugins\<id>` (each a git submodule with its own repository) and can own bar buttons, badges, flyout items, menus, bar chips, their own windows and settings, events and commands. See [docs/plugins.md](docs/plugins.md)
- Bundled plugins: Gmail (several accounts), Messenger, Outlook, Teams and any web page, each in its own persistent WebView2 profile, plus Remote Desktop launchers
- Grouped bar buttons (Personal / Work) with unread badges and flashing for new mail
- Unread mail lists with hover previews, mark as read, and a side panel that opens a single mail
- An optional schedule, so a group such as Work is closed completely outside its hours
- A meeting countdown on the bar while the Work group is active (the Outlook plugin's chip): the next Outlook meeting today (blue, amber under an hour, red under 10 minutes), or green with the time left while one is in progress. Click it to join the meeting (opens in the Teams window); right-click to join or set your response (accept, tentative, decline, follow). Declined and followed meetings are not shown
- Low-memory mode (Settings > Services > Memory, on by default): all services share one WebView2 profile (`web\main`; Messenger/Outlook/Teams need a one-time re-login after upgrading), Gmail is read from its lightweight atom feed until opened, hidden windows get a low memory target, and idle processes are trimmed.
- Per-site adapters are plain JavaScript in each web plugin's `adapters\` folder and can be overridden from `%APPDATA%\Helm\services\<id>.js`
- New plugins start from `plugins\_template`; Settings > Services lists, enables, restarts and configures them
- Plugin processes use `helm-` names (`helm-gmail.exe`, `helm-teams.exe`, etc.) for easy identification in Task Manager

**Customisation**
- Settings window with themes and presets, accent-derived palettes, animation and popup speed
- Setting profiles you can save, load, export and import
- Everything lives in a single hand-editable `config.toml` that reloads live

## Build and run

You need a recent stable Rust toolchain with the MSVC target. The bundled plugins are git submodules in `plugins\`:

```
git clone --recurse-submodules https://github.com/AlekRai/helm-taskbar.git
cd helm-taskbar
cargo build --release --workspace
.\scripts\build-plugins.ps1
target\release\helm.exe
```

`build-plugins.ps1` builds every plugin in `plugins\` (`-Only teams,gmail` for some, `-DebugBuild`, `-Stage` to copy them beside `helm.exe`, `-Install` to copy them to `%APPDATA%\Helm\plugins`). Helm finds the plugins' build output in `plugins\target` by itself, and when it runs from its checkout it also fetches and builds missing plugins on startup (in the background; the services appear once built).

A build that runs from its checkout can update itself: Settings > General > Update fetches the branch's upstream, fast-forwards, updates the plugin submodules, rebuilds the taskbar and plugins with `cargo` and restarts. When already current, it still rebuilds any plugin whose sources changed. It needs `git` and `cargo` on the machine and stops if the checkout cannot be fast-forwarded. An install from before plugins updates the same way: its settings and services are carried over to the plugins on the first start.

While Helm runs from its checkout it also watches the bundled plugins: edit a plugin's sources (Rust, `plugin.toml`, `adapters\*.js`) and Helm stops, rebuilds and restarts just that plugin by itself. For development without clicking anything:

```
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\update-plugin.ps1 messenger   # rebuild + restart a plugin and wait
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\update-helm.ps1               # rebuild Helm and start the new build
```

See [docs/ai.md](docs/ai.md) for the contributor/AI guide (what to run after which change); a Copilot custom agent for Helm is in `.github\agents\helm.agent.md`.

For an isolated host integration check with a legacy config, run `.\scripts\test-plugins.ps1 -ConfigPath "$env:APPDATA\Helm\config.toml"`. It uses a temporary copy and browser profiles without replacing the running taskbar. See [plugin testing](docs/plugins.md#host-integration-smoke-test) for coverage and limitations.

`winkey_hook` (the DLL that blocks the native Start menu) is outside the workspace because Start menu hosts keep it loaded: Helm builds it in `winkey_hook\target` and installs it beside `helm.exe` by itself, at startup when it is missing and on every Update. A plugin's exe is locked while it runs: disable or restart the plugin in Settings > Services before rebuilding it.

To work on a plugin without the taskbar, run it on its own (it reads `%APPDATA%\Helm\config.toml` and opens its instances):

```
cd plugins\teams
cargo run -- --standalone
```

## Project layout

| Path | Purpose |
|------|---------|
| `src/main.rs` | startup, 500 ms tick, refresh |
| `src/shell.rs`, `tasks/` | bars per monitor, window list, button layout |
| `src/tray/` | own `Shell_TrayWnd`, tray icon model, overflow flyout |
| `src/popup/`, `menu.rs`, `calendar.rs`, `start/` | popup windows, context menus, calendar, Start launcher |
| `src/quick/` | quick settings: audio and mixer, Wi-Fi, Bluetooth, language |
| `src/settings/` | Settings window wiring (themes, bar, tray, monitors, profiles, services) |
| `src/services.rs` | service instances on the bar: groups, badges, flashing, mail lists and panel, chips, schedule |
| `src/plugins/` | plugin discovery, processes, message handling, and the registry of what plugins put on the bar |
| `sdk/` | `helm-plugin-protocol` (wire types, `plugin.toml`), `helm-plugin-sdk` (Rust SDK), `helm-web` (WebView2 engine for web plugins) |
| `scripts/build-plugins.ps1` | builds, stages or installs the plugins |
| `scripts/update-plugin.ps1` | rebuilds plugins and restarts them in the running Helm |
| `scripts/update-helm.ps1` | rebuilds Helm and starts the new build in place of the running one |
| `docs/ai.md`, `.github/agents/helm.agent.md` | guide and custom Copilot agent for AI contributors |
| `plugins/` | one git submodule per bundled plugin (`web`, `gmail`, `messenger`, `outlook`, `teams`, `rdp`, repos `AlekRai/helm-plugin-<id>`) and `_template` |
| `src/config/` | `config.toml`, live reload, profiles |
| `src/theme.rs` | pushes theme values to every Slint window |
| `ui/*.slint` | Slint sources, split into widgets, previews and windows |
| `winkey_hook/` | DLL injected into the Start menu hosts to block the native Start menu |

## Data

Everything lives under `%APPDATA%\Helm\`:

- `config.toml`: all settings; hand edits are picked up live. Service instances are `[[services]]`, plugin settings `[plugins.<id>]`
- `config.pre-plugins.toml`: the config as it was before its first upgrade to plugins
- `profiles\*.toml`: saved setting profiles (Settings > Profiles)
- `plugins\`: installed plugins (besides the checkout's `plugins\` and `[svc] plugin_dirs`)
- `plugin-data\<id>\`: each plugin's own files and its `plugin.log` (stderr)
- `web\`: browser profiles for the web plugins
- `services\`: optional adapter overrides
- `log.txt`: errors such as failed saves, an invalid `config.toml` or plugin crashes (restarts after 256 KB)

## Conventions

- Single UI thread; global state is in `thread_local!` cells. Do not hold a `borrow_mut()` across calls that can re-enter.
- Config edits go through `update_ui` / `update_theme` / `update_monitor` / `update_svc`; do not clone, edit and save by hand.
- Slint popup windows share `Theme.popup-surface` as their background so they repaint reliably.

## Notes and disclaimers

- **Not affiliated.** Helm is an independent project. It is not affiliated with, endorsed by or sponsored by Microsoft, Google or Meta. Windows, Outlook, Teams, Gmail, Google and Messenger are trademarks of their respective owners and are used here only to describe compatibility.
- **Web services.** Gmail, Outlook, Teams and Messenger are shown by loading their normal web pages in an embedded WebView2 and reading unread counts from the page. This is not an official API. It is intended for your own accounts, may break when the sites change, and may be restricted by those services' terms. Use at your own risk.
- **Start menu hook.** To intercept the Win key, Helm loads a small hook DLL into the Windows Start menu host process. Some antivirus tools may flag this behaviour. Review the source in `src\start` before running a build.
- **No warranty.** Helm replaces a core part of the shell. It is provided as is, without warranty; see the license.

## License

Helm is licensed under the [GNU General Public License v3.0](LICENSE). It uses Slint under the GPLv3 option of its [licensing terms](https://slint.dev/terms-and-conditions); other dependencies are MIT or Apache-2.0.

## Acknowledgements

Built with [Slint](https://slint.dev), the [`windows`](https://github.com/microsoft/windows-rs) crate and [`webview2-com`](https://github.com/wravery/webview2-com).
