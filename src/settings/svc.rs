// Services tab: the configured services (plugin instances), the installed plugins with the
// settings their manifests declare, and the options shared by every service.
use super::*;
use crate::plugins::{self, PluginView};
use crate::ui::{FieldRow, ListRow, PluginRow};
use helm_plugin_protocol as hp;
use serde_json::{Map, Value};

thread_local! {
    static LAST_PLUGINS: RefCell<String> = const { RefCell::new(String::new()) };
}

fn group_index(group: &str) -> i32 {
    match group {
        "personal" => 0,
        "work" => 1,
        _ => 2,
    }
}

fn sched_index(group: &str) -> i32 {
    match group {
        "work" => 1,
        "personal" => 2,
        _ => 0,
    }
}

fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(v))
}

fn letter(name: &str) -> SharedString {
    name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default().into()
}

fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn whole(x: f64) -> bool {
    x.fract() == 0.0
}

// Number fields whose bounds, step and value are whole numbers get a spin box; others a text box.
fn whole_number(min: Option<f64>, max: Option<f64>, step: Option<f64>, v: &Value) -> bool {
    [min, max, step].into_iter().flatten().all(whole) && v.as_f64().is_none_or(whole)
}

fn field_row(f: &hp::Field, values: &Map<String, Value>) -> FieldRow {
    let v = values.get(&f.key).unwrap_or(&f.default);
    let mut r = FieldRow {
        key: f.key.as_str().into(),
        label: if f.label.is_empty() { f.key.as_str() } else { f.label.as_str() }.into(),
        help: f.help.as_str().into(),
        ..Default::default()
    };
    match &f.kind {
        hp::FieldKind::Toggle => {
            r.kind = "toggle".into();
            r.on = v.as_bool().unwrap_or(false);
        }
        hp::FieldKind::Number { min, max, step } => {
            if whole_number(*min, *max, *step, v) {
                r.kind = "number".into();
                r.min = min.unwrap_or(0.0) as i32;
                r.max = max.unwrap_or(1_000_000.0) as i32;
                r.step = step.unwrap_or(1.0).max(1.0) as i32;
                r.num = v.as_f64().unwrap_or(0.0).round() as i32;
            } else {
                r.kind = "decimal".into();
                r.text = value_text(v).into();
            }
        }
        hp::FieldKind::Text { placeholder } | hp::FieldKind::Url { placeholder } => {
            r.kind = if matches!(f.kind, hp::FieldKind::Url { .. }) { "url" } else { "text" }.into();
            r.text = value_text(v).into();
            r.placeholder = placeholder.as_str().into();
        }
        hp::FieldKind::Choice { options } => {
            r.kind = "choice".into();
            r.options = model(options.iter().map(|o| SharedString::from(o.label.as_str())).collect());
            r.current = options.iter().position(|o| &o.value == v).map_or(-1, |i| i as i32);
        }
        hp::FieldKind::HourRange { end_key, end_default } => {
            r.kind = "hours".into();
            r.key2 = end_key.as_str().into();
            r.num = v.as_f64().unwrap_or(0.0) as i32;
            r.num2 = values.get(end_key).unwrap_or(end_default).as_f64().unwrap_or(24.0) as i32;
        }
        hp::FieldKind::File { .. } => {
            r.kind = "file".into();
            r.text = value_text(v).into();
            r.placeholder = "C:\\path\\to\\file".into();
        }
        hp::FieldKind::List { columns } => {
            r.kind = "list".into();
            r.columns = model(columns.iter().map(|c| SharedString::from(if c.label.is_empty() { &c.key } else { &c.label }.as_str())).collect());
            r.col_file = model(columns.iter().map(|c| c.kind == hp::ColumnKind::File).collect());
            let rows = v.as_array().map(Vec::as_slice).unwrap_or_default();
            r.rows = model(
                rows.iter()
                    .map(|row| ListRow {
                        cells: model(columns.iter().map(|c| SharedString::from(value_text(row.get(&c.key).unwrap_or(&Value::Null)))).collect()),
                    })
                    .collect(),
            );
        }
        hp::FieldKind::Button { .. } => r.kind = "button".into(),
        hp::FieldKind::Info => r.kind = "info".into(),
    }
    r
}

fn section_rows(sections: &[hp::Section], values: &Map<String, Value>) -> Vec<FieldRow> {
    let mut out = Vec::new();
    for s in sections {
        if !s.title.is_empty() {
            out.push(FieldRow { kind: "title".into(), label: s.title.as_str().into(), ..Default::default() });
        }
        out.extend(s.fields.iter().map(|f| field_row(f, values)));
    }
    out
}

