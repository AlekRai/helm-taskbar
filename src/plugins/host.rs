// Messages from plugins: answers to the host's requests, plugin requests and notifications.
use super::*;

// Answers one plugin request, unless the process that sent it was replaced meanwhile.
struct Responder {
    owner: String,
    generation: u64,
    id: u64,
}

impl Responder {
    fn send(self, r: Result<Value, hp::RpcError>) {
        with_plugin(&self.owner, |pl| {
            if let Some(pr) = pl.proc.as_ref().filter(|p| p.generation == self.generation) {
                pr.respond(self.id, r);
            }
        });
    }
}

fn current(owner: &str, generation: u64) -> bool {
    with_plugin(owner, |pl| pl.proc.as_ref().is_some_and(|p| p.generation == generation)).unwrap_or(false)
}

pub(super) fn on_message(owner: &str, generation: u64, m: Message) {
    if !current(owner, generation) {
        return;
    }
    match m.kind() {
        hp::Kind::Response(id) => {
            let done = with_proc(owner, |pr| pr.take_reply(id)).flatten();
            if let Some(done) = done {
                done(m.outcome());
            }
        }
        hp::Kind::Request(id, method) => {
            let r = Responder { owner: owner.to_string(), generation, id };
            match method {
                methods::PING => r.send(Ok(Value::Null)),
                methods::HOST_QUERY => r.send(m.params::<hp::HostQuery>().and_then(|q| query(owner, &q.what))),
                methods::COMMAND_INVOKE => match m.params::<hp::CommandInvoke>() {
                    Ok(c) => invoke(owner, c, r),
                    Err(e) => r.send(Err(e)),
                },
                _ => r.send(notification(owner, method, &m).map(|_| Value::Null)),
            }
        }
        hp::Kind::Notification(method) => {
            if let Err(e) = notification(owner, method, &m) {
                log(&format!("plugin {owner}: {method}: {e}"));
            }
        }
        hp::Kind::Invalid => log(&format!("plugin {owner}: invalid message")),
    }
}

fn to_value(v: impl serde::Serialize) -> Result<Value, hp::RpcError> {
    serde_json::to_value(v).map_err(|e| hp::RpcError::new(hp::INTERNAL_ERROR, e.to_string()))
}

fn query(owner: &str, what: &str) -> Result<Value, hp::RpcError> {
    match what {
        "theme" => to_value(theme_info()),
        "bars" => to_value(bars_info()),
        "schedule" => to_value(crate::services::schedule_info()),
        "env" => to_value(env_of(owner, &load_svc())),
        "config" => to_value(plugin_config(owner)),
        "instances" => {
            let m = manifest(owner).ok_or_else(|| hp::RpcError::new(hp::NOT_AVAILABLE, "unknown plugin"))?;
            let schema = with_plugin(owner, |pl| pl.schema.clone()).flatten();
            to_value(instances_of(&m, schema.as_ref(), &load_services()))
        }
        _ => Err(hp::RpcError::new(hp::INVALID_PARAMS, format!("unknown query {what:?}"))),
    }
}

// Forwards a command to the plugin that registered it and relays its answer.
fn invoke(owner: &str, c: hp::CommandInvoke, r: Responder) {
    let target = PLUGINS.with(|p| {
        p.borrow().iter().find(|pl| pl.id() != owner && pl.ready() && pl.commands.contains(&c.command)).map(|pl| pl.id().to_string())
    });
    let Some(target) = target else {
        r.send(Err(hp::RpcError::new(hp::NOT_AVAILABLE, format!("no plugin handles {:?}", c.command))));
        return;
    };
    let mut r = Some(r);
    with_proc(&target, |pr| {
        let r = r.take();
        pr.request(
            methods::COMMAND_INVOKE,
            &c,
            Duration::from_secs(30),
            false,
            Box::new(move |res| {
                if let Some(r) = r {
                    r.send(res);
                }
            }),
        );
    });
    if let Some(r) = r {
        r.send(Err(hp::RpcError::new(hp::NOT_AVAILABLE, "plugin stopped")));
    }
}

fn owns(owner: &str, instance: &str) -> bool {
    with_plugin(owner, |pl| pl.owned.contains(instance)).unwrap_or(false)
}

