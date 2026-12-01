use super::*;

pub(super) fn read_lines(name: &str) -> Vec<String> {
    config_dir()
        .and_then(|d| std::fs::read_to_string(d.join(name)).ok())
        .map(|t| t.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect())
        .unwrap_or_default()
}

pub(super) fn pairs_from(lines: Vec<String>, primary: &str) -> Vec<Pair> {
    lines
        .into_iter()
        .map(|l| match l.split_once('|') {
            Some((d, e)) => Pair { device: d.into(), exe: e.into() },
            None => Pair { device: primary.into(), exe: l },
        })
        .collect()
}

// Builds the first config.toml from the old txt files (or defaults) and archives those files.
pub(super) fn migrate(primary: &str) -> Config {
    let old = ["pinned.txt", "order.txt", "icon_only.txt", "icon_overrides.txt"];
    let have_old = config_dir().map(|d| old.iter().any(|f| d.join(f).exists())).unwrap_or(false);
    let icon_rules: Vec<IconRule> = read_lines("icon_overrides.txt")
        .into_iter()
        .filter_map(|l| {
            let mut p = l.splitn(3, '|');
            Some(IconRule { exe: p.next()?.trim().into(), title: p.next()?.trim().into(), icon: p.next()?.trim().into() })
        })
        .collect();
    let mut cfg = Config {
        pins: pairs_from(read_lines("pinned.txt"), primary),
        order: pairs_from(read_lines("order.txt"), primary),
        icon_only: read_lines("icon_only.txt").into_iter().map(|l| l.to_lowercase()).collect(),
        icon_rules,
        ..Config::default()
    };
    if !have_old {
        cfg.icon_only = vec!["ferdium.exe".into()];
        cfg.icon_rules = ["cmd.exe", "windowsterminal.exe", "powershell.exe", "pwsh.exe"]
            .iter()
            .map(|e| IconRule { exe: (*e).into(), title: "github copilot".into(), icon: "copilot.ico".into() })
            .collect();
    }
    if let Some(d) = config_dir() {
        for f in old {
            let _ = std::fs::rename(d.join(f), d.join(format!("{f}.migrated")));
        }
    }
    cfg
}


fn legacy_service(id: &str, name: &str, url: &str, group: &str, plugin: &str) -> ServiceCfg {
    let mut settings = toml::Table::new();
    settings.insert("url".into(), url.into());
    settings.insert("profile".into(), "main".into());
    ServiceCfg { id: id.into(), name: name.into(), plugin: plugin.into(), group: group.into(), settings, ..Default::default() }
}

// The services every install had before plugins, when the config never listed its own.
fn legacy_services() -> Vec<ServiceCfg> {
    vec![
        legacy_service("gmail1", "Gmail 1", "https://mail.google.com/mail/u/0/", "personal", "gmail"),
        legacy_service("gmail2", "Gmail 2", "https://mail.google.com/mail/u/1/", "personal", "gmail"),
        legacy_service("gmail3", "Gmail 3", "https://mail.google.com/mail/u/2/", "personal", "gmail"),
        legacy_service("messenger", "Messenger", "https://www.messenger.com/", "personal", "messenger"),
        legacy_service("outlook", "Outlook", "https://outlook.office.com/mail/", "work", "outlook"),
        legacy_service("teams", "Teams", "https://teams.cloud.microsoft/", "work", "teams"),
    ]
}

fn set_missing(t: &mut toml::Table, key: &str, v: Option<impl Into<toml::Value>>) {
    if let Some(v) = v
        && !t.contains_key(key)
    {
        t.insert(key.into(), v.into());
    }
}

