# Helm: guide for AI agents and contributors

Read this first. It tells you what is where, what to run after a change, and which traps to avoid.
The custom agent in `.github\agents\helm.agent.md` is built on this file.

## What Helm is

A Windows 11 taskbar replacement in Rust: Slint UI (winit, software renderer) plus Win32 for windows, tray, audio,
network and input. It hides the native taskbars and draws its own. Services (Gmail, Messenger, Teams, ...) are
**plugins**: separate processes talking JSON-RPC over stdin/stdout. Web plugins show real web pages in WebView2.

Repository layout (this folder is the git repo; `plugins\<id>` are git submodules with their own repos):

| Path | What lives there |
|------|------------------|
| `src\main.rs` | startup, 500 ms `tick`, `--watchdog` and `--after <pid>` arguments |
| `src\shell.rs`, `src\tasks\` | bars per monitor, window list, button layout, `quit_all` |
| `src\tray\` | own tray, overflow flyout |
| `src\popup\`, `menu.rs`, `calendar.rs`, `start\` | popups, context menus, Start launcher |
| `src\quick\` | quick settings (audio, Wi-Fi, Bluetooth, language) |
| `src\settings\` | Settings window wiring (`svc.rs` = Services page) |
| `src\services.rs` | service instances on the bar: groups, badges, schedule |
| `src\plugins\` | discovery, processes, message handling, registry of what plugins show |
| `src\update.rs` | Update button, plugin rebuild watcher, startup plugin build |
| `src\config\` | `config.toml`, live reload, profiles |
| `ui\*.slint` | all Slint UI; `theme.slint` holds theme values |
| `sdk\helm-plugin-protocol` | wire types and `plugin.toml` schema (`manifest.rs`, `types.rs`) |
| `sdk\helm-plugin-sdk` | Rust SDK for plugins |
| `sdk\helm-web` | WebView2 engine for web plugins (`engine.rs`: permissions, script injection, opts) |
| `plugins\<id>` | one plugin: `plugin.toml`, `src\main.rs`, `adapters\<id>.js` (web plugins) |
| `winkey_hook\` | DLL blocking the native Start menu; outside the workspace |
| `scripts\` | build and deploy scripts (below) |
| `docs\plugins.md` | the full plugin reference |

Runtime data is in `%APPDATA%\Helm\` (`config.toml`, `log.txt`, `plugin-data\<id>\plugin.log`, `web\` profiles).
Check `log.txt` and the plugin's `plugin.log` first when something misbehaves.

## What to run after a change

Always run PowerShell scripts with `powershell -NoProfile -ExecutionPolicy Bypass -File <script>`
(script execution is disabled on this machine).

| You changed | Do this |
|-------------|---------|
| A plugin (`plugins\<id>\...`: Rust, `plugin.toml`, `adapters\*.js`) | Nothing, if Helm runs from this checkout: the watcher rebuilds and restarts that plugin within seconds. To force and wait: `scripts\update-plugin.ps1 <id>` |
| `sdk\helm-web` or `sdk\helm-plugin-*` | Plugins build against it: `scripts\update-plugin.ps1 <ids>` for each affected plugin, and `scripts\update-helm.ps1` if the protocol changed |
| Helm itself (`src\`, `ui\`, root `Cargo.toml`) | `scripts\update-helm.ps1` (rebuilds, starts the new build, ends the old one) |
| Only checked something compiles | `cargo check` in this folder (plugins: in their folder) |

The user tests your change on their own running Helm, so deploy with the scripts instead of stopping at a green
build, then tell the user what to try. A failed build leaves the running Helm alone.

### Scripts

- `scripts\update-helm.ps1 [-DebugBuild]`: moves the running `helm.exe` aside (a running exe can be renamed, not
  overwritten), builds the workspace, starts the new exe with `--after <old pid>` (it waits for the old one), then
  stops the old main process. On build failure it restores the old exe and exits 1. Native taskbars flash back
  for a moment because the watchdog sees the old process die.
- `scripts\update-plugin.ps1 <id>[,<id>] [-DebugBuild]`: writes `plugins\target\.hold-<id>`; Helm sees it within about
  2 s and stops that plugin; the script builds it and removes the file; Helm rescans (re-reads `plugin.toml`) and
  starts the new exe. With no Helm running it just builds.
- `scripts\build-plugins.ps1`: builds every plugin; no stopping of running ones (it fails on locked exes).
- `scripts\test-plugins.ps1`: isolated host integration smoke test.
- Settings > General > Update (`src\update.rs`): git fetch, fast-forward, submodule update, rebuild Helm and
  plugins, restart. When Helm is already current it only rebuilds plugins whose sources changed.

## Automatic plugin rebuild

`update::watch_plugins` runs a thread polling every 2 s. For each bundled plugin it compares the newest mtime of the
plugin's sources (everything except `target` and `.git`) with the last build it knows. On change it calls
`plugins::hold(id, true)`, waits for the process to stop, runs `cargo build`, then `hold(id, false)` and `rescan()`.
The same thread honours hold files. It only works when Helm runs from its git checkout (`update::checkout`).
A failed build is logged to `log.txt` and not retried until the sources change again.

## Plugins quick facts

- `plugin.toml`: `[[settings.fields]]` are plugin-wide settings (under Settings > Services > *Plugin details and
  settings*); `[[instance_fields]]` are per service instance (the Services page of that service). Decide which a new
  option belongs to: per-service options (like Messenger's `mic`) go in `instance_fields`.
- Web plugins implement `helm_web::WebAdapter`. `script(&InstanceInfo)` returns the page JS for one instance
  (per-instance values: prepend `window.__opts.x = ...`); `opts()` is plugin-wide and shared by every instance.
  Page JS runs on every document load, in every frame; `window.__rt.opt(name, default)` reads options.
- Plugin exes are `helm-<id>.exe` in `plugins\target\{release,debug}`. A running exe is locked: use the scripts.
- Full protocol: `docs\plugins.md`.

## Conventions and traps

- Single UI thread; state lives in `thread_local!` cells. Never hold a `borrow_mut()` across a call that can re-enter.
  Background threads reach the UI with `slint::invoke_from_event_loop` (see `update::on_ui_ret`).
- Config edits go through `update_ui` / `update_theme` / `update_monitor` / `update_svc` / `update_plugin_cfg`.
- Popup windows use `Theme.popup-surface` as background.
- Two copies of a plugin must not exist: the live one is `taskbar\plugins\<id>`. Edit there.
- Do not kill `helm.exe` by name; the main process and the `--watchdog` guardian share the exe. Use the scripts.
- Don't commit unless asked. Plugins are separate repos; a plugin change needs a commit in the plugin repo and a
  submodule pointer bump here.
- Comment only what needs it; keep changes surgical.

## Typical tasks

- New per-service option: add to `[[instance_fields]]` in `plugin.toml`, read via `inst.settings` in `script()`/Rust,
  use it in `adapters\*.js`, then `update-plugin.ps1 <id>`. The Settings UI renders the field by itself.
- New plugin: copy `plugins\_template`, see `docs\plugins.md`; Helm adopts it on the next rescan.
- New Slint UI: edit `ui\*.slint`, wire in Rust under `src\settings\` or the relevant module, then `update-helm.ps1`.
- Bug in a web service after the site changed: fix the selector in `adapters\<id>.js`; the watcher reloads it.