// An instance's settings: declared defaults overlaid with its own values.
fn instance_values(schema: &hp::SettingsSchema, s: &ServiceCfg) -> Map<String, Value> {
    let mut m = Map::new();
    for f in &schema.instance_fields {
        f.fill_default(&mut m);
    }
    m.extend(plugins::toml_to_json(&s.settings));
    m
}

fn can_add(v: &PluginView, count: usize) -> bool {
    match v.instances {
        hp::InstanceMode::Multi => true,
        hp::InstanceMode::Single => count == 0,
        hp::InstanceMode::None => false,
    }
}

fn status_text(v: &PluginView, count: usize) -> String {
    let state = if !v.enabled {
        "Off".to_string()
    } else if v.running {
        format!("Running (process {})", v.pid)
    } else if v.instances != hp::InstanceMode::None && count == 0 {
        "Not running: no services".to_string()
    } else {
        "Not running".to_string()
    };
    match v.instances {
        hp::InstanceMode::None => state,
        _ => format!("{state} - {count} service{}", if count == 1 { "" } else { "s" }),
    }
}

fn plugins_snapshot(views: &[PluginView]) -> String {
    views.iter().map(|v| format!("{}:{}:{}:{}:{}", v.id, v.enabled, v.running, v.pid, v.error)).collect::<Vec<_>>().join("|")
}

fn plugin_rows(views: &[PluginView], services: &[ServiceCfg]) -> Vec<PluginRow> {
    views
        .iter()
        .map(|v| {
            let count = services.iter().filter(|s| s.plugin == v.id).count();
            let sections = plugins::schema(&v.id).map(|s| s.sections).unwrap_or_default();
            let icon = plugins::plugin_icon(&v.id, 2.0);
            PluginRow {
                id: v.id.as_str().into(),
                name: v.name.as_str().into(),
                description: v.description.as_str().into(),
                version: v.version.as_str().into(),
                dir: v.dir.as_str().into(),
                status: status_text(v, count).into(),
                error: v.error.as_str().into(),
                enabled: v.enabled,
                running: v.running,
                has_icon: icon.is_some(),
                icon: icon.unwrap_or_default(),
                letter: letter(&v.name),
                settings_window: v.settings_window,
                can_add: can_add(v, count),
                fields: model(section_rows(&sections, &plugins::plugin_config(&v.id))),
            }
        })
        .collect()
}

fn service_rows(views: &[PluginView], services: &[ServiceCfg]) -> Vec<SvcRow> {
    services
        .iter()
        .map(|c| {
            let idx = views.iter().position(|v| v.id == c.plugin);
            let schema = plugins::schema(&c.plugin).unwrap_or_default();
            let icon = plugins::icon_of(&c.id, &c.plugin, 2.0);
            SvcRow {
                id: c.id.as_str().into(),
                name: c.name.as_str().into(),
                plugin: c.plugin.as_str().into(),
                plugin_name: idx.map_or(c.plugin.as_str(), |i| views[i].name.as_str()).into(),
                plugin_index: idx.map_or(-1, |i| i as i32),
                group: group_index(&c.group),
                enabled: c.enabled,
                flash: c.flash,
                has_icon: icon.is_some(),
                icon: icon.unwrap_or_default(),
                letter: letter(&c.name),
                fields: model(schema.instance_fields.iter().map(|f| field_row(f, &instance_values(&schema, c))).collect()),
            }
        })
        .collect()
}

pub(super) fn populate_svc(ui: &SettingsWindow) {
    let views = plugins::list();
    let services = load_services();
    ui.set_svc_rows(model(service_rows(&views, &services)));
    ui.set_svc_plugins(model(plugin_rows(&views, &services)));
    LAST_PLUGINS.with(|l| *l.borrow_mut() = plugins_snapshot(&views));
    populate_svc_opts(ui);
}

// Called from the main tick while the window is open: shows plugins starting, stopping and failing.
pub(super) fn sync_plugins(ui: &SettingsWindow) {
    let views = plugins::list();
    let snap = plugins_snapshot(&views);
    if LAST_PLUGINS.with(|l| *l.borrow() == snap) {
        return;
    }
    LAST_PLUGINS.with(|l| *l.borrow_mut() = snap);
    ui.set_svc_plugins(model(plugin_rows(&views, &load_services())));
}

