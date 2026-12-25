# Helm plugins

Every service on Helm's bar (Gmail, Messenger, Outlook, Teams, a generic web page, Remote Desktop) is a
**plugin**: a separate executable that Helm starts and talks to over its stdin/stdout. A plugin can:

- own any number of **instances** (one bar button each, with a badge, tooltip, icon, flyout items and context menu entries);
- put **chips** (coloured text buttons with a flyout of rows) on the bar;
- open **its own windows** (WebView2, Win32, anything) and register them as Helm popups;
- declare **settings** that Helm renders in Settings > Services, or show its own settings window;
- persist settings, publish and subscribe to **events**, expose **commands** to other plugins, query the host,
  play the user's notification sounds and write to Helm's log.

Plugins are ordinary processes running as the user. **There is no sandbox**: only install plugins you trust.

## Layout

```
helm-taskbar\                  Helm itself
  sdk\helm-plugin-protocol\    wire types, method names, plugin.toml schema
  sdk\helm-plugin-sdk\         Rust SDK: message loop, Host handle, Plugin trait
  sdk\helm-web\                WebView2 engine shared by the web plugins
  scripts\build-plugins.ps1    builds, stages or installs plugins
  plugins\
    _template\                 example plugin ("hello"); copy it to start a new one
    web\ gmail\ messenger\ outlook\ teams\ rdp\
                               git submodules, each its own repository (AlekRai/helm-plugin-<id>)
    .cargo\config.toml         shared target dir (plugins\target)
```

The bundled plugins are git submodules: clone with `git clone --recurse-submodules`, or run
`git submodule update --init` in an existing checkout. They build against `sdk\` of the checkout around them, so
they are built inside it rather than on their own. A Helm that runs from its checkout fetches and builds missing
plugins by itself at startup, and Settings > General > Update updates and rebuilds them with the taskbar.

A plugin folder holds `plugin.toml` and the executable (or a Cargo project whose build output Helm finds, see below).

## Discovery

Helm looks for plugin folders (one sub-folder per plugin) in, by priority:

1. a `plugins` folder beside `helm.exe` or in any of its 4 parent folders (so a dev build of Helm finds `helm\plugins`);
2. `%APPDATA%\Helm\plugins`;
3. every folder listed in `[svc] plugin_dirs` in `config.toml`.

The first folder that provides an id wins. Folders whose name starts with `_` or `.`, and `target`, are skipped.
A searched folder that itself holds a `plugin.toml` is one plugin (handy for `plugin_dirs`).

The executable is `command` from `plugin.toml` (default `<id>.exe`), looked up as `<folder>\<command>`, else the newest of
`<folder>\target\{release,debug}\<command>` and `<plugins root>\target\{release,debug}\<command>`. So with Cargo,
the Cargo binary target must match `command` without `.exe`. Built-in plugins use `helm-<id>.exe`
for easy identification in Task Manager; plugin ids and configuration keys stay unchanged.

Settings > Services > *Look for new plugins* rescans. A plugin seen for the first time gets its `default_instance`s
added once (ids are remembered in `[svc] known_plugins`).

## Lifecycle

- A plugin runs while it is enabled (not in `[svc] disabled_plugins`) and has at least one enabled instance,
  or declares `instances = "none"`.
- Helm sends `initialize` (15 s timeout), then `instance/start` per instance. Disabling an instance sends `instance/stop`;
  when the last one goes, Helm sends `shutdown` and kills the process after 3 s.
- `ping` every 30 s; no answer within 10 s kills the plugin.
- A plugin that exits is restarted after 1, 2, 4 … 60 s; one that ran for 60 s counts as healthy again.
- All plugins run in a job object, so they die with Helm.
- Closing stdin means Helm is gone: exit.
- A rescan restarts a plugin only if its executable path, manifest or folder changed. Windows locks a running exe, so
  Cargo can't overwrite it. When Helm runs from its checkout it rebuilds and restarts a bundled plugin by itself when
  its sources change; `scripts\update-plugin.ps1 <id>` does the same on demand (it makes Helm hold the plugin stopped
  through `plugins\target\.hold-<id>`). Otherwise use *Restart* on the plugin's page after disabling it.

## plugin.toml

```toml
id = "hello"                 # required; unique; stable configuration identity
name = "Hello"               # required; shown in Settings
version = "0.1.0"
description = "..."
command = "helm-hello.exe"   # relative to the plugin folder; default when omitted: "<id>.exe"
args = []
protocol = 1
icon = "icon.png"            # png/ico in the folder, or an exe to take the icon from
instances = "multi"          # "none" | "single" | "multi"
default_group = "personal"   # group of new instances
settings_window = false      # true: Settings shows "Open settings", which sends settings/open

