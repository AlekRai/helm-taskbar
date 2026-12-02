//! Plugins: every service is a separate program the taskbar starts and talks to over its stdin/stdout
//! (JSON-RPC, see the helm-plugin-protocol crate). This module finds the plugins, runs them, restarts
//! them when they crash and keeps them in sync with the config, theme, bars and schedule.
//!
//! Plugins are folders holding a `plugin.toml`. They are looked up in `plugins` folders next to (or
//! above) the taskbar executable, in `%APPDATA%\Helm\plugins` and in the folders listed in
//! `svc.plugin_dirs`; the first folder with a given plugin id wins.
use crate::prelude::*;
use helm_plugin_protocol as hp;
use hp::{Message, methods};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Instant;

mod host;
mod process;
mod registry;
#[cfg(test)]
mod smoke;

use process::{Proc, Reply};
pub(crate) use registry::*;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const INIT_TIMEOUT: Duration = Duration::from_secs(15);
const PING_EVERY: Duration = Duration::from_secs(30);
// A plugin that ran this long before crashing is restarted without waiting.
const STABLE_AFTER: Duration = Duration::from_secs(60);
const MAX_BACKOFF_S: u64 = 60;

// An installed plugin: its folder, manifest and executable.
#[derive(Clone)]
pub(crate) struct Found {
    pub(crate) manifest: Rc<hp::Manifest>,
    pub(crate) dir: PathBuf,
    pub(crate) exe: Option<PathBuf>,
}

struct Plugin {
    found: Found,
    proc: Option<Proc>,
    // Instances that should run now (set by the services schedule) and those started in the process.
    desired: BTreeMap<String, hp::InstanceInfo>,
    active: BTreeSet<String>,
    // Every configured instance of this plugin: the only ones it may report on.
    owned: HashSet<String>,
    subscriptions: Vec<String>,
    commands: Vec<String>,
    // Settings schema the plugin sent at runtime (replaces the manifest's).
    schema: Option<hp::SettingsSchema>,
    failures: u32,
    retry_at: Option<Instant>,
    error: String,
    // The plugin folder disappeared; dropped once the process is gone.
    removed: bool,
    // What the plugin was last told, to send only changes.
    sent: Sent,
}

#[derive(Default)]
struct Sent {
    config: String,
    theme: String,
    bars: String,
    schedule: String,
}

impl Plugin {
    fn new(found: Found) -> Self {
        Plugin {
            found,
            proc: None,
            desired: BTreeMap::new(),
            active: BTreeSet::new(),
            owned: HashSet::new(),
            subscriptions: Vec::new(),
            commands: Vec::new(),
            schema: None,
            failures: 0,
            retry_at: None,
            error: String::new(),
            removed: false,
            sent: Sent::default(),
        }
    }

    fn id(&self) -> &str {
        &self.found.manifest.id
    }

    // Runs while it has instances to run (or always, for plugins without instances).
    fn wanted(&self, disabled: &[String]) -> bool {
        !self.removed
            && !HELD.with(|h| h.borrow().contains(self.id()))
            && !disabled.iter().any(|d| d == self.id())
            && (!self.desired.is_empty() || self.found.manifest.instances == hp::InstanceMode::None)
    }

    fn ready(&self) -> bool {
        self.proc.as_ref().is_some_and(|p| p.ready && p.stopping.is_none())
    }
}

thread_local! {
    static PLUGINS: RefCell<Vec<Plugin>> = const { RefCell::new(Vec::new()) };
    static FOUND: RefCell<Option<Vec<Found>>> = const { RefCell::new(None) };
    static STARTED: Cell<bool> = const { Cell::new(false) };
    // Plugins kept stopped while their exe is rebuilt.
    static HELD: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

// Keeps one plugin stopped (so its exe can be rebuilt) or lets it run again.
pub(crate) fn hold(id: &str, on: bool) {
    HELD.with(|h| {
        if on {
            h.borrow_mut().insert(id.to_string());
        } else {
            h.borrow_mut().remove(id);
        }
    });
}

pub(crate) fn is_stopped(id: &str) -> bool {
    with_plugin(id, |pl| pl.proc.is_none()).unwrap_or(true)
}

fn with_plugin<R>(id: &str, f: impl FnOnce(&mut Plugin) -> R) -> Option<R> {
    PLUGINS.with(|p| p.borrow_mut().iter_mut().find(|pl| pl.id() == id).map(f))
}

fn with_proc<R>(id: &str, f: impl FnOnce(&mut Proc) -> R) -> Option<R> {
    with_plugin(id, |pl| pl.proc.as_mut().map(f)).flatten()
}

// ---------- discovery ----------

fn roots() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        v.extend(dir.ancestors().take(5).map(|a| a.join("plugins")));
    }
    if let Some(c) = config_dir() {
        v.push(c.join("plugins"));
    }
    v.extend(load_svc().plugin_dirs.iter().map(|d| d.trim()).filter(|d| !d.is_empty()).map(PathBuf::from));
    let mut out: Vec<PathBuf> = Vec::new();
    for r in v {
        if r.is_dir() && !out.contains(&r) {
            out.push(r);
        }
    }
    out
}

