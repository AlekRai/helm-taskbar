use crate::prelude::*;
use serde::{Deserialize, Serialize};
use std::time::SystemTime;

mod accessors;
mod migrate;
mod profiles;

pub(crate) use accessors::*;
use migrate::*;
pub(crate) use profiles::*;


#[derive(Serialize, Deserialize, Clone, Default)]
struct Pair {
    device: String,
    exe: String,
}

#[derive(Serialize, Deserialize, Clone, Default)]
struct IconRule {
    exe: String,
    title: String,
    icon: String,
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
#[serde(default)]
pub(crate) struct TitleRule {
    // Exe name, or empty / "*" for every app.
    pub(crate) exe: String,
    // How `text` is matched against the title: contains, starts, ends, equals.
    pub(crate) when: String,
    pub(crate) text: String,
    // What happens: remove (the matched text), replace (the matched text with `value`), set (the whole name to `value`).
    pub(crate) action: String,
    pub(crate) value: String,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub(crate) struct WinRec {
    pub(crate) exe: String,
    pub(crate) title: String,
    pub(crate) hwnd: isize,
    pub(crate) pid: u32,
    pub(crate) rank: usize,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub(crate) struct ThemeCfg {
    // Colors are "#rrggbb" or "#rrggbbaa".
    pub(crate) accent: String,
    pub(crate) bar: String,
    pub(crate) hover: String,
    pub(crate) pressed: String,
    pub(crate) selected: String,
    pub(crate) selected_hover: String,
    pub(crate) running_dot: String,
    pub(crate) text: String,
    pub(crate) text_dim: String,
    pub(crate) popup: String,
    pub(crate) popup_border: String,
    pub(crate) button_radius: f32,
    pub(crate) animation_ms: u32,
    pub(crate) clock_24h: bool,
}

impl Default for ThemeCfg {
    fn default() -> Self {
        let s = |v: &str| v.to_string();
        ThemeCfg {
            accent: s("#4ca0ff"),
            bar: s("#18181c"),
            hover: s("#24242a"),
            pressed: s("#1e1e23"),
            selected: s("#2c2c34"),
            selected_hover: s("#36363f"),
            running_dot: s("#6e6e7a"),
            text: s("#f0f0f0"),
            text_dim: s("#7c7c88"),
            popup: s("#202024"),
            popup_border: s("#3a3a42"),
            button_radius: 4.0,
            animation_ms: 120,
            clock_24h: true,
        }
    }
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub(crate) struct UiCfg {
    // Tray tooltip delay; 0 turns tooltips off.
    pub(crate) tip_delay_ms: u32,
    // Delay before hovering an app button shows its window preview; 0 turns previews off.
    pub(crate) preview_delay_ms: u32,
    pub(crate) tray_cols: u32,
    pub(crate) show_calendar: bool,
    pub(crate) show_mixer: bool,
    pub(crate) show_bluetooth: bool,
    pub(crate) show_wifi: bool,
    pub(crate) mixer_hide_system: bool,
    // Lowercase exe names left out of the volume mixer.
    pub(crate) mixer_hidden: Vec<String>,
    // Popup animations: 0 off, 1 fast, 2 normal, 3 slow.
    pub(crate) anim_mode: u32,
    pub(crate) clock_seconds: bool,
    // 0 none, 1 short (12 Oct), 2 long (Mon 12 Oct).
    pub(crate) clock_date: u32,
    pub(crate) icon_size: u32,
    // 0 matches the Windows taskbar height.
    pub(crate) bar_height: u32,
}

impl Default for UiCfg {
    fn default() -> Self {
        UiCfg {
            tip_delay_ms: 450,
            preview_delay_ms: 450,
            tray_cols: 5,
            show_calendar: true,
            show_mixer: true,
            show_bluetooth: true,
            show_wifi: true,
            mixer_hide_system: false,
            mixer_hidden: Vec::new(),
            anim_mode: 2,
            clock_seconds: false,
            clock_date: 0,
            icon_size: 22,
            bar_height: 0,
        }
    }
}

impl UiCfg {
    // Multiplier for popup animation durations; 0 means no animation.
    pub(crate) fn anim_scale(&self) -> f32 {
        match self.anim_mode {
            0 => 0.0,
            1 => 0.5,
            3 => 2.0,
            _ => 1.0,
        }
    }
}

// One service instance: the plugin that runs it, where it shows on the bar, and its own settings.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub(crate) struct ServiceCfg {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) plugin: String,
    // "personal" or "work": which bar group the service belongs to.
    pub(crate) group: String,
    pub(crate) enabled: bool,
    // Flash the bar button when this service gets something new.
    pub(crate) flash: bool,
    // The plugin's per-instance settings (its manifest's instance_fields).
    pub(crate) settings: toml::Table,
    // Before plugins every service was a web page: these move into `plugin` and `settings` on load.
    #[serde(skip_serializing)]
    pub(super) url: Option<String>,
    #[serde(skip_serializing)]
    pub(super) profile: Option<String>,
    #[serde(skip_serializing)]
    pub(super) adapter: Option<String>,
}

impl Default for ServiceCfg {
    fn default() -> Self {
        ServiceCfg {
            id: String::new(),
            name: String::new(),
            plugin: String::new(),
            group: "personal".into(),
            enabled: true,
            flash: true,
            settings: toml::Table::new(),
            url: None,
            profile: None,
            adapter: None,
        }
    }
}

// A Remote Desktop connect script (only read from old configs; now the rdp plugin's "scripts").
#[derive(Serialize, Deserialize, Clone, PartialEq, Default)]
pub(crate) struct RdpScript {
    pub(crate) name: String,
    pub(crate) path: String,
}

// Old configs saved the bar order as numbers: -1 = meeting chip, 0/1 = group.
fn bar_order_compat<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Key {
        Old(i64),
        New(String),
    }
    let keys = Vec::<Key>::deserialize(d)?;
    Ok(keys
        .into_iter()
        .map(|k| match k {
            Key::New(s) => s,
            Key::Old(-1) => "chip:outlook/meeting".into(),
            Key::Old(1) => "group:work".into(),
            Key::Old(_) => "group:personal".into(),
        })
        .collect())
}

// Options shared by every service plugin (see the Services settings tab).
#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
pub(crate) struct SvcOpts {
    // Flash a service (and its new items) when something new arrives.
    pub(crate) flash: bool,
    // Play the Windows notification sound when new mail arrives.
    pub(crate) sound: bool,
    // Custom sound (wav, mp3, ...) kept in the config folder; empty uses the Windows sound.
    pub(crate) sound_file: String,
    // Sound when a service's session expires (sign-in needed); the custom file, else the alert sound above.
    pub(crate) signin_alert: bool,
    pub(crate) signin_sound_file: String,
    // Seconds after a service starts during which already-present items don't count as new.
    pub(crate) flash_settle_s: u32,
    // An item list ignores hover for this long after opening.
    pub(crate) hover_guard_ms: u32,
    // Clicking a service lists its unread items instead of opening it.
    pub(crate) mail_list: bool,
    pub(crate) mail_preview: bool,
    pub(crate) mail_max: u32,
    // Clicking an item shows it in the panel next to the list instead of the full window.
    pub(crate) open_in_panel: bool,
    pub(crate) panel_widen: bool,
    // Seconds between unread checks (passed to plugins as poll_ms).
    pub(crate) poll_s: u32,
    // Largest count a badge shows before turning into "N+".
    pub(crate) badge_max: u32,
    // Group that only runs in the schedule: "work", "personal" or "".
    pub(crate) sched_group: String,
    // Bit n = weekday n (0 = Sunday).
    pub(crate) sched_days: u32,
    pub(crate) sched_start: u32,
    pub(crate) sched_end: u32,
    // Lighter plugins (software rendering, shared renderers, trimmed hidden pages); applies at next start.
    pub(crate) low_memory: bool,
    // DevTools ports and plugin logging; applies at next start.
    pub(crate) dev: bool,
    // Left-to-right order of the bar's service strip: "group:<key>" or "chip:<plugin>/<chip>".
    #[serde(deserialize_with = "bar_order_compat")]
    pub(crate) bar_order: Vec<String>,
    // Plugin ids that are installed but not started.
    pub(crate) disabled_plugins: Vec<String>,
    // Extra folders searched for plugins (each holds one folder per plugin).
    pub(crate) plugin_dirs: Vec<String>,
    // Plugins seen before: a newly installed plugin adds its default instances once.
    pub(crate) known_plugins: Vec<String>,
    // Options that moved into plugins; read from old configs and dropped on save.
    #[serde(skip_serializing)]
    pub(super) stale_hours: Option<u32>,
    #[serde(skip_serializing)]
    pub(super) teams_activity: Option<bool>,
    #[serde(skip_serializing)]
    pub(super) teams_threads: Option<bool>,
    #[serde(skip_serializing)]
    pub(super) teams_available: Option<bool>,
    #[serde(skip_serializing)]
    pub(super) avail_start: Option<u32>,
    #[serde(skip_serializing)]
    pub(super) avail_end: Option<u32>,
    #[serde(skip_serializing)]
    pub(super) rdp_scripts: Option<Vec<RdpScript>>,
    #[serde(skip_serializing)]
    pub(super) rdp_group: Option<String>,
    #[serde(skip_serializing)]
    pub(super) rdp_enabled: Option<bool>,
}

impl Default for SvcOpts {
    fn default() -> Self {
        SvcOpts {
            flash: true,
            sound: true,
            sound_file: String::new(),
            signin_alert: true,
            signin_sound_file: String::new(),
            flash_settle_s: 20,
            hover_guard_ms: 700,
            mail_list: true,
            mail_preview: true,
            mail_max: 20,
            open_in_panel: true,
            panel_widen: true,
            poll_s: 3,
            badge_max: 9,
            sched_group: "work".into(),
            sched_days: 0b0111110,
            sched_start: 6,
            sched_end: 17,
            low_memory: true,
            dev: false,
            bar_order: Vec::new(),
            disabled_plugins: Vec::new(),
            plugin_dirs: Vec::new(),
            known_plugins: Vec::new(),
            stale_hours: None,
            teams_activity: None,
            teams_threads: None,
            teams_available: None,
            avail_start: None,
            avail_end: None,
            rdp_scripts: None,
            rdp_group: None,
            rdp_enabled: None,
        }
    }
}
#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub(crate) struct MonitorCfg {
    pub(crate) device: String,
    pub(crate) show_labels: bool,
    pub(crate) show_clock: bool,
    pub(crate) show_start: bool,
    // Tray, language and clock on the left edge instead of the right.
    pub(crate) tray_left: bool,
    // Language button and tray icons; unset means "only on the primary monitor".
    pub(crate) show_lang: Option<bool>,
    pub(crate) show_tray: Option<bool>,
    // Service group buttons; unset means like the tray.
    pub(crate) show_services: Option<bool>,
}

impl MonitorCfg {
    pub(crate) fn lang_on(&self, primary: bool) -> bool {
        self.show_lang.unwrap_or(primary)
    }
    pub(crate) fn tray_on(&self, primary: bool) -> bool {
        self.show_tray.unwrap_or(primary)
    }
    pub(crate) fn services_on(&self, primary: bool) -> bool {
        self.show_services.unwrap_or_else(|| self.tray_on(primary))
    }
}

impl Default for MonitorCfg {
    fn default() -> Self {
        MonitorCfg {
            device: String::new(),
            show_labels: true,
            show_clock: true,
            show_start: true,
            tray_left: false,
            show_lang: None,
            show_tray: None,
            show_services: None,
        }
    }
}

// Everything user-configurable lives in %APPDATA%\Helm\config.toml.
#[derive(Serialize, Deserialize, Clone, Default)]
struct Config {
    // Start menu pinned apps (shell parsing names), in display order.
    #[serde(default)]
    start_pins: Vec<String>,
    #[serde(default)]
    theme: ThemeCfg,
    #[serde(default)]
    ui: UiCfg,
    #[serde(default)]
    svc: SvcOpts,
    // Per-monitor options, keyed by device name.
    #[serde(default)]
    monitors: Vec<MonitorCfg>,
    // Order of windows of the same app, so it survives taskbar (and app) restarts.
    #[serde(default)]
    windows: Vec<WinRec>,
    // Apps pinned per monitor device.
    #[serde(default)]
    pins: Vec<Pair>,
    // Remembered button order per monitor; an exe appears once per window of that app.
    #[serde(default)]
    order: Vec<Pair>,
    // Lowercase exe names shown without a label.
    #[serde(default)]
    icon_only: Vec<String>,
    // Lowercase exe names of tray icons kept in the overflow flyout instead of the bar.
    #[serde(default)]
    tray_overflow: Vec<String>,
    // Icon override: exe (or "*") + case-insensitive title substring -> .ico path (relative to the icons folder).
    #[serde(default)]
    icon_rules: Vec<IconRule>,
    // Rename rules for the window titles shown on the bar, applied in order.
    #[serde(default)]
    title_rules: Vec<TitleRule>,
    // Service instances; unset means each installed plugin's default instances.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    services: Option<Vec<ServiceCfg>>,
    // Plugin-wide settings, keyed by plugin id (each plugin's manifest `settings`).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    plugins: std::collections::BTreeMap<String, toml::Table>,
}

struct Store {
    cfg: Config,
    // Shared snapshots handed out by load_ui/load_theme; rebuilt whenever cfg changes.
    ui: std::rc::Rc<UiCfg>,
    theme: std::rc::Rc<ThemeCfg>,
    svc: std::rc::Rc<SvcOpts>,
    // Modification time of the file as we last read or wrote it, to spot outside edits.
    stamp: Option<SystemTime>,
}

impl Store {
    fn new(cfg: Config, stamp: Option<SystemTime>) -> Self {
        let mut s = Store { ui: Default::default(), theme: Default::default(), svc: Default::default(), cfg, stamp };
        s.refresh();
        s
    }

