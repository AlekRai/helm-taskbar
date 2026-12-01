use crate::*;
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub(crate) enum Job {
    Msg(Message),
    Call(Box<dyn FnOnce() + Send>),
    Eof,
}

#[derive(Default, Clone)]
pub(crate) struct State {
    pub plugin_id: String,
    pub plugin_dir: String,
    pub config: Map<String, Value>,
    pub instances: Vec<InstanceInfo>,
    pub env: HostEnv,
    pub theme: ThemeInfo,
    pub bars: Vec<BarInfo>,
    pub schedule: Schedule,
}

pub(crate) struct Shared {
    out: Mutex<Box<dyn Write + Send>>,
    queue: Mutex<VecDeque<Job>>,
    hwnd: AtomicIsize,
    next_id: AtomicU64,
    state: Mutex<State>,
    pub standalone: bool,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    pub fn new(out: Box<dyn Write + Send>, standalone: bool) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            out: Mutex::new(out),
            queue: Mutex::new(VecDeque::new()),
            hwnd: AtomicIsize::new(0),
            next_id: AtomicU64::new(1),
            state: Mutex::new(State::default()),
            standalone,
        })
    }

    pub fn set_hwnd(&self, hwnd: HWND) {
        self.hwnd.store(hwnd.0 as isize, Ordering::SeqCst);
    }

    pub fn hwnd(&self) -> HWND {
        HWND(self.hwnd.load(Ordering::SeqCst) as *mut _)
    }

    pub fn push(&self, job: Job) {
        lock(&self.queue).push_back(job);
        unsafe {
            let _ = PostMessageW(Some(self.hwnd()), crate::WM_JOBS, WPARAM(0), LPARAM(0));
        }
    }

    pub fn pop(&self) -> Option<Job> {
        lock(&self.queue).pop_front()
    }

    // Removes queued "ping" requests, returning their ids.
    pub fn take_pings(&self) -> Vec<u64> {
        let mut ids = Vec::new();
        lock(&self.queue).retain(|j| match j {
            Job::Msg(m) if m.method.as_deref() == Some(methods::PING) && m.id.is_some() => {
                ids.extend(m.id);
                false
            }
            _ => true,
        });
        ids
    }

    pub fn init_state(&self, p: &InitializeParams) {
        *lock(&self.state) = State {
            plugin_id: p.plugin_id.clone(),
            plugin_dir: p.plugin_dir.clone(),
            config: p.config.clone(),
            instances: p.instances.clone(),
            env: p.env.clone(),
            theme: p.theme,
            bars: p.bars.clone(),
            schedule: p.schedule.clone(),
        };
    }

    pub fn update(&self, f: impl FnOnce(&mut State)) {
        f(&mut lock(&self.state));
    }

    pub fn upsert_instance(&self, i: &InstanceInfo) {
        self.update(|s| match s.instances.iter_mut().find(|x| x.id == i.id) {
            Some(x) => *x = i.clone(),
            None => s.instances.push(i.clone()),
        });
    }
}

type Callback = Box<dyn FnOnce(Result<Value, RpcError>)>;

thread_local! {
    static PENDING: std::cell::RefCell<HashMap<u64, (Instant, Callback)>> = std::cell::RefCell::new(HashMap::new());
}

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) fn complete(id: u64, outcome: Result<Value, RpcError>) {
    if let Some((_, cb)) = PENDING.with(|p| p.borrow_mut().remove(&id)) {
        cb(outcome);
    }
}

pub(crate) fn expire_requests() {
    let late: Vec<Callback> = PENDING.with(|p| {
        let mut p = p.borrow_mut();
        let ids: Vec<u64> = p.iter().filter(|(_, (t, _))| t.elapsed() > REQUEST_TIMEOUT).map(|(id, _)| *id).collect();
        ids.into_iter().filter_map(|id| p.remove(&id)).map(|(_, cb)| cb).collect()
    });
    for cb in late {
        cb(Err(RpcError::new(TIMEOUT, "no response from the host")));
    }
}

// Talks to the host. Cheap to clone and usable from any thread, except `request`, `invoke` and `query`,
// whose callbacks run on the main thread and must be issued there.
#[derive(Clone)]
pub struct Host(pub(crate) std::sync::Arc<Shared>);

impl Host {
    pub fn send(&self, msg: &Message) {
        let mut out = lock(&self.0.out);
        if self.0.standalone {
            let _ = writeln!(out, "{}", serde_json::to_string(msg).unwrap_or_default());
            let _ = out.flush();
        } else {
            let _ = write_message(&mut *out, msg);
        }
    }

    pub fn notify(&self, method: &str, params: impl Serialize) {
        self.send(&Message::notification(method, params));
    }

    // Sends a request; `cb` gets the result on the main thread (a timeout error after 30 s).
    pub fn request(&self, method: &str, params: impl Serialize, cb: impl FnOnce(Result<Value, RpcError>) + 'static) {
        if self.0.standalone {
            cb(Err(RpcError::new(NOT_AVAILABLE, "standalone: no host")));
            return;
        }
        let id = self.0.next_id.fetch_add(1, Ordering::SeqCst);
        PENDING.with(|p| p.borrow_mut().insert(id, (Instant::now(), Box::new(cb))));
        self.send(&Message::request(id, method, params));
    }

    // Runs a command another plugin registered.
    pub fn invoke(&self, command: &str, args: impl Serialize, cb: impl FnOnce(Result<Value, RpcError>) + 'static) {
        let args = serde_json::to_value(args).unwrap_or(Value::Null);
        self.request(methods::COMMAND_INVOKE, CommandInvoke { command: command.into(), args }, cb);
    }