[[default_instance]]         # created the first time Helm sees the plugin
id = "hello1"
name = "Hello"
group = "personal"           # default: default_group
enabled = true
settings = { greeting = "Hello, world" }

[[settings]]                 # plugin-wide settings, one section per [[settings]]
title = "Bar chip"
[[settings.fields]]
key = "chip"
label = "Show the chip"
help = "Shown under the label."
type = "toggle"
default = true

[[instance_fields]]          # settings of each instance
key = "greeting"
label = "Greeting"
type = "text"
default = "Hello, world"
```

### Field types

Every field has `key`, `label`, optional `help` and `default`, and a `type`:

| type | extra keys | value |
|------|------------|-------|
| `toggle` | | bool |
| `number` | `min`, `max`, `step` | number; whole-number ranges show a spin box and save integers |
| `text` | `placeholder` | string |
| `url` | `placeholder` | string |
| `choice` | `options = [{ value = ..., label = "..." }]` | the option's value |
| `hour_range` | `end_key`, `end_default` | two hours 0–24: `key` is the start, `end_key` the end |
| `file` | `filters = ["Scripts\|*.ps1;*.rdp"]`, `title` | path |
| `list` | `columns = [{ key, label, kind = "text"\|"file", filters }]` | array of tables keyed by column |
| `button` | `action` | none; sends `settings/action` |
| `info` | | none; read-only text |

A plugin can replace its schema at runtime with `settings/schema` (e.g. options that depend on the signed-in account).

## Configuration

`%APPDATA%\Helm\config.toml`:

```toml
[svc]                         # options shared by every service plugin
disabled_plugins = []
plugin_dirs = []
bar_order = ["group:personal", "chip:outlook/meeting", "group:work"]

[plugins.teams]               # plugin-wide settings (InitializeParams.config)
available = true