fn newest(paths: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    paths.into_iter().filter(|p| p.is_file()).max_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
}

// The executable: next to plugin.toml when installed, else the newest cargo build (of the plugin
// alone or of the workspace holding all plugins).
fn find_exe(dir: &Path, root: &Path, command: &str) -> Option<PathBuf> {
    let direct = dir.join(command);
    if direct.is_file() {
        return Some(direct);
    }
    newest([dir, root].into_iter().flat_map(|b| ["release", "debug"].map(|p| b.join("target").join(p).join(command))))
}

fn read_plugin(dir: &Path, root: &Path) -> Option<Found> {
    let text = std::fs::read_to_string(dir.join("plugin.toml")).ok()?;
    let manifest = match hp::Manifest::parse(&text) {
        Ok(m) => m,
        Err(e) => {
            log(&format!("plugin {}: bad plugin.toml: {e}", dir.display()));
            return None;
        }
    };
    if manifest.id.is_empty() || manifest.id.contains(['/', '\\', ':']) {
        log(&format!("plugin {}: invalid id {:?}", dir.display(), manifest.id));
        return None;
    }
    let exe = find_exe(dir, root, &manifest.command());
    Some(Found { manifest: Rc::new(manifest), dir: dir.to_path_buf(), exe })
}

// Every installed plugin, in search order.
pub(crate) fn discover() -> Vec<Found> {
    let mut out: Vec<Found> = Vec::new();
    for root in roots() {
        let mut found = Vec::new();
        if let Some(f) = read_plugin(&root, root.parent().unwrap_or(&root)) {
            found.push(f);
        } else if let Ok(rd) = std::fs::read_dir(&root) {
            let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
            dirs.sort();
            for d in dirs {
                let name = d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                if name.starts_with(['_', '.']) || name == "target" {
                    continue;
                }
                found.extend(read_plugin(&d, &root));
            }
        }
        for f in found {
            if !out.iter().any(|o| o.manifest.id == f.manifest.id) {
                out.push(f);
            }
        }
    }
    out
}

fn found() -> Vec<Found> {
    FOUND.with(|f| f.borrow_mut().get_or_insert_with(discover).clone())
}

pub(crate) fn manifest(id: &str) -> Option<Rc<hp::Manifest>> {
    found().into_iter().find(|f| f.manifest.id == id).map(|f| f.manifest)
}

// The manifest's icon as a full path (relative names are inside the plugin folder).
fn icon_path(id: &str) -> Option<String> {
    let f = found().into_iter().find(|f| f.manifest.id == id)?;
    let icon = f.manifest.icon.as_deref().filter(|i| !i.is_empty())?;
    let p = Path::new(icon);
    Some(if p.is_absolute() { p.to_path_buf() } else { f.dir.join(p) }.display().to_string())
}

// ---------- config conversion ----------

pub(crate) fn toml_to_json(t: &toml::Table) -> serde_json::Map<String, Value> {
    match serde_json::to_value(t) {
        Ok(Value::Object(m)) => m,
        _ => serde_json::Map::new(),
    }
}

pub(crate) fn json_to_toml_value(v: &Value) -> Option<toml::Value> {
    if v.is_null() { None } else { toml::Value::try_from(v).ok() }
}

pub(crate) fn json_to_toml(m: &serde_json::Map<String, Value>) -> toml::Table {
    m.iter().filter_map(|(k, v)| Some((k.clone(), json_to_toml_value(v)?))).collect()
}