    fn refresh(&mut self) {
        self.ui = std::rc::Rc::new(self.cfg.ui.clone());
        self.theme = std::rc::Rc::new(self.cfg.theme.clone());
        self.svc = std::rc::Rc::new(self.cfg.svc.clone());
    }
}

thread_local! {
    static STORE: RefCell<Option<Store>> = const { RefCell::new(None) };
}

pub(crate) fn config_dir() -> Option<PathBuf> {
    let appdata = PathBuf::from(std::env::var_os("APPDATA")?);
    let (new, old) = (appdata.join("Helm"), appdata.join("rust_taskbar"));
    // The app used to be called rust_taskbar: carry its settings and logins over once.
    if !new.exists() && old.exists() && std::fs::rename(&old, &new).is_err() {
        return Some(old);
    }
    Some(new)
}

fn config_file() -> Option<PathBuf> {
    config_dir().map(|d| d.join("config.toml"))
}

fn stamp_of(path: &PathBuf) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn write_cfg(cfg: &Config) -> Option<SystemTime> {
    let path = config_file()?;
    let _ = std::fs::create_dir_all(path.parent()?);
    let text = toml::to_string_pretty(cfg).ok()?;
    if let Err(e) = std::fs::write(&path, text) {
        log(&format!("config: could not write {}: {e}", path.display()));
        return None;
    }
    stamp_of(&path)
}

// Keeps the file from before its first upgrade so an older Helm build can still be restored.
fn backup_before_upgrade(path: &std::path::Path) {
    let backup = path.with_file_name("config.pre-plugins.toml");
    if !backup.exists()
        && let Err(e) = std::fs::copy(path, &backup)
    {
        log(&format!("config: could not back up {}: {e}", path.display()));
    }
}

fn upgrade_and_write(cfg: &mut Config, path: &std::path::Path, stamp: Option<SystemTime>) -> Option<SystemTime> {
    if !upgrade(cfg) {
        return stamp;
    }
    backup_before_upgrade(path);
    write_cfg(cfg)
}

fn load_cfg(primary: &str) -> Store {
    let path = config_file();
    if let Some(p) = &path
        && let Ok(text) = std::fs::read_to_string(p) {
            match toml::from_str::<Config>(&text) {
                Ok(mut cfg) => {
                    let stamp = upgrade_and_write(&mut cfg, p, stamp_of(p));
                    return Store::new(cfg, stamp);
                }
                // Keep running with the in-memory defaults if the user's file has a syntax error.
                Err(e) => {
                    log(&format!("config: {} is invalid, using defaults: {e}", p.display()));
                    return Store::new(Config::default(), stamp_of(p));
                }
            }
        }
    let cfg = migrate(primary);
    let stamp = write_cfg(&cfg);
    Store::new(cfg, stamp)
}

fn with_store<R>(f: impl FnOnce(&mut Store) -> R) -> R {
    STORE.with(|s| {
        let mut s = s.borrow_mut();
        let store = s.get_or_insert_with(|| load_cfg(&primary_device_name()));
        f(store)
    })
}

fn primary_device_name() -> String {
    unsafe { monitor_device(MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)) }
}