// Moves settings from before plugins into services and [plugins.*]. True when anything changed.
pub(super) fn upgrade(cfg: &mut Config) -> bool {
    let mut changed = false;
    for s in cfg.services.iter_mut().flatten() {
        let (url, profile, adapter) = (s.url.take(), s.profile.take(), s.adapter.take());
        if url.is_none() && profile.is_none() && adapter.is_none() && !s.plugin.is_empty() {
            continue;
        }
        changed = true;
        if s.plugin.is_empty() {
            s.plugin = match adapter.as_deref() {
                Some(a @ ("gmail" | "outlook" | "messenger" | "teams")) => a.into(),
                _ => "web".into(),
            };
        }
        set_missing(&mut s.settings, "url", url.filter(|u| !u.is_empty()));
        set_missing(&mut s.settings, "profile", profile.filter(|p| !p.is_empty()));
    }
    let o = &mut cfg.svc;
    let legacy = o.stale_hours.is_some()
        || o.teams_activity.is_some()
        || o.teams_threads.is_some()
        || o.teams_available.is_some()
        || o.avail_start.is_some()
        || o.avail_end.is_some()
        || o.rdp_scripts.is_some()
        || o.rdp_group.is_some()
        || o.rdp_enabled.is_some();
    if !legacy && !changed {
        return false;
    }
    // Every built-in service was there before; removed ones must not come back as "new plugins".
    for id in ["web", "gmail", "messenger", "outlook", "teams", "rdp"] {
        if !o.known_plugins.iter().any(|k| k == id) {
            o.known_plugins.push(id.into());
        }
    }
    if !legacy {
        return changed;
    }
    let messenger = cfg.plugins.entry("messenger".into()).or_default();
    set_missing(messenger, "stale_hours", o.stale_hours.take().map(i64::from));
    let teams = cfg.plugins.entry("teams".into()).or_default();
    set_missing(teams, "activity", o.teams_activity.take());
    set_missing(teams, "threads", o.teams_threads.take());
    set_missing(teams, "available", o.teams_available.take());
    set_missing(teams, "avail_start", o.avail_start.take().map(i64::from));
    set_missing(teams, "avail_end", o.avail_end.take().map(i64::from));
    cfg.plugins.retain(|_, t| !t.is_empty());
    let services = cfg.services.get_or_insert_with(legacy_services);
    let (scripts, group, enabled) = (o.rdp_scripts.take(), o.rdp_group.take(), o.rdp_enabled.take());
    if !services.iter().any(|s| s.plugin == "rdp") {
        let list: Vec<toml::Value> = scripts
            .unwrap_or_default()
            .into_iter()
            .map(|s| {
                let mut t = toml::Table::new();
                t.insert("name".into(), s.name.into());
                t.insert("path".into(), s.path.into());
                toml::Value::Table(t)
            })
            .collect();
        let mut settings = toml::Table::new();
        settings.insert("scripts".into(), toml::Value::Array(list));
        services.push(ServiceCfg {
            id: "rdp".into(),
            name: "Remote Desktop".into(),
            plugin: "rdp".into(),
            group: group.unwrap_or_else(|| "work".into()),
            enabled: enabled.unwrap_or(true),
            settings,
            ..Default::default()
        });
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrades_old_services_and_options() {
        let old = r#"
[svc]
stale_hours = 12
teams_activity = false
avail_start = 7
rdp_group = "personal"
rdp_enabled = true
bar_order = [1, -1, 0]

[[svc.rdp_scripts]]
name = "Office"
path = 'C:\office.rdp'

[[services]]
id = "mail"
name = "Mail"
url = "https://mail.example.com/"
group = "work"
profile = "main"
adapter = "gmail"
enabled = true
flash = false

[[services]]
id = "news"
name = "News"
url = "https://news.example.com/"
"#;
        let mut cfg: Config = toml::from_str(old).unwrap();
        assert_eq!(cfg.svc.bar_order, vec!["group:work", "chip:outlook/meeting", "group:personal"]);
        assert!(upgrade(&mut cfg));
        let s = cfg.services.as_ref().unwrap();
        assert_eq!(s[0].plugin, "gmail");
        assert_eq!(s[0].settings["url"].as_str(), Some("https://mail.example.com/"));
        assert!(!s[0].flash);
        assert_eq!(s[1].plugin, "web");
        assert_eq!(s[2].plugin, "rdp");
        assert_eq!(s[2].group, "personal");
        assert_eq!(s[2].settings["scripts"][0]["path"].as_str(), Some(r"C:\office.rdp"));
        assert_eq!(cfg.plugins["messenger"]["stale_hours"].as_integer(), Some(12));
        assert_eq!(cfg.plugins["teams"]["activity"].as_bool(), Some(false));
        assert_eq!(cfg.plugins["teams"]["avail_start"].as_integer(), Some(7));
        assert!(cfg.svc.known_plugins.iter().any(|k| k == "messenger"));
        // Saved without the old fields, and a second pass changes nothing.
        let text = toml::to_string_pretty(&cfg).unwrap();
        assert!(!text.contains("adapter") && !text.contains("rdp_group") && !text.contains("stale_hours = 12\n[svc]"));
        let mut again: Config = toml::from_str(&text).unwrap();
        assert!(!upgrade(&mut again));
        assert_eq!(again.services.as_ref().unwrap().len(), 3);
        assert_eq!(again.plugins["messenger"]["stale_hours"].as_integer(), Some(12));
    }

    #[test]
    fn old_defaults_become_explicit() {
        let mut cfg: Config = toml::from_str("[svc]\nrdp_enabled = false\n").unwrap();
        assert!(upgrade(&mut cfg));
        let ids: Vec<_> = cfg.services.as_ref().unwrap().iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["gmail1", "gmail2", "gmail3", "messenger", "outlook", "teams", "rdp"]);
        assert!(!cfg.services.as_ref().unwrap()[6].enabled);
    }

    #[test]
    fn fresh_config_is_untouched() {
        let mut cfg = Config::default();
        assert!(!upgrade(&mut cfg));
        assert!(cfg.services.is_none());
    }

    #[test]
    fn legacy_instances_remember_previously_available_plugins() {
        let mut cfg: Config = toml::from_str(r#"
[[services]]
id = "mail"
adapter = "gmail"
url = "https://mail.google.com/mail/u/0/"
enabled = false
"#).unwrap();
        assert!(upgrade(&mut cfg));
        // No legacy [svc] fields: discovery must still not restore removed built-in services.
        for id in ["web", "gmail", "messenger", "outlook", "teams", "rdp"] {
            assert!(cfg.svc.known_plugins.iter().any(|k| k == id), "forgot legacy plugin {id}");
        }
        assert_eq!(cfg.services.as_ref().unwrap().len(), 1);
        assert!(!cfg.services.as_ref().unwrap()[0].enabled);
        assert!(!upgrade(&mut cfg));
    }
}
