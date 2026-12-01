// --standalone: runs the plugin without Helm, from Helm's config.toml and the plugin's manifest.
use crate::host::Job;
use crate::*;
use std::path::PathBuf;

fn plugin_dir() -> PathBuf {
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)).unwrap_or_default();
    if exe_dir.join("plugin.toml").exists() {
        return exe_dir;
    }
    // `cargo run -- --standalone` runs from the target folder.
    std::env::var("CARGO_MANIFEST_DIR").map(PathBuf::from).unwrap_or(exe_dir)
}

fn to_json(v: &toml::Value) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

fn merged(defaults: Map<String, Value>, user: Option<&Value>) -> Map<String, Value> {
    let mut m = defaults;
    if let Some(Value::Object(u)) = user {
        for (k, v) in u {
            m.insert(k.clone(), v.clone());
        }
    }
    m
}

pub(crate) fn start(host: &Host) {
    let dir = plugin_dir();
    let manifest = std::fs::read_to_string(dir.join("plugin.toml"))
        .map_err(|e| e.to_string())
        .and_then(|t| Manifest::parse(&t))
        .unwrap_or_else(|e| {
            host.log(LogLevel::Error, &format!("plugin.toml in {}: {e}", dir.display()));
            std::process::exit(2)
        });
    let base = std::env::var("APPDATA").map(|a| PathBuf::from(a).join("Helm")).unwrap_or_default();
    let cfg: toml::Table = std::fs::read_to_string(base.join("config.toml")).ok().and_then(|t| t.parse().ok()).unwrap_or_default();
    let user = cfg.get("plugins").and_then(|p| p.get(&manifest.id)).map(to_json);
    let config = merged(manifest.defaults(), user.as_ref());
    let svc = cfg.get("svc").map(to_json).unwrap_or(Value::Null);
    let flag = |k: &str, d: bool| svc.get(k).and_then(Value::as_bool).unwrap_or(d);
    let group = manifest.default_group.clone().unwrap_or_else(|| "personal".into());
    let mut instances: Vec<InstanceInfo> = cfg
        .get("services")
        .and_then(|s| s.as_array())
        .into_iter()
        .flatten()
        .map(to_json)
        .filter(|s| s.get("plugin").and_then(Value::as_str) == Some(manifest.id.as_str()))
        .map(|s| InstanceInfo {
            id: s.get("id").and_then(Value::as_str).unwrap_or_default().into(),
            name: s.get("name").and_then(Value::as_str).unwrap_or_default().into(),
            group: s.get("group").and_then(Value::as_str).unwrap_or(&group).into(),
            enabled: s.get("enabled").and_then(Value::as_bool).unwrap_or(true),
            settings: merged(manifest.instance_defaults(), s.get("settings")),
        })
        .collect();
    if instances.is_empty() {
        instances = manifest
            .default_instance
            .iter()
            .map(|d| InstanceInfo {
                id: d.id.clone(),
                name: d.name.clone(),
                group: d.group.clone().unwrap_or_else(|| group.clone()),
                enabled: d.enabled,
                settings: merged(manifest.instance_defaults(), Some(&Value::Object(d.settings.clone()))),
            })
            .collect();
    }
    let data_dir = base.join("plugin-data").join(&manifest.id);
    let _ = std::fs::create_dir_all(&data_dir);
    let init = InitializeParams {
        protocol_version: PROTOCOL_VERSION,
        plugin_id: manifest.id.clone(),
        plugin_dir: dir.to_string_lossy().into(),
        config,
        instances: instances.clone(),
        env: HostEnv {
            host_pid: 0,
            base_dir: base.to_string_lossy().into(),
            data_dir: data_dir.to_string_lossy().into(),
            low_memory: flag("low_memory", true),
            dev: true,
            poll_ms: svc.get("poll_s").and_then(Value::as_u64).unwrap_or(3) * 1000,
            panel_widen: flag("panel_widen", false),
            open_in_panel: flag("open_in_panel", false),
        },
        theme: ThemeInfo { dark: true, accent: 0x4cc2ff },
        bars: Vec::new(),
        schedule: Schedule { group: "work".into(), days: 0b0111110, start: 6, end: 17, ..Default::default() },
    };
    host.0.push(Job::Msg(Message::request(0, methods::INITIALIZE, init)));
    for instance in instances.into_iter().filter(|i| i.enabled) {
        host.0.push(Job::Msg(Message::notification(methods::INSTANCE_START, InstanceStart { instance, show: true })));
    }
}