fn running(owner: &str, instance: &str) -> bool {
    with_plugin(owner, |pl| pl.active.contains(instance)).unwrap_or(false)
}

fn not_yours(what: &str) -> hp::RpcError {
    hp::RpcError::new(hp::INVALID_PARAMS, format!("{what} is not an instance of this plugin"))
}

fn window_pid(hwnd: i64) -> u32 {
    let mut pid = 0u32;
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(HWND(hwnd as isize as *mut c_void), Some(&mut pid));
    }
    pid
}

fn notification(owner: &str, method: &str, m: &Message) -> Result<(), hp::RpcError> {
    match method {
        methods::STATUS_UPDATE => {
            let s: hp::StatusUpdate = m.params()?;
            if !running(owner, &s.instance) {
                return Err(not_yours(&s.instance));
            }
            registry::set_status(owner, s);
        }
        methods::ITEMS_UPDATE => {
            let u: hp::ItemsUpdate = m.params()?;
            if !running(owner, &u.instance) {
                return Err(not_yours(&u.instance));
            }
            registry::set_items(owner, u);
        }
        methods::CHIP_UPDATE => registry::set_chip(owner, m.params()?),
        methods::CHIP_REMOVE => registry::remove_chip(owner, &m.params::<hp::ChipRemove>()?.id),
        methods::MENU_SET => {
            let s: hp::MenuSet = m.params()?;
            if let Some(id) = s.target.strip_prefix("instance:") {
                if !owns(owner, id) {
                    return Err(not_yours(id));
                }
                registry::set_instance_menu(owner, id, s.items);
            } else if let Some(id) = s.target.strip_prefix("chip:") {
                registry::set_chip_menu(owner, id, s.items);
            } else {
                return Err(hp::RpcError::new(hp::INVALID_PARAMS, format!("bad menu target {:?}", s.target)));
            }
        }
        methods::POPUP_REGISTER | methods::POPUP_UNREGISTER => {
            let p: hp::PopupRegister = m.params()?;
            if method == methods::POPUP_UNREGISTER {
                registry::remove_popup(owner, p.hwnd);
                return Ok(());
            }
            let pid = with_proc(owner, |pr| pr.pid).unwrap_or(0);
            if pid == 0 || window_pid(p.hwnd) != pid {
                return Err(hp::RpcError::new(hp::INVALID_PARAMS, "window belongs to another process"));
            }
            registry::add_popup(owner, p.hwnd);
        }
        methods::EVENT_PUBLISH => deliver(Some(owner), &m.params()?),
        methods::EVENT_SUBSCRIBE => {
            let s: hp::Subscribe = m.params()?;
            with_plugin(owner, |pl| {
                for t in s.topics {
                    if !pl.subscriptions.contains(&t) {
                        pl.subscriptions.push(t);
                    }
                }
            });
        }
        methods::COMMAND_REGISTER => {
            let c: hp::CommandRegister = m.params()?;
            with_plugin(owner, |pl| {
                for t in c.commands {
                    if !pl.commands.contains(&t) {
                        pl.commands.push(t);
                    }
                }
            });
        }
        methods::CONFIG_SET => {
            let c: hp::ConfigSet = m.params()?;
            match &c.instance {
                None => set_plugin_value(owner, &c.key, &c.value),
                Some(id) => {
                    if !owns(owner, id) || !set_instance_value(id, &c.key, &c.value) {
                        return Err(not_yours(id));
                    }
                }
            }
        }
        methods::SETTINGS_SCHEMA => {
            let s: hp::SettingsSchema = m.params()?;
            with_plugin(owner, |pl| pl.schema = Some(s));
        }
        methods::LOG => {
            let l: hp::LogParams = m.params()?;
            if l.level != hp::LogLevel::Debug || load_svc().dev {
                log(&format!("plugin {owner} [{:?}]: {}", l.level, l.message));
            }
        }
        methods::SOUND_PLAY => crate::services::play(&m.params::<hp::SoundParams>()?.kind),
        _ => return Err(hp::RpcError::new(hp::METHOD_NOT_FOUND, format!("unknown method {method:?}"))),
    }
    Ok(())
}