fn default_instances(m: &hp::Manifest) -> Vec<ServiceCfg> {
    m.default_instance
        .iter()
        .map(|d| ServiceCfg {
            id: d.id.clone(),
            name: d.name.clone(),
            plugin: m.id.clone(),
            group: d.group.clone().or_else(|| m.default_group.clone()).unwrap_or_else(|| "personal".into()),
            enabled: d.enabled,
            settings: json_to_toml(&d.settings),
            ..Default::default()
        })
        .collect()
}

// Default instances of every installed plugin (used until the config lists its own).
pub(crate) fn default_services() -> Vec<ServiceCfg> {
    found().iter().flat_map(|f| default_instances(&f.manifest)).collect()
}

// A new instance of a plugin with a free id, for the settings "Add" button.
pub(crate) fn new_instance(plugin: &str) -> Option<ServiceCfg> {
    let m = manifest(plugin)?;
    let list = load_services();
    let base = m.default_instance.first().map(|d| d.id.trim_end_matches(|c: char| c.is_ascii_digit()).to_string()).unwrap_or_else(|| m.id.clone());
    let id = (1..).map(|n| format!("{base}{n}")).find(|id| !list.iter().any(|s| s.id == *id)).unwrap_or_default();
    let mut s = default_instances(&m).into_iter().next().unwrap_or_default();
    s.id = id;
    s.name = m.name.clone();
    s.plugin = m.id.clone();
    if m.default_instance.is_empty() {
        s.group = m.default_group.clone().unwrap_or_else(|| "personal".into());
    }
    let schema = schema(plugin);
    let mut settings = toml_to_json(&s.settings);
    for f in schema.map(|s| s.instance_fields).unwrap_or_default() {
        if !f.default.is_null() && !settings.contains_key(&f.key) {
            settings.insert(f.key.clone(), f.default.clone());
        }
    }
    s.settings = json_to_toml(&settings);
    Some(s)
}

// A newly installed plugin gets its default instances once.
fn adopt_new_plugins(found: &[Found]) {
    let known = load_svc().known_plugins.clone();
    let new: Vec<&Found> = found.iter().filter(|f| !known.contains(&f.manifest.id)).collect();
    if new.is_empty() {
        return;
    }
    let mut list = load_services();
    for f in &new {
        if list.iter().any(|s| s.plugin == f.manifest.id) {
            continue;
        }
        for s in default_instances(&f.manifest) {
            if !list.iter().any(|o| o.id == s.id) {
                list.push(s);
            }
        }
    }
    save_services(list);
    update_svc(|o| o.known_plugins.extend(new.iter().map(|f| f.manifest.id.clone())));
}

// ---------- what plugins are told ----------

fn rgb(c: slint::Color) -> u32 {
    ((c.red() as u32) << 16) | ((c.green() as u32) << 8) | c.blue() as u32
}

pub(crate) fn theme_info() -> hp::ThemeInfo {
    let t = load_theme();
    let dark = crate::theme::parse_color(&t.bar)
        .map(|c| 0.299 * c.red() as f32 + 0.587 * c.green() as f32 + 0.114 * (c.blue() as f32) < 128.0)
        .unwrap_or(true);
    let accent = crate::theme::parse_color(&t.accent).map(rgb).unwrap_or(0x0078d4);
    hp::ThemeInfo { dark, accent }
}

pub(crate) fn bars_info() -> Vec<hp::BarInfo> {
    let mut keys = bar_keys();
    keys.sort();
    keys.into_iter()
        .filter_map(|m| {
            let (r, scale) = with_bar(m, |b| (b.rect, b.scale))?;
            Some(hp::BarInfo {
                monitor: m as i64,
                rect: hp::Rect { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top },
                scale,
                primary: is_primary(m),
            })
        })
        .collect()
}

fn data_dir(id: &str) -> PathBuf {
    config_dir().unwrap_or_default().join("plugin-data").join(id)
}

fn env_of(id: &str, o: &SvcOpts) -> hp::HostEnv {
    hp::HostEnv {
        host_pid: unsafe { GetCurrentProcessId() },
        base_dir: config_dir().unwrap_or_default().display().to_string(),
        data_dir: data_dir(id).display().to_string(),
        low_memory: o.low_memory,
        dev: o.dev,
        poll_ms: o.poll_s.clamp(1, 120) as u64 * 1000,
        panel_widen: o.panel_widen,
        open_in_panel: o.open_in_panel,
    }
}

