use super::*;

const IDS: [&str; 6] = ["gmail", "messenger", "outlook", "rdp", "teams", "web"];

// Runs in its own test process with APPDATA redirected by scripts\test-plugins.ps1.
#[test]
#[ignore = "requires built plugins and isolated APPDATA; use scripts\\test-plugins.ps1"]
fn legacy_config_host_smoke() {
    let root = PathBuf::from(std::env::var_os("HELM_PLUGIN_SMOKE_ROOT").expect("use scripts\\test-plugins.ps1"));
    let base = config_dir().unwrap();
    assert_eq!(base.canonicalize().unwrap(), root.join("Helm").canonicalize().unwrap());
    let path = base.join("config.toml");
    let original = std::fs::read_to_string(&path).unwrap();
    let legacy: toml::Table = toml::from_str(&original).unwrap();
    let mut instances = load_services();
    let migrated = std::fs::read_to_string(&path).unwrap();
    assert_ne!(original, migrated, "the input must be a legacy config");
    assert_eq!(std::fs::read_to_string(base.join("config.pre-plugins.toml")).unwrap(), original);
    let saved: toml::Table = toml::from_str(&migrated).unwrap();
    for key in ["theme", "ui", "monitors", "pins", "order", "icon_only", "tray_overflow", "title_rules"] {
        if let Some(value) = legacy.get(key) {
            // Defaults may be added to tables, but existing values must survive.
            assert_subset(value, &saved[key]);
        }
    }
    for old in legacy.get("services").and_then(toml::Value::as_array).into_iter().flatten() {
        let id = old["id"].as_str().unwrap();
        let service = instances.iter().find(|s| s.id == id).expect("legacy instance lost");
        let adapter = old.get("adapter").and_then(toml::Value::as_str).unwrap_or("generic");
        assert_eq!(service.plugin, if adapter == "generic" { "web" } else { adapter });
        for key in ["url", "profile"] {
            if let Some(value) = old.get(key) {
                assert_eq!(service.settings.get(key), Some(value));
            }
        }
        assert_eq!(service.enabled, old.get("enabled").and_then(toml::Value::as_bool).unwrap_or(true));
        assert_eq!(service.flash, old.get("flash").and_then(toml::Value::as_bool).unwrap_or(true));
    }
    if let Some(svc) = legacy.get("svc") {
        for (old, plugin, key) in [
            ("stale_hours", "messenger", "stale_hours"),
            ("teams_activity", "teams", "activity"),
            ("teams_threads", "teams", "threads"),
            ("teams_available", "teams", "available"),
            ("avail_start", "teams", "avail_start"),
            ("avail_end", "teams", "avail_end"),
        ] {
            if let Some(value) = svc.get(old) {
                assert_eq!(load_plugin_cfg(plugin).get(key), Some(value));
            }
        }
        if let Some(scripts) = svc.get("rdp_scripts") {
            let rdp = instances.iter().find(|s| s.plugin == "rdp").unwrap();
            assert_eq!(rdp.settings.get("scripts"), Some(scripts));
        }
    }
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(&path, &migrated).unwrap();
    assert!(reload_if_changed());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), migrated);
    assert_eq!(std::fs::read_to_string(base.join("config.pre-plugins.toml")).unwrap(), original);
    println!("Legacy config: migration, backup, preserved values, and reload passed");

    // Keep all browser traffic and RDP actions away from the user's accounts and connections.
    // These are ordinary per-instance adapter overrides, exercising the real WebView2 bridge.
    std::fs::create_dir_all(base.join("services")).unwrap();
    let rdp_file = base.join("smoke.rdp");
    std::fs::write(&rdp_file, "").unwrap();
    let found = discover();
    for id in IDS {
        let f = found.iter().find(|f| f.manifest.id == id).expect("missing plugin manifest");
        assert_eq!(f.manifest.command(), format!("helm-{id}.exe"));
        assert!(f.exe.is_some(), "build plugin {id} first");
        if !instances.iter().any(|s| s.plugin == id) {
            instances.push(ServiceCfg { id: format!("smoke-{id}"), plugin: id.into(), name: id.into(), ..Default::default() });
        }
    }
    for inst in &mut instances {
        assert!(IDS.contains(&inst.plugin.as_str()), "smoke test accepts only the six built-in plugins");
        inst.enabled = true;
        inst.group = if ["outlook", "teams", "rdp"].contains(&inst.plugin.as_str()) { "work" } else { "personal" }.into();
        if inst.plugin == "rdp" {
            inst.settings.insert("scripts".into(), toml::Value::try_from(serde_json::json!([
                { "name": "Smoke connection (not launched)", "path": rdp_file }
            ])).unwrap());
        } else {
            inst.settings.insert("url".into(), "about:blank".into());
            inst.settings.insert("profile".into(), "smoke-shared".into());
            let events = if inst.plugin == "outlook" {
                "var now = Math.floor(Date.now()/1000); window.chrome.webview.postMessage('events|Smoke meeting\\t' + (now-60) + '\\t' + (now+3600) + '\\taccepted');"
            } else {
                ""
            };
            let script = format!(r#"
window.__rt.report(3, false);
window.__rt.items([{{from: 'Smoke', title: 'Unread item', url: 'about:blank#item', preview: 'Plugin bridge'}}]);
window.__markRead = function () {{ window.__rt.report(0, false); window.__rt.items([]); }};
{events}
"#);
            std::fs::write(base.join("services").join(format!("{}.js", inst.id)), script).unwrap();
        }
    }
    save_services(instances.clone());
    update_svc(|s| {
        s.sched_group.clear();
        s.disabled_plugins.clear();
        s.sound = false;
        s.signin_alert = false;
        s.dev = false;
        s.low_memory = true;
    });
    let bar = BarWindow::new().unwrap(); // Initialize Slint without showing a window or replacing the shell.
    let _cleanup = Cleanup;
    crate::services::start();
    let result = Rc::new(RefCell::new(None));
    let output = result.clone();
    let mut smoke = Smoke { instances, stage: 0, since: Instant::now(), pids: BTreeMap::new(), replies: Rc::new(RefCell::new(Vec::new())) };
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(50), move || {
        crate::services::schedule();
        tick();
        match smoke.step(&bar) {
            Ok(false) => return,
            r => *output.borrow_mut() = Some(r.map(|_| ())),
        }
        slint::quit_event_loop().unwrap();
    });
    slint::run_event_loop_until_quit().unwrap();
    timer.stop();
    shutdown_all();
    assert!(list().iter().all(|p| p.pid == 0));
    result.borrow_mut().take().expect("event loop ended before smoke test finished").unwrap();
    println!("Host shutdown: all plugin processes reaped");
}