    pub fn query(&self, what: &str, cb: impl FnOnce(Result<Value, RpcError>) + 'static) {
        self.request(methods::HOST_QUERY, HostQuery { what: what.into() }, cb);
    }

    // Runs `f` on the main thread (from worker threads).
    pub fn post(&self, f: impl FnOnce() + Send + 'static) {
        self.0.push(Job::Call(Box::new(f)));
    }

    pub fn status(&self, s: StatusUpdate) {
        self.notify(methods::STATUS_UPDATE, s);
    }

    pub fn items(&self, i: ItemsUpdate) {
        self.notify(methods::ITEMS_UPDATE, i);
    }

    pub fn chip(&self, c: Chip) {
        self.notify(methods::CHIP_UPDATE, c);
    }

    pub fn remove_chip(&self, id: &str) {
        self.notify(methods::CHIP_REMOVE, ChipRemove { id: id.into() });
    }

    // Context menu entries for "instance:<id>" or "chip:<id>".
    pub fn menu(&self, target: &str, items: Vec<MenuItem>) {
        self.notify(methods::MENU_SET, MenuSet { target: target.into(), items });
    }

    pub fn register_popup(&self, hwnd: isize) {
        self.notify(methods::POPUP_REGISTER, PopupRegister { hwnd: hwnd as i64 });
    }

    pub fn unregister_popup(&self, hwnd: isize) {
        self.notify(methods::POPUP_UNREGISTER, PopupRegister { hwnd: hwnd as i64 });
    }

    pub fn publish(&self, topic: &str, payload: impl Serialize) {
        let payload = serde_json::to_value(payload).unwrap_or(Value::Null);
        self.notify(methods::EVENT_PUBLISH, EventParams { topic: topic.into(), payload });
    }

    pub fn subscribe(&self, topics: &[&str]) {
        self.notify(methods::EVENT_SUBSCRIBE, Subscribe { topics: topics.iter().map(|t| t.to_string()).collect() });
    }

    pub fn register_commands(&self, commands: &[&str]) {
        self.notify(methods::COMMAND_REGISTER, CommandRegister { commands: commands.iter().map(|t| t.to_string()).collect() });
    }

    // Saves a setting in Helm's config (plugin-wide when `instance` is None).
    pub fn set_config(&self, instance: Option<&str>, key: &str, value: impl Serialize) {
        let value = serde_json::to_value(value).unwrap_or(Value::Null);
        let instance = instance.map(str::to_string);
        if let Some(id) = &instance {
            self.0.update(|s| {
                if let Some(i) = s.instances.iter_mut().find(|i| &i.id == id) {
                    i.settings.insert(key.into(), value.clone());
                }
            });
        } else {
            self.0.update(|s| {
                s.config.insert(key.into(), value.clone());
            });
        }
        self.notify(methods::CONFIG_SET, ConfigSet { instance, key: key.into(), value });
    }

    pub fn settings_schema(&self, s: SettingsSchema) {
        self.notify(methods::SETTINGS_SCHEMA, s);
    }

    // "notify" or "signin": the sounds the user picked in Helm.
    pub fn play_sound(&self, kind: &str) {
        self.notify(methods::SOUND_PLAY, SoundParams { kind: kind.into() });
    }

    pub fn log(&self, level: LogLevel, message: &str) {
        self.notify(methods::LOG, LogParams { level, message: message.into() });
    }

    pub fn info(&self, message: &str) {
        self.log(LogLevel::Info, message);
    }

    pub fn plugin_id(&self) -> String {
        lock(&self.0.state).plugin_id.clone()
    }

    pub fn plugin_dir(&self) -> String {
        lock(&self.0.state).plugin_dir.clone()
    }

    pub fn env(&self) -> HostEnv {
        lock(&self.0.state).env.clone()
    }

    pub fn theme(&self) -> ThemeInfo {
        lock(&self.0.state).theme
    }

    pub fn bars(&self) -> Vec<BarInfo> {
        lock(&self.0.state).bars.clone()
    }

    pub fn schedule(&self) -> Schedule {
        lock(&self.0.state).schedule.clone()
    }

    // Plugin-wide settings, with the manifest's defaults filled in.
    pub fn config(&self) -> Map<String, Value> {
        lock(&self.0.state).config.clone()
    }

    pub fn instances(&self) -> Vec<InstanceInfo> {
        lock(&self.0.state).instances.clone()
    }

    pub fn instance(&self, id: &str) -> Option<InstanceInfo> {
        lock(&self.0.state).instances.iter().find(|i| i.id == id).cloned()
    }

    pub fn standalone(&self) -> bool {
        self.0.standalone
    }
}

// The answer to a request from the host. Dropping it unanswered replies null.
pub struct Reply {
    id: u64,
    host: Host,
    done: bool,
}

impl Reply {
    pub(crate) fn new(id: u64, host: Host) -> Self {
        Self { id, host, done: false }
    }

    pub fn ok(mut self, v: impl Serialize) {
        self.done = true;
        self.host.send(&Message::response(self.id, Ok(serde_json::to_value(v).unwrap_or(Value::Null))));
    }

    pub fn err(mut self, e: RpcError) {
        self.done = true;
        self.host.send(&Message::response(self.id, Err(e)));
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if !self.done {
            self.host.send(&Message::response(self.id, Ok(Value::Null)));
        }
    }
}