// The settings schema in effect: what the plugin sent at runtime, else its manifest's.
pub(crate) fn schema(id: &str) -> Option<hp::SettingsSchema> {
    let runtime = with_plugin(id, |pl| pl.schema.clone()).flatten();
    runtime.or_else(|| manifest(id).map(|m| hp::SettingsSchema { sections: m.settings.clone(), instance_fields: m.instance_fields.clone() }))
}

fn with_schema(m: &hp::Manifest, schema: Option<&hp::SettingsSchema>) -> hp::Manifest {
    let mut m = m.clone();
    if let Some(s) = schema {
        m.settings = s.sections.clone();
        m.instance_fields = s.instance_fields.clone();
    }
    m
}

// Plugin-wide settings: declared defaults overlaid with the user's values.
fn config_of(m: &hp::Manifest, schema: Option<&hp::SettingsSchema>) -> serde_json::Map<String, Value> {
    let mut c = with_schema(m, schema).defaults();
    c.extend(toml_to_json(&load_plugin_cfg(&m.id)));
    c
}

pub(crate) fn plugin_config(id: &str) -> serde_json::Map<String, Value> {
    let Some(m) = manifest(id) else { return serde_json::Map::new() };
    let schema = with_plugin(id, |pl| pl.schema.clone()).flatten();
    config_of(&m, schema.as_ref())
}

fn instance_info(m: &hp::Manifest, schema: Option<&hp::SettingsSchema>, s: &ServiceCfg) -> hp::InstanceInfo {
    let mut settings = with_schema(m, schema).instance_defaults();
    settings.extend(toml_to_json(&s.settings));
    hp::InstanceInfo { id: s.id.clone(), name: s.name.clone(), group: s.group.clone(), enabled: s.enabled, settings }
}

fn instances_of(m: &hp::Manifest, schema: Option<&hp::SettingsSchema>, services: &[ServiceCfg]) -> Vec<hp::InstanceInfo> {
    services.iter().filter(|s| s.plugin == m.id).map(|s| instance_info(m, schema, s)).collect()
}

// Everything plugins are kept in sync with, read once per tick.
struct Ctx {
    theme: hp::ThemeInfo,
    bars: Vec<hp::BarInfo>,
    schedule: hp::Schedule,
    services: Vec<ServiceCfg>,
    svc: Rc<SvcOpts>,
}

impl Ctx {
    fn now() -> Self {
        Ctx {
            theme: theme_info(),
            bars: bars_info(),
            schedule: crate::services::schedule_info(),
            services: load_services(),
            svc: load_svc(),
        }
    }
}

fn json<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

// ---------- lifecycle ----------

// Finds the plugins; they start on the next tick (those with instances once the schedule wants them).
pub(crate) fn start() {
    rescan();
    STARTED.with(|s| s.set(true));
}

// Stops every plugin and keeps them stopped (their exes can then be rebuilt), or lets them run again.
pub(crate) fn pause(paused: bool) {
    STARTED.with(|s| s.set(!paused));
    if paused {
        shutdown_all();
    }
}

// Looks for added, changed and removed plugins. Changed ones restart.
pub(crate) fn rescan() {
    let found = discover();
    FOUND.with(|f| *f.borrow_mut() = Some(found.clone()));
    adopt_new_plugins(&found);
    PLUGINS.with(|p| {
        let mut p = p.borrow_mut();
        for pl in p.iter_mut() {
            match found.iter().find(|f| f.manifest.id == pl.id()) {
                Some(f) => {
                    let changed = pl.found.exe != f.exe || pl.found.manifest != f.manifest || pl.found.dir != f.dir;
                    pl.found = f.clone();
                    pl.removed = false;
                    pl.failures = 0;
                    pl.retry_at = None;
                    if changed && let Some(pr) = pl.proc.as_mut().filter(|pr| pr.stopping.is_none()) {
                        pr.shutdown();
                    }
                }
                None => {
                    pl.removed = true;
                    if let Some(pr) = pl.proc.as_mut().filter(|pr| pr.stopping.is_none()) {
                        pr.shutdown();
                    }
                }
            }
        }
        for f in &found {
            if !p.iter().any(|pl| pl.id() == f.manifest.id) {
                p.push(Plugin::new(f.clone()));
            }
        }
    });
}