fn populate_svc_opts(ui: &SettingsWindow) {
    let o = load_svc();
    ui.set_svc_opts(SvcOptsUi {
        flash: o.flash,
        sound: o.sound,
        sound_name: o.sound_file.as_str().into(),
        settle: o.flash_settle_s as i32,
        guard: o.hover_guard_ms as i32,
        list: o.mail_list,
        preview: o.mail_preview,
        max: o.mail_max as i32,
        panel: o.open_in_panel,
        widen: o.panel_widen,
        poll: o.poll_s as i32,
        badge: o.badge_max as i32,
        sched_group: sched_index(&o.sched_group),
        days: o.sched_days as i32,
        start: o.sched_start as i32,
        end: o.sched_end as i32,
        low_memory: o.low_memory,
        dev: o.dev,
        signin: o.signin_alert,
        signin_sound_name: o.signin_sound_file.as_str().into(),
    });
}

// Applies an options change to the bars, badges and flashing.
fn edit_svc(f: impl FnOnce(&mut SvcOpts)) {
    update_svc(f);
    crate::theme::apply_theme_all();
    crate::refresh_all();
    relayout();
}

fn edit_services(f: impl FnOnce(&mut Vec<ServiceCfg>)) {
    let mut list = load_services();
    f(&mut list);
    save_services(list);
}

// After services were added, removed, switched or regrouped: start/stop them and redraw the bars.
fn services_changed() {
    crate::services::schedule();
    crate::refresh_all();
    relayout();
}

pub(super) fn wire_svc(ui: &SettingsWindow) {
    wire_svc_rows(ui);
    wire_fields(ui);
    wire_plugins(ui);
    wire_svc_opts(ui);
}

fn wire_svc_rows(ui: &SettingsWindow) {
    let w = ui.as_weak();
    ui.on_svc_row_bool(move |i, key, on| {
        edit_services(|l| {
            if let Some(c) = l.get_mut(i as usize) {
                match key.as_str() {
                    "enabled" => c.enabled = on,
                    _ => c.flash = on,
                }
            }
        });
        services_changed();
        if key == "enabled"
            && let Some(ui) = w.upgrade()
        {
            populate_svc(&ui);
        }
    });
    ui.on_svc_row_text(|i, key, text| {
        if key != "name" {
            return;
        }
        edit_services(|l| {
            if let Some(c) = l.get_mut(i as usize) {
                c.name = text.to_string();
            }
        });
        crate::refresh_all();
    });
    let w = ui.as_weak();
    ui.on_svc_row_group(move |i, g| {
        let group = match g {
            1 => "work",
            2 => "none",
            _ => "personal",
        };
        edit_services(|l| {
            if let Some(c) = l.get_mut(i as usize) {
                c.group = group.into();
            }
        });
        services_changed();
        if let Some(ui) = w.upgrade() {
            populate_svc(&ui);
        }
    });
    let w = ui.as_weak();
    ui.on_svc_row_remove(move |i| {
        edit_services(|l| {
            if (i as usize) < l.len() {
                l.remove(i as usize);
            }
        });
        services_changed();
        if let Some(ui) = w.upgrade() {
            populate_svc(&ui);
        }
    });
}

// The number a number field gets from `text`, clamped to its bounds.
fn number_value(field: &hp::Field, text: &str) -> Option<Value> {
    let x: f64 = text.trim().parse().ok().filter(|x: &f64| x.is_finite())?;
    match &field.kind {
        hp::FieldKind::Number { min, max, step } => {
            let x = x.max(min.unwrap_or(f64::MIN)).min(max.unwrap_or(f64::MAX));
            if whole_number(*min, *max, *step, &Value::from(x)) { Some(Value::from(x as i64)) } else { Some(Value::from(x)) }
        }
        hp::FieldKind::HourRange { .. } => Some(Value::from(x.clamp(0.0, 24.0) as i64)),
        _ => Some(Value::from(x)),
    }
}

fn set_cell(arr: &mut [Value], row: usize, key: &str, text: String) {
    if let Some(r) = arr.get_mut(row) {
        if !r.is_object() {
            *r = Value::Object(Map::new());
        }
        if let Value::Object(o) = r {
            o.insert(key.to_string(), Value::String(text));
        }
    }
}