[[services]]                  # one per instance (InitializeParams.instances)
id = "gmail1"
name = "Gmail 1"
plugin = "gmail"
group = "personal"
enabled = true
flash = true
settings = { url = "https://mail.google.com/mail/u/0/", profile = "main" }
```

Each plugin also gets `%APPDATA%\Helm\plugin-data\<id>` (`env.data_dir`) for its own files.
The first time this version loads an older `config.toml`, it saves the original as `config.pre-plugins.toml`.

## Protocol

JSON-RPC 2.0 over the plugin's stdin (host → plugin) and stdout (plugin → host), each message framed as
`Content-Length: N\r\n\r\n{json}`. Requests have an `id` and get a response; notifications don't. Never write
anything else to stdout: use `log`, or stderr, which Helm saves in
`%APPDATA%\Helm\plugin-data\<id>\plugin.log`. Types are in `sdk\helm-plugin-protocol\src\types.rs`.

### Host → plugin

| method | kind | params | meaning |
|--------|------|--------|---------|
| `initialize` | request | `InitializeParams` → `InitializeResult` | first message: config, instances, env, theme, bars, schedule; reply with subscriptions and commands |
| `ping` | request | → `null` | liveness |
| `shutdown` | | | exit now |
| `instance/start` | | `InstanceStart {instance, show}` | run an instance; `show`: the user asked to open it |
| `instance/stop` | | `InstanceRef {id}` | stop it, remove its windows |
| `instance/open` | | `OpenParams {instance, target?}` | the bar button (or an item, `target`) was clicked |
| `item/action` | | `ItemAction {instance, key, action, rect?}` | `open`, `open_panel` (at `rect`), `mark_read`, `seen` |
| `menu/run` | | `MenuRun {target, id}` | one of the plugin's menu entries was chosen |
| `chip/action` | | `ChipAction {chip, row?, action}` | `click` on the chip or a row, `button` on a row's button |
| `settings/action` | | `SettingsAction {action, instance?}` | a `button` field was clicked |
| `settings/open` | | `SettingsOpen {instance?}` | show the plugin's own settings window |
| `config/changed` | | `ConfigChanged {config, instances, env}` | the user changed settings |
| `theme/changed` | | `ThemeInfo {dark, accent}` | |
| `bars/changed` | | `[BarInfo]` | monitors or bar positions changed |
| `schedule/changed` | | `Schedule` | working hours, clock in/out (`clocked_out` also while away until a day), visible groups |
| `popup/dismiss` | | | the user clicked outside: hide registered popups |
| `event` | | `EventParams {topic, payload}` | a subscribed event |
| `command/invoke` | request | `CommandInvoke {command, args}` → any | another plugin called one of this plugin's commands |

### Plugin → host

| method | kind | params | meaning |
|--------|------|--------|---------|
| `status/update` | | `StatusUpdate` | badge (`unread`), `attention`, `signin`, `in_call`, `icon`, `tooltip`, `name`, `hidden` |
| `items/update` | | `ItemsUpdate` | flyout list; `notify` (new items flash and sound), `mark_read`, `panel`, `panel_width` |
| `chip/update` | | `Chip {id, segments, tooltip?, rows, group?}` | add or replace a bar chip |
| `chip/remove` | | `ChipRemove {id}` | |
| `menu/set` | | `MenuSet {target, items}` | context menu entries for `instance:<id>` or `chip:<id>` |
| `popup/register` | | `PopupRegister {hwnd}` | treat the window as a Helm popup (the window must belong to the plugin's process) |
| `popup/unregister` | | `PopupRegister {hwnd}` | |
| `event/publish` | | `EventParams` | sent to every subscriber (not back to the sender) |
| `event/subscribe` | | `Subscribe {topics}` | add subscriptions (`*` = all, `prefix.*` = a prefix) |
| `command/register` | | `CommandRegister {commands}` | add commands |
| `command/invoke` | request | `CommandInvoke` → any | call another plugin's command |
| `config/set` | | `ConfigSet {instance?, key, value}` | persist a setting (plugin-wide without `instance`) |
| `settings/schema` | | `SettingsSchema {sections, instance_fields}` | replace the manifest's settings |
| `host/query` | request | `HostQuery {what}` → value | `theme`, `bars`, `schedule`, `env`, `config` or `instances` |
| `log` | | `LogParams {level, message}` | to `%APPDATA%\Helm\log.txt` (`debug` only when dev mode is on) |
| `sound/play` | | `SoundParams {kind}` | the user's `notify` or `signin` sound |

Helm ignores `status/update` and `items/update` for instances that aren't running, and menus for instances the
plugin doesn't own. Chip ids are per plugin; their place on the bar is the `bar_order` key `chip:<plugin>/<chip>`.

### Events

Plugins can publish any topic. Helm publishes:

| topic | payload |
|-------|---------|
| `host.clock_in` | null |
| `host.clock_out` | null |

## Writing a plugin in Rust

Copy `plugins\_template` to `plugins\<id>`, set `id` in `plugin.toml` and the package name in `Cargo.toml` to `<id>`.
Set `[[bin]] name = "helm-<id>"` in `Cargo.toml` and `command = "helm-<id>.exe"` in `plugin.toml`.
Fix the SDK path dependency if the folder is elsewhere.

```rust
#![windows_subsystem = "windows"]
use helm_plugin_sdk::*;

struct Hello { host: Host }

impl Plugin for Hello {
    fn instance_start(&mut self, p: InstanceStart) {
        self.host.status(StatusUpdate { instance: p.instance.id, unread: 1, ..Default::default() });
    }
}