// Which instances should run; called every tick by the services schedule.
pub(crate) fn sync_instances(desired: &[ServiceCfg]) {
    PLUGINS.with(|p| {
        for pl in p.borrow_mut().iter_mut() {
            let m = pl.found.manifest.clone();
            pl.desired = desired
                .iter()
                .filter(|s| s.plugin == m.id)
                .map(|s| (s.id.clone(), instance_info(&m, pl.schema.as_ref(), s)))
                .collect();
        }
    });
}

// Called every tick: starts, stops, pings and restarts plugins and sends them what changed.
pub(crate) fn tick() {
    if !STARTED.with(|s| s.get()) {
        return;
    }
    let now = Instant::now();
    let disabled = load_svc().disabled_plugins.clone();
    let mut expired: Vec<Reply> = Vec::new();
    let mut dead: Vec<(String, u64)> = Vec::new();
    let mut spawn: Vec<String> = Vec::new();
    PLUGINS.with(|p| {
        let mut p = p.borrow_mut();
        p.retain(|pl| !(pl.removed && pl.proc.is_none()));
        for pl in p.iter_mut() {
            let wanted = pl.wanted(&disabled);
            let id = pl.id().to_string();
            match pl.proc.as_mut() {
                Some(pr) => {
                    expired.extend(pr.take_expired(now));
                    if pr.is_dead() {
                        dead.push((id, pr.generation));
                    } else if let Some(at) = pr.stopping {
                        if now >= at {
                            pr.kill();
                        }
                    } else if !wanted {
                        pr.shutdown();
                    } else if pr.ready && now.duration_since(pr.last_ping) >= PING_EVERY {
                        pr.last_ping = now;
                        let generation = pr.generation;
                        pr.request(
                            methods::PING,
                            Value::Null,
                            REQUEST_TIMEOUT,
                            false,
                            Box::new(move |r| {
                                if r.is_err_and(|e| e.code == hp::TIMEOUT) {
                                    hung(&id, generation);
                                }
                            }),
                        );
                    }
                }
                None => {
                    if wanted && pl.found.exe.is_some() && pl.retry_at.is_none_or(|t| now >= t) {
                        spawn.push(id);
                    }
                }
            }
        }
    });
    for r in expired {
        r(Err(hp::RpcError::new(hp::TIMEOUT, "no answer")));
    }
    for (id, generation) in dead {
        exited(&id, generation);
    }
    if spawn.is_empty() && PLUGINS.with(|p| p.borrow().iter().all(|pl| pl.proc.is_none())) {
        return;
    }
    let ctx = Ctx::now();
    for id in spawn {
        launch(&id, &ctx);
    }
    sync(&ctx);
}

fn launch(id: &str, ctx: &Ctx) {
    with_plugin(id, |pl| {
        let Some(exe) = pl.found.exe.clone() else { return };
        let dir = data_dir(id);
        let _ = std::fs::create_dir_all(&dir);
        let m = pl.found.manifest.clone();
        pl.schema = None;
        pl.subscriptions.clear();
        pl.commands.clear();
        pl.active.clear();
        match Proc::spawn(id, &exe, &pl.found.dir, &m.args, &dir.join("plugin.log")) {
            Ok(mut pr) => {
                let params = hp::InitializeParams {
                    protocol_version: hp::PROTOCOL_VERSION,
                    plugin_id: id.to_string(),
                    plugin_dir: pl.found.dir.display().to_string(),
                    config: config_of(&m, None),
                    instances: instances_of(&m, None, &ctx.services),
                    env: env_of(id, &ctx.svc),
                    theme: ctx.theme,
                    bars: ctx.bars.clone(),
                    schedule: ctx.schedule.clone(),
                };
                pl.sent = Sent {
                    config: json(&hp::ConfigChanged { config: params.config.clone(), instances: params.instances.clone(), env: params.env.clone() }),
                    theme: json(&params.theme),
                    bars: json(&params.bars),
                    schedule: json(&params.schedule),
                };
                let (owner, generation) = (id.to_string(), pr.generation);
                pr.request(methods::INITIALIZE, &params, INIT_TIMEOUT, true, Box::new(move |r| initialized(&owner, generation, r)));
                log(&format!("plugin {id}: started {} (pid {})", exe.display(), pr.pid));
                pl.proc = Some(pr);
            }
            Err(e) => {
                pl.error = e;
                fail(pl, false);
            }
        }
    });
}