// A setting changed on a plugin page ("p:<plugin>") or a service page ("i:<instance>").
fn field_edited(ui: &SettingsWindow, scope: &str, key: &str, op: &str, row: usize, col: usize, value: &str) {
    let services = load_services();
    let (plugin, instance) = match scope.split_once(':') {
        Some(("p", id)) => (id.to_string(), None),
        Some(("i", id)) => match services.iter().find(|s| s.id == id) {
            Some(s) => (s.plugin.clone(), Some(s)),
            None => return,
        },
        _ => return,
    };
    let schema = plugins::schema(&plugin).unwrap_or_default();
    let fields: Vec<&hp::Field> = match instance {
        Some(_) => schema.instance_fields.iter().collect(),
        None => schema.sections.iter().flat_map(|s| &s.fields).collect(),
    };
    let Some(field) = fields
        .into_iter()
        .find(|f| f.key == key || matches!(&f.kind, hp::FieldKind::HourRange { end_key, .. } if end_key == key))
    else {
        return;
    };
    let current = match instance {
        Some(s) => instance_values(&schema, s).get(key).cloned().unwrap_or_default(),
        None => plugins::plugin_config(&plugin).get(key).cloned().unwrap_or_default(),
    };
    let set = |v: Value| match instance {
        Some(s) => {
            plugins::set_instance_value(&s.id, key, &v);
        }
        None => plugins::set_plugin_value(&plugin, key, &v),
    };
    let owner = crate::shell::winit_hwnd(ui.window());
    // Edits that change what the page shows rebuild it; typing doesn't (the box would lose focus).
    let mut rebuild = false;
    match (op, &field.kind) {
        ("bool", _) => set(Value::Bool(value == "1")),
        ("num", _) => {
            if let Some(v) = number_value(field, value) {
                set(v);
            }
        }
        ("text", hp::FieldKind::Text { .. }) => set(Value::String(value.to_string())),
        ("text", _) => set(Value::String(value.trim().to_string())),
        ("choice", hp::FieldKind::Choice { options }) => {
            if let Some(o) = options.get(row) {
                set(o.value.clone());
            }
        }
        ("button", hp::FieldKind::Button { action }) => {
            plugins::settings_action(&plugin, action, instance.map(|s| s.id.clone()));
        }
        ("browse", hp::FieldKind::File { filters, .. }) => {
            if let Some(p) = super::profiles::pick_plugin_file(owner, filters, &value_text(&current)) {
                set(Value::String(p.display().to_string()));
                rebuild = true;
            }
        }
        (_, hp::FieldKind::List { columns }) => {
            let mut arr = current.as_array().cloned().unwrap_or_default();
            match op {
                "list-add" => arr.push(Value::Object(columns.iter().map(|c| (c.key.clone(), Value::String(String::new()))).collect())),
                "list-remove" if row < arr.len() => {
                    arr.remove(row);
                }
                "list-edit" => {
                    let Some(c) = columns.get(col) else { return };
                    set_cell(&mut arr, row, &c.key, value.trim().to_string());
                }
                "list-browse" => {
                    let Some(c) = columns.get(col) else { return };
                    let cur = arr.get(row).and_then(|r| r.get(&c.key)).map(value_text).unwrap_or_default();
                    let Some(p) = super::profiles::pick_plugin_file(owner, &c.filters, &cur) else { return };
                    set_cell(&mut arr, row, &c.key, p.display().to_string());
                }
                _ => return,
            }
            set(Value::Array(arr));
            rebuild = op != "list-edit";
        }
        _ => return,
    }
    crate::refresh_all();
    if rebuild {
        populate_svc(ui);
    }
}

fn wire_fields(ui: &SettingsWindow) {
    let w = ui.as_weak();
    ui.on_svc_field(move |scope, key, op, row, col, value| {
        if let Some(ui) = w.upgrade() {
            field_edited(&ui, &scope, &key, &op, row.max(0) as usize, col.max(0) as usize, &value);
        }
    });
}