fn mutate(f: impl FnOnce(&mut Config)) {
    with_store(|st| {
        f(&mut st.cfg);
        st.stamp = write_cfg(&st.cfg);
        st.refresh();
    });
}

// True when config.toml was edited by hand since we last touched it; the new values are then reloaded.
pub(crate) fn reload_if_changed() -> bool {
    let Some(path) = config_file() else { return false };
    let now = stamp_of(&path);
    let changed = with_store(|st| now.is_some() && now != st.stamp);
    if !changed {
        return false;
    }
    let Ok(text) = std::fs::read_to_string(&path) else { return false };
    let Ok(mut cfg) = toml::from_str::<Config>(&text) else { return false };
    let now = upgrade_and_write(&mut cfg, &path, now);
    with_store(|st| {
        st.cfg = cfg;
        st.stamp = now;
        st.refresh();
    });
    true
}

// Pushes the current config into State. Layout is rebuilt by the next refresh.
pub(crate) fn apply_to_state() {
    let (pins, layout, icon_only, rules) = (load_pins(), load_order(), load_icon_only(), load_icon_rules());
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.pinned = pins;
        s.layout = layout;
        s.icon_only = icon_only;
        s.icon_rules = rules;
        s.title_rules = load_title_rules();
        s.saved_windows = load_windows();
    });
}