fn initialized(owner: &str, generation: u64, r: Result<Value, hp::RpcError>) {
    let r = r.and_then(|v| serde_json::from_value::<hp::InitializeResult>(v).map_err(|e| hp::RpcError::new(hp::INVALID_PARAMS, e.to_string())));
    with_plugin(owner, |pl| {
        let Some(pr) = pl.proc.as_mut().filter(|p| p.generation == generation) else { return };
        match r {
            Ok(res) => {
                if res.protocol_version != hp::PROTOCOL_VERSION {
                    log(&format!("plugin {owner}: speaks protocol {}, host {}", res.protocol_version, hp::PROTOCOL_VERSION));
                }
                for t in res.subscriptions {
                    if !pl.subscriptions.contains(&t) {
                        pl.subscriptions.push(t);
                    }
                }
                for c in res.commands {
                    if !pl.commands.contains(&c) {
                        pl.commands.push(c);
                    }
                }
                pl.error.clear();
                pr.ready = true;
                pr.flush();
            }
            Err(e) => {
                pl.error = format!("initialize failed: {e}");
                log(&format!("plugin {owner}: {}", pl.error));
                pr.kill();
            }
        }
    });
}

// No answer to a ping: the plugin is stuck, so it is killed (and restarted).
fn hung(owner: &str, generation: u64) {
    with_plugin(owner, |pl| {
        if let Some(pr) = pl.proc.as_mut().filter(|p| p.generation == generation) {
            pl.error = "stopped responding".into();
            log(&format!("plugin {owner}: stopped responding, restarting"));
            pr.kill();
        }
    });
}

// Schedules the next start after a crash: 1, 2, 4 ... 60 s.
fn fail(pl: &mut Plugin, was_stable: bool) {
    if was_stable {
        pl.failures = 0;
    }
    pl.failures += 1;
    let wait = (1u64 << (pl.failures - 1).min(6)).min(MAX_BACKOFF_S);
    pl.retry_at = Some(Instant::now() + Duration::from_secs(wait));
}

// The process ended (its pipe closed or it was found dead).
pub(super) fn exited(owner: &str, generation: u64) {
    let mut replies = Vec::new();
    let mut ended = false;
    with_plugin(owner, |pl| {
        let Some(mut pr) = pl.proc.take_if(|p| p.generation == generation) else { return };
        ended = true;
        replies = pr.take_all_replies();
        let code = pr.exit_code();
        pr.kill();
        pl.active.clear();
        if pr.stopping.is_some() {
            pl.failures = 0;
            pl.retry_at = None;
        } else {
            if pl.error.is_empty() {
                pl.error = match code {
                    Some(c) => format!("exited with code {c}"),
                    None => "exited".into(),
                };
            }
            log(&format!("plugin {owner}: {} (see {})", pl.error, data_dir(owner).join("plugin.log").display()));
            fail(pl, pr.started.elapsed() >= STABLE_AFTER);
        }
    });
    if ended {
        registry::clear_plugin(owner);
    }
    for r in replies {
        r(Err(hp::RpcError::new(hp::NOT_AVAILABLE, "plugin exited")));
    }
}

// Starts and stops instances and sends config, theme, bar and schedule changes.
fn sync(ctx: &Ctx) {
    let theme = json(&ctx.theme);
    let bars = json(&ctx.bars);
    let schedule = json(&ctx.schedule);
    PLUGINS.with(|p| {
        for pl in p.borrow_mut().iter_mut() {
            let m = pl.found.manifest.clone();
            let instances = instances_of(&m, pl.schema.as_ref(), &ctx.services);
            pl.owned = instances.iter().map(|i| i.id.clone()).collect();
            let changed = hp::ConfigChanged { config: config_of(&m, pl.schema.as_ref()), instances, env: env_of(&m.id, &ctx.svc) };
            let Some(pr) = pl.proc.as_mut().filter(|pr| pr.stopping.is_none()) else { continue };
            let config = json(&changed);
            if config != pl.sent.config {
                pl.sent.config = config;
                pr.send(Message::notification(methods::CONFIG_CHANGED, &changed));
            }
            if theme != pl.sent.theme {
                pl.sent.theme = theme.clone();
                pr.send(Message::notification(methods::THEME_CHANGED, &ctx.theme));
            }
            if bars != pl.sent.bars {
                pl.sent.bars = bars.clone();
                pr.send(Message::notification(methods::BARS_CHANGED, &ctx.bars));
            }
            if schedule != pl.sent.schedule {
                pl.sent.schedule = schedule.clone();
                pr.send(Message::notification(methods::SCHEDULE_CHANGED, &ctx.schedule));
            }
            let stop: Vec<String> = pl.active.iter().filter(|id| !pl.desired.contains_key(*id)).cloned().collect();
            for id in stop {
                pr.send(Message::notification(methods::INSTANCE_STOP, hp::InstanceRef { id: id.clone() }));
                pl.active.remove(&id);
                registry::clear_instance(&id);
            }
            for (id, info) in &pl.desired {
                if pl.active.insert(id.clone()) {
                    pr.send(Message::notification(methods::INSTANCE_START, hp::InstanceStart { instance: info.clone(), show: false }));
                }
            }
        }
    });
}