fn assert_subset(expected: &toml::Value, actual: &toml::Value) {
    match (expected, actual) {
        (toml::Value::Table(a), toml::Value::Table(b)) => {
            for (k, v) in a {
                assert_subset(v, b.get(k).expect("setting lost"));
            }
        }
        (toml::Value::Array(a), toml::Value::Array(b)) => {
            assert_eq!(a.len(), b.len());
            for (a, b) in a.iter().zip(b) {
                assert_subset(a, b);
            }
        }
        _ => assert_eq!(expected, actual),
    }
}

struct Cleanup;
impl Drop for Cleanup {
    fn drop(&mut self) {
        shutdown_all();
    }
}

struct Smoke {
    instances: Vec<ServiceCfg>,
    stage: u8,
    since: Instant,
    pids: BTreeMap<String, u32>,
    replies: Rc<RefCell<Vec<Result<Value, hp::RpcError>>>>,
}

impl Smoke {
    fn ready(&self, count: u32) -> bool {
        IDS.iter().all(|id| list().iter().any(|p| p.id == *id && p.running && p.error.is_empty()))
            && self.instances.iter().all(|s| {
                status(&s.id).is_some_and(|v| !v.hidden && (s.plugin == "rdp" || v.unread == count))
                    && items(&s.id).is_some_and(|v| v.items.len() == usize::from(s.plugin == "rdp" || count != 0))
            })
    }

    fn next(&mut self) {
        self.stage += 1;
        self.since = Instant::now();
    }