fn main() {
    helm_plugin_sdk::run(|host, _init| Hello { host })
}
```

`run` answers `initialize`, then owns the main thread's Win32 message loop and calls the `Plugin` methods on it,
so plugins can create windows (and WebView2) directly. Every method has a default:

- `subscriptions`, `commands`: returned from `initialize`;
- `instance_start`, `instance_stop`, `open`, `item_action`, `menu_run`, `chip_action`, `settings_action`, `settings_open`;
- `config_changed`, `theme_changed`, `bars_changed`, `schedule_changed` (the `Host` copies are already updated);
- `popup_dismiss`, `event`, `command(c, reply)`, `request` / `notification` (unknown methods);
- `tick` (about once a second) and `shutdown`.

`Host` is a cheap clonable handle: `status`, `items`, `chip`, `remove_chip`, `menu`, `register_popup`, `publish`,
`subscribe`, `register_commands`, `set_config`, `settings_schema`, `play_sound`, `log`/`info`, `request`, `invoke`,
`query`, and the current `plugin_id`, `plugin_dir`, `env`, `theme`, `bars`, `schedule`, `config`, `instances`, `instance(id)`.
Callbacks of `request`/`invoke`/`query` run on the main thread. From another thread, use `host.post(|| ...)` and
`helm_plugin_sdk::with::<MyPlugin>(|p| ...)` to get back to the plugin.

Run the exe with `--standalone` to try it without Helm: it reads Helm's `config.toml` (or the manifest's defaults),
opens the plugin's enabled instances and writes every message it would send to stdout as one JSON line (build it
without `windows_subsystem` or run it from `cargo run -- --standalone` to see them). Requests to the host fail with
`NOT_AVAILABLE`.

### Other languages

Anything that can read stdin and write stdout works: answer `initialize` with
`{"protocol_version": 1, "subscriptions": [], "commands": []}` and handle the methods above. Mark the exe as a GUI
program (or hide its console) so no window flashes up.

## Web plugins (helm-web)

`gmail`, `messenger`, `outlook`, `teams` and `web` use `helm-web`, which runs each instance's page in a WebView2 window
with a persistent profile (`%APPDATA%\Helm\web\<profile>`), a hidden lightweight page while closed, a side panel for
single items, low-memory handling and link routing. A web plugin implements `WebAdapter`:

```rust
use helm_web::{WebAdapter, sdk::InstanceInfo};

struct Site;

impl WebAdapter for Site {
    fn script(&self, _: &InstanceInfo) -> String {
        include_str!("../adapters/site.js").into()
    }
}

fn main() {
    helm_web::run(Site)
}
```

Optional methods: `url`, `hidden_url`, `opts`, `strict_links`, `icon_url`, `panel_selector`, `panel_isolate`,
`panel_width`, `notify_key`, `on_message` (custom `kind|body` page messages), `open_url`, `panel_url`, plus the
plugin hooks `subscriptions`, `commands`, `event`, `command`, `menu_run`, `chip_action`, `settings_action`,
`schedule_changed`, `config_changed`, `started`, `stopped`, `tick`. `helm_web::host()` gives the `Host`.

The adapter script runs in every page and reports through `window.__rt`:

| call | effect |
|------|--------|
| `report(unread, meeting)` | badge count, in-call state |
| `items([{from, title, url, preview}])` | flyout items (first 20) |
| `name(text)` | display name (e.g. the account) |
| `watchSignin()` | flag the instance when the page asks to sign in again |
| `poll(fn, min_ms)` | run `fn` at the user's poll interval |
| `opt(name, default)` | options from `WebAdapter::opts` and the host |
| `title()` | the `(N)` count from the page title |
| `log(text)` | Helm's log (dev mode) |

Users can override an instance's script with `%APPDATA%\Helm\services\<instance id>.js`.

## Host integration smoke test

After building the plugins, run this from `taskbar` with an existing pre-plugin configuration:

```powershell
.\scripts\test-plugins.ps1 -ConfigPath "$env:APPDATA\Helm\config.toml"
```

The script copies the input to a temporary APPDATA directory and runs an opt-in test of the real
Helm host, Slint event loop, and all six plugin executables. It checks migration, the original backup,
settings preservation, reload, WebView2 status/items, RDP items, the Outlook chip, bar models, ping,
mark-read routing, crash/restart isolation, schedule stop/start, and process shutdown.

The desktop and source config are left untouched. Web plugins use `about:blank`, isolated shared
browser data, and deterministic adapter overrides; RDP connections are listed but never launched.
This tests host integration, not authentication or the third-party sites' live DOM adapters.
Successful runs remove their temporary data; failed runs retain logs at the printed path.

## Building

```
cd taskbar
.\scripts\build-plugins.ps1                       # release build of every plugin in plugins\
.\scripts\build-plugins.ps1 -Only teams,gmail     # some of them
.\scripts\build-plugins.ps1 -DebugBuild           # debug build
.\scripts\build-plugins.ps1 -Stage                # also copy to target\<profile>\plugins\<id> beside helm.exe
.\scripts\build-plugins.ps1 -Install              # also copy to %APPDATA%\Helm\plugins\<id>
.\scripts\build-plugins.ps1 -CargoArgs --offline  # extra cargo arguments
```

Without `-Stage`/`-Install`, a Helm built from this repository finds the plugins in `plugins\` and their exes in
`plugins\target`. Staged copies sit beside `helm.exe` and take priority over `plugins\`, so delete
`target\<profile>\plugins` when you go back to working on the sources. Installed copies are used by a Helm that
runs from anywhere else.