// Asks every plugin to exit, then kills those still running.
pub(crate) fn shutdown_all() {
    PLUGINS.with(|p| {
        let mut p = p.borrow_mut();
        for pl in p.iter_mut() {
            if let Some(pr) = pl.proc.as_mut() {
                pr.shutdown();
            }
        }
        let deadline = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < deadline && p.iter_mut().any(|pl| pl.proc.as_mut().is_some_and(|pr| !pr.is_dead())) {
            std::thread::sleep(Duration::from_millis(30));
        }
        for pl in p.iter_mut() {
            if let Some(mut pr) = pl.proc.take() {
                pr.kill();
            }
        }
    });
}

// ---------- talking to plugins ----------

// Whether `pid` is one of the plugin processes (they can't be ended from the taskbar's menus).
pub(crate) fn owns_pid(pid: u32) -> bool {
    pid != 0 && PLUGINS.with(|p| p.borrow().iter().any(|pl| pl.proc.as_ref().is_some_and(|pr| pr.pid == pid)))
}

fn send(pl: &mut Plugin, method: &str, params: impl serde::Serialize, foreground: bool) -> bool {
    let Some(pr) = pl.proc.as_mut().filter(|pr| pr.stopping.is_none()) else { return false };
    if foreground {
        // The plugin may need to bring a window to the front in answer to this click.
        unsafe {
            let _ = AllowSetForegroundWindow(pr.pid);
        }
    }
    pr.send(Message::notification(method, params));
    true
}

// Sends a notification to a plugin.
pub(crate) fn send_to(plugin: &str, method: &str, params: impl serde::Serialize) -> bool {
    with_plugin(plugin, |pl| send(pl, method, params, true)).unwrap_or(false)
}

// Sends to the plugin running an instance.
fn send_instance(instance: &str, method: &str, params: impl serde::Serialize) -> bool {
    PLUGINS.with(|p| {
        let mut p = p.borrow_mut();
        let Some(pl) = p.iter_mut().find(|pl| pl.active.contains(instance)) else { return false };
        send(pl, method, params, true)
    })
}

pub(crate) fn open(instance: &str, target: Option<String>) -> bool {
    send_instance(instance, methods::INSTANCE_OPEN, hp::OpenParams { instance: instance.into(), target, toggle: false })
}

// A taskbar click: the plugin hides its window if it is already showing.
pub(crate) fn open_toggle(instance: &str) -> bool {
    send_instance(instance, methods::INSTANCE_OPEN, hp::OpenParams { instance: instance.into(), target: None, toggle: true })
}

pub(crate) fn item_action(instance: &str, key: &str, action: hp::ItemActionKind, rect: Option<hp::Rect>) -> bool {
    send_instance(instance, methods::ITEM_ACTION, hp::ItemAction { instance: instance.into(), key: key.into(), action, rect })
}

pub(crate) fn instance_menu_run(instance: &str, item: &str) -> bool {
    send_instance(instance, methods::MENU_RUN, hp::MenuRun { target: format!("instance:{instance}"), id: item.into() })
}

pub(crate) fn chip_menu_run(plugin: &str, chip: &str, item: &str) -> bool {
    send_to(plugin, methods::MENU_RUN, hp::MenuRun { target: format!("chip:{chip}"), id: item.into() })
}

pub(crate) fn chip_action(plugin: &str, chip: &str, row: Option<String>, action: &str) -> bool {
    send_to(plugin, methods::CHIP_ACTION, hp::ChipAction { chip: chip.into(), row, action: action.into() })
}

pub(crate) fn settings_action(plugin: &str, action: &str, instance: Option<String>) -> bool {
    send_to(plugin, methods::SETTINGS_ACTION, hp::SettingsAction { action: action.into(), instance })
}