fn open_folder(dir: &str) {
    let wide = to_wide(dir);
    unsafe {
        ShellExecuteW(None, w!("open"), PCWSTR(wide.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

fn wire_plugins(ui: &SettingsWindow) {
    let w = ui.as_weak();
    ui.on_svc_plugin(move |id, op| {
        let Some(ui) = w.upgrade() else { return };
        match op.as_str() {
            "enable" | "disable" => plugins::set_enabled(&id, op == "enable"),
            "restart" => plugins::restart(&id),
            "open-settings" => {
                plugins::settings_open(&id, None);
                return;
            }
            "open-folder" => {
                if let Some(v) = plugins::list().into_iter().find(|v| v.id == id.as_str()) {
                    open_folder(&v.dir);
                }
                return;
            }
            "add" => {
                let Some(s) = plugins::new_instance(&id) else { return };
                let mut list = load_services();
                list.push(s);
                let page = list.len() as i32 - 1;
                save_services(list);
                services_changed();
                populate_svc(&ui);
                ui.set_svc_page(page);
                return;
            }
            "rescan" => plugins::rescan(),
            _ => return,
        }
        services_changed();
        populate_svc(&ui);
    });
}

fn wire_svc_opts(ui: &SettingsWindow) {
    ui.on_svc_opt_bool(|key, on| {
        edit_svc(|o| match key.as_str() {
            "flash" => o.flash = on,
            "sound" => o.sound = on,
            "mail_list" => o.mail_list = on,
            "mail_preview" => o.mail_preview = on,
            "open_in_panel" => o.open_in_panel = on,
            "panel_widen" => o.panel_widen = on,
            "low_memory" => o.low_memory = on,
            "dev" => o.dev = on,
            "signin_alert" => o.signin_alert = on,
            _ => {}
        });
    });
    ui.on_svc_opt_int(|key, v| {
        let v = v.max(0) as u32;
        edit_svc(|o| match key.as_str() {
            "flash_settle" => o.flash_settle_s = v.min(300),
            "hover_guard" => o.hover_guard_ms = v.min(3000),
            "mail_max" => o.mail_max = v.clamp(1, 20),
            "poll" => o.poll_s = v.clamp(1, 120),
            "badge_max" => o.badge_max = v.clamp(1, 99),
            "sched_group" => o.sched_group = ["", "work", "personal"][v.min(2) as usize].into(),
            "sched_start" => o.sched_start = v.min(23),
            "sched_end" => o.sched_end = v.min(24),
            _ => {}
        });
        if key == "sched_group" || key == "sched_start" || key == "sched_end" {
            crate::services::schedule();
        }
    });
    ui.on_svc_opt_day(|day, on| {
        edit_svc(|o| {
            let bit = 1u32 << (day as u32 % 7);
            if on {
                o.sched_days |= bit;
            } else {
                o.sched_days &= !bit;
            }
        });
        crate::services::schedule();
    });
    let w = ui.as_weak();
    ui.on_svc_sound(move |action| {
        let Some(ui) = w.upgrade() else { return };
        let signin = action >= 10;
        let (stem, action) = if signin { ("signin", action - 10) } else { ("notify", action) };
        match action {
            0 => {
                let owner = crate::shell::winit_hwnd(ui.window());
                let Some(src) = super::profiles::pick_sound(owner) else { return };
                let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("wav").to_lowercase();
                let name = format!("{stem}.{ext}");
                let Some(dir) = crate::config::config_dir() else { return };
                if let Some(old) = std::fs::read_dir(&dir).ok().into_iter().flatten().flatten().find(|e| e.file_name().to_string_lossy().starts_with(&format!("{stem}."))) {
                    let _ = std::fs::remove_file(old.path());
                }
                if std::fs::copy(&src, dir.join(&name)).is_ok() {
                    edit_svc(|o| if signin { o.signin_sound_file = name } else { o.sound_file = name });
                    if signin { crate::services::signin_sound() } else { crate::services::notify_sound() }
                }
            }
            1 => {
                if signin {
                    crate::services::signin_sound()
                } else {
                    crate::services::notify_sound()
                }
            }
            _ => edit_svc(|o| if signin { o.signin_sound_file.clear() } else { o.sound_file.clear() }),
        }
        populate_svc_opts(&ui);
    });
    let w = ui.as_weak();
    ui.on_svc_reset(move || {
        edit_svc(|o| {
            // Only the options on this page: plugin lists, bar order and known plugins stay.
            let d = SvcOpts::default();
            o.flash = d.flash;
            o.sound = d.sound;
            o.sound_file = d.sound_file;
            o.signin_alert = d.signin_alert;
            o.signin_sound_file = d.signin_sound_file;
            o.flash_settle_s = d.flash_settle_s;
            o.hover_guard_ms = d.hover_guard_ms;
            o.mail_list = d.mail_list;
            o.mail_preview = d.mail_preview;
            o.mail_max = d.mail_max;
            o.open_in_panel = d.open_in_panel;
            o.panel_widen = d.panel_widen;
            o.poll_s = d.poll_s;
            o.badge_max = d.badge_max;
            o.sched_group = d.sched_group;
            o.sched_days = d.sched_days;
            o.sched_start = d.sched_start;
            o.sched_end = d.sched_end;
            o.low_memory = d.low_memory;
            o.dev = d.dev;
        });
        crate::services::schedule();
        if let Some(ui) = w.upgrade() {
            populate_svc_opts(&ui);
        }
    });
}