    fn step(&mut self, bar: &BarWindow) -> Result<bool, String> {
        if self.since.elapsed() > Duration::from_secs(90) {
            let state: Vec<_> = list().into_iter().map(|p| (p.id, p.pid, p.running, p.error)).collect();
            let rows: Vec<_> = self.instances.iter().map(|s| (&s.id, status(&s.id).map(|s| s.unread), items(&s.id).map(|v| v.items.len()))).collect();
            return Err(format!("smoke stage {} timed out: {state:?}; rows={rows:?}", self.stage));
        }
        match self.stage {
            0 if self.ready(3) && chips().iter().any(|c| c.plugin == "outlook" && !c.chip.rows.is_empty()) => {
                self.pids = list().into_iter().map(|p| (p.id, p.pid)).collect();
                if self.pids.values().copied().collect::<BTreeSet<_>>().len() != IDS.len() {
                    return Err("expected one distinct process per plugin".into());
                }
                if crate::services::sync_bar(bar, true) <= 0.0 || bar.get_svc().row_count() != 2 {
                    return Err("service groups did not reach the bar model".into());
                }
                for id in IDS {
                    let replies = self.replies.clone();
                    with_proc(id, |pr| pr.request(methods::PING, Value::Null, REQUEST_TIMEOUT, false, Box::new(move |r| replies.borrow_mut().push(r))));
                }
                println!("Six plugins initialized; WebView2 status/items, shared profile, RDP items, Outlook chip, and bar models populated");
                self.next();
            }
            1 if self.replies.borrow().len() == IDS.len() => {
                if self.replies.borrow().iter().any(Result::is_err) {
                    return Err(format!("ping failed: {:?}", self.replies.borrow()));
                }
                for s in self.instances.iter().filter(|s| s.plugin != "rdp") {
                    if !item_action(&s.id, "about:blank#item", hp::ItemActionKind::MarkRead, None) {
                        return Err(format!("could not route item action to {}", s.id));
                    }
                }
                self.next();
            }
            2 if self.ready(0) => {
                println!("All pings answered; host-routed mark-read cleared web badges and items");
                with_proc("gmail", |pr| pr.kill());
                self.next();
            }
            3 if self.ready_after_restart() => {
                for p in list().into_iter().filter(|p| p.id != "gmail") {
                    if self.pids.get(&p.id) != Some(&p.pid) {
                        return Err(format!("Gmail crash restarted unrelated plugin {}", p.id));
                    }
                }
                println!("Killed Gmail process restarted; other plugin processes survived");
                update_svc(|s| { s.sched_group = "work".into(); s.sched_days = 0; });
                self.next();
            }
            4 if list().iter().filter(|p| ["outlook", "teams", "rdp"].contains(&p.id.as_str())).all(|p| p.pid == 0) => {
                if self.instances.iter().filter(|s| s.group == "work").any(|s| status(&s.id).is_some())
                    || chips().iter().any(|c| c.plugin == "outlook")
                {
                    return Err("stopped work plugins left stale registry entries".into());
                }
                println!("Schedule closed work plugins and removed their cached contributions");
                update_svc(|s| s.sched_group.clear());
                self.next();
            }
            5 if IDS.iter().all(|id| list().iter().any(|p| p.id == *id && p.running))
                && self.instances.iter().filter(|s| s.group == "work").all(|s| {
                    status(&s.id).is_some_and(|v| !v.hidden && (s.plugin == "rdp" || v.unread == 3))
                        && items(&s.id).is_some_and(|v| v.items.len() == 1)
                })
                && chips().iter().any(|c| c.plugin == "outlook" && !c.chip.rows.is_empty()) =>
            {
                println!("Schedule reopened work plugins");
                return Ok(true);
            }
            _ => {}
        }
        Ok(false)
    }

    fn ready_after_restart(&self) -> bool {
        list().iter().any(|p| p.id == "gmail" && p.running && Some(&p.pid) != self.pids.get("gmail"))
            && self.instances.iter().filter(|s| s.plugin == "gmail").all(|s| status(&s.id).is_some_and(|v| v.unread == 3))
    }
}