pub(crate) fn settings_open(plugin: &str, instance: Option<String>) -> bool {
    send_to(plugin, methods::SETTINGS_OPEN, hp::SettingsOpen { instance })
}

fn topic_matches(pattern: &str, topic: &str) -> bool {
    pattern == topic || pattern == "*" || pattern.strip_suffix('*').is_some_and(|p| topic.starts_with(p))
}

// Delivers an event to every subscriber except its sender.
fn deliver(from: Option<&str>, e: &hp::EventParams) {
    PLUGINS.with(|p| {
        for pl in p.borrow_mut().iter_mut() {
            if Some(pl.id()) == from || !pl.subscriptions.iter().any(|t| topic_matches(t, &e.topic)) {
                continue;
            }
            send(pl, methods::EVENT, e, false);
        }
    });
}

// Publishes a host event (see `hp::topics`).
pub(crate) fn publish(topic: &str, payload: Value) {
    deliver(None, &hp::EventParams { topic: topic.into(), payload });
}

// Tells plugins with popups on screen to hide them.
pub(crate) fn dismiss_popups() {
    for owner in popup_owners() {
        if !popup_rects_of(&owner).is_empty() {
            with_plugin(&owner, |pl| send(pl, methods::POPUP_DISMISS, Value::Null, false));
        }
    }
}

// ---------- settings ----------

pub(crate) struct PluginView {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) version: String,
    pub(crate) dir: String,
    pub(crate) enabled: bool,
    pub(crate) running: bool,
    pub(crate) pid: u32,
    pub(crate) error: String,
    pub(crate) instances: hp::InstanceMode,
    pub(crate) settings_window: bool,
}

// Installed plugins and their state.
pub(crate) fn list() -> Vec<PluginView> {
    let disabled = load_svc().disabled_plugins.clone();
    let mut out: Vec<PluginView> = found()
        .iter()
        .map(|f| PluginView {
            id: f.manifest.id.clone(),
            name: f.manifest.name.clone(),
            description: f.manifest.description.clone(),
            version: f.manifest.version.clone(),
            dir: f.dir.display().to_string(),
            enabled: !disabled.contains(&f.manifest.id),
            running: false,
            pid: 0,
            error: if f.exe.is_none() { format!("{} not found: build or install the plugin", f.manifest.command()) } else { String::new() },
            instances: f.manifest.instances,
            settings_window: f.manifest.settings_window,
        })
        .collect();
    PLUGINS.with(|p| {
        for pl in p.borrow().iter() {
            if let Some(v) = out.iter_mut().find(|v| v.id == pl.id()) {
                v.running = pl.ready();
                v.pid = pl.proc.as_ref().map_or(0, |pr| pr.pid);
                if !pl.error.is_empty() {
                    v.error = pl.error.clone();
                }
            }
        }
    });
    out
}

pub(crate) fn set_enabled(id: &str, on: bool) {
    update_svc(|o| {
        o.disabled_plugins.retain(|d| d != id);
        if !on {
            o.disabled_plugins.push(id.to_string());
        }
    });
    with_plugin(id, |pl| {
        pl.failures = 0;
        pl.retry_at = None;
        pl.error.clear();
    });
}

// Stops the plugin; the next tick starts it again.
pub(crate) fn restart(id: &str) {
    with_plugin(id, |pl| {
        pl.failures = 0;
        pl.retry_at = None;
        pl.error.clear();
        if let Some(pr) = pl.proc.as_mut().filter(|pr| pr.stopping.is_none()) {
            pr.shutdown();
        }
    });
}

// Sets (or with Null, resets) one plugin-wide setting.
pub(crate) fn set_plugin_value(id: &str, key: &str, value: &Value) {
    let v = json_to_toml_value(value);
    update_plugin_cfg(id, |t| match v {
        Some(v) => {
            t.insert(key.to_string(), v);
        }
        None => {
            t.remove(key);
        }
    });
}

// Sets one setting of an instance.
pub(crate) fn set_instance_value(instance: &str, key: &str, value: &Value) -> bool {
    let mut list = load_services();
    let Some(s) = list.iter_mut().find(|s| s.id == instance) else { return false };
    match json_to_toml_value(value) {
        Some(v) => {
            s.settings.insert(key.to_string(), v);
        }
        None => {
            s.settings.remove(key);
        }
    }
    save_services(list);
    true
}
