//! Helm plugin SDK.
//!
//! A plugin is an executable started by the Helm taskbar. Implement [`Plugin`] and call [`run`] from `main`:
//!
//! ```no_run
//! use helm_plugin_sdk::*;
//!
//! struct Hello { host: Host }
//!
//! impl Plugin for Hello {
//!     fn instance_start(&mut self, p: InstanceStart) {
//!         self.host.status(StatusUpdate { instance: p.instance.id, unread: 1, ..Default::default() });
//!     }
//! }
//!
//! fn main() {
//!     helm_plugin_sdk::run(|host, _init| Hello { host });
//! }
//! ```
//!
//! The SDK owns the main thread: it runs a Win32 message loop (so plugins can create windows, WebView2
//! controls, COM objects...) and calls the `Plugin` methods on that thread, one at a time.
//! Run the executable with `--standalone` to try it without the taskbar: it reads Helm's config.toml,
//! starts every enabled instance and prints what it would send to the host.

mod host;
mod io;
mod standalone;

pub use helm_plugin_protocol as protocol;
pub use helm_plugin_protocol::*;
pub use host::{Host, Reply};
pub use serde_json::{self, Map, Value, json};

use host::{Job, Shared};
use std::any::Any;
use std::cell::RefCell;
use std::sync::OnceLock;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

// Everything a plugin can react to. Every method has a default that does nothing (or replies "not found").
// Methods run on the main thread; keep them short and hand long work to threads (see `Host::post`).
#[allow(unused_variables)]
pub trait Plugin: 'static {
    // Event topics to receive (see `protocol::topics` for the host's own).
    fn subscriptions(&self) -> Vec<String> {
        Vec::new()
    }
    // Commands other plugins can invoke (`Plugin::command`).
    fn commands(&self) -> Vec<String> {
        Vec::new()
    }
    // Start an instance: the host does this for enabled instances whose group is visible.
    fn instance_start(&mut self, p: InstanceStart) {}
    fn instance_stop(&mut self, id: &str) {}
    // The user clicked the instance (or one of its items, with `target`).
    fn open(&mut self, p: OpenParams) {}
    fn item_action(&mut self, a: ItemAction) {}
    fn menu_run(&mut self, m: MenuRun) {}
    fn chip_action(&mut self, a: ChipAction) {}
    fn settings_action(&mut self, a: SettingsAction) {}
    // Show the plugin's own settings window (manifest `settings_window = true`).
    fn settings_open(&mut self, p: SettingsOpen) {}
    fn config_changed(&mut self, c: &ConfigChanged) {}
    fn theme_changed(&mut self, t: ThemeInfo) {}
    fn bars_changed(&mut self, bars: &[BarInfo]) {}
    fn schedule_changed(&mut self, s: &Schedule) {}
    // Hide registered popups.
    fn popup_dismiss(&mut self) {}
    fn event(&mut self, e: EventParams) {}
    fn command(&mut self, c: CommandInvoke, reply: Reply) {
        reply.err(RpcError::new(METHOD_NOT_FOUND, format!("unknown command {}", c.command)));
    }
    // Requests and notifications the SDK doesn't know.
    fn request(&mut self, method: &str, params: Value, reply: Reply) {
        reply.err(RpcError::new(METHOD_NOT_FOUND, format!("unknown method {method}")));
    }
    fn notification(&mut self, method: &str, params: Value) {}
    // About once a second.
    fn tick(&mut self) {}
    // The process exits right after this returns.
    fn shutdown(&mut self) {}
}

trait AnyPlugin {
    fn plugin(&mut self) -> &mut dyn Plugin;
    fn any(&mut self) -> &mut dyn Any;
}

impl<P: Plugin> AnyPlugin for P {
    fn plugin(&mut self) -> &mut dyn Plugin {
        self
    }
    fn any(&mut self) -> &mut dyn Any {
        self
    }
}

type Make = Box<dyn FnOnce(Host, &InitializeParams) -> Box<dyn AnyPlugin>>;

thread_local! {
    static PLUGIN: RefCell<Option<Box<dyn AnyPlugin>>> = RefCell::new(None);
    static MAKE: RefCell<Option<Make>> = RefCell::new(None);
}

static HOST: OnceLock<Host> = OnceLock::new();

// The host handle, once `run` has started.
pub fn host() -> Option<Host> {
    HOST.get().cloned()
}

// Runs `f` with the plugin, from callbacks the SDK didn't call (window procedures, WebView2 events...).
// None when called from inside another Plugin method or before the plugin exists.
pub fn with<P: Plugin, R>(f: impl FnOnce(&mut P) -> R) -> Option<R> {
    PLUGIN.with(|p| {
        let mut b = p.try_borrow_mut().ok()?;
        b.as_mut()?.any().downcast_mut::<P>().map(f)
    })
}

const WM_JOBS: u32 = WM_APP + 1;
const TIMER_TICK: usize = 1;
const TIMER_RETRY: usize = 2;

// Starts the plugin; never returns. `make` runs once the host sent `initialize`.
pub fn run<P: Plugin>(make: impl FnOnce(Host, &InitializeParams) -> P + 'static) -> ! {
    let standalone = std::env::args().any(|a| a == "--standalone");
    let (input, output) = if standalone { (None, io::console()) } else { io::take_stdio() };
    let shared = Shared::new(output, standalone);
    let host = Host(shared);
    let _ = HOST.set(host.clone());
    install_panic_hook();
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
    }
    let hwnd = message_window();
    host.0.set_hwnd(hwnd);
    MAKE.with(|m| *m.borrow_mut() = Some(Box::new(move |h, p| Box::new(make(h, p)) as Box<dyn AnyPlugin>)));
    match input {
        Some(input) => io::spawn_reader(input, host.clone()),
        None => standalone::start(&host),
    }
    unsafe {
        SetTimer(Some(hwnd), TIMER_TICK, 1000, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    exit()
}

fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(h) = HOST.get() {
            h.log(LogLevel::Error, &format!("panic: {info}"));
        }
        prev(info);
        std::process::exit(101);
    }));
}

fn message_window() -> HWND {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let class = WNDCLASSW { lpfnWndProc: Some(wnd_proc), hInstance: hinst.into(), lpszClassName: w!("HelmPluginSdk"), ..Default::default() };
        RegisterClassW(&class);
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("HelmPluginSdk"),
            w!(""),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(hinst.into()),
            None,
        )
        .expect("message window")
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_JOBS => drain(),
        WM_TIMER if wp.0 == TIMER_RETRY => {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_RETRY);
            }
            drain();
        }
        WM_TIMER if wp.0 == TIMER_TICK => {
            host::expire_requests();
            call(|p| p.tick());
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}

fn busy() -> bool {
    PLUGIN.with(|p| p.try_borrow_mut().is_err())
}

// Runs queued messages in order. If a Plugin method is still running (a nested message loop, e.g. a
// modal dialog), the queue waits and is retried shortly; pings are still answered so the host
// doesn't take the plugin for hung.
fn drain() {
    let Some(host) = host() else { return };
    loop {
        if busy() {
            for id in host.0.take_pings() {
                Reply::new(id, host.clone()).ok(Value::Null);
            }
            unsafe {
                SetTimer(Some(host.0.hwnd()), TIMER_RETRY, 15, None);
            }
            return;
        }
        let Some(job) = host.0.pop() else { return };
        match job {
            Job::Call(f) => f(),
            Job::Eof => exit(),
            Job::Msg(m) => dispatch(&host, m),
        }
    }
}

fn call(f: impl FnOnce(&mut dyn Plugin)) -> bool {
    PLUGIN.with(|p| match p.try_borrow_mut() {
        Ok(mut b) => match b.as_mut() {
            Some(pl) => {
                f(pl.plugin());
                true
            }
            None => false,
        },
        Err(_) => false,
    })
}

fn exit() -> ! {
    call(|p| p.shutdown());
    std::process::exit(0)
}

fn parse<T: serde::de::DeserializeOwned>(host: &Host, m: &Message) -> Option<T> {
    m.params().map_err(|e| host.log(LogLevel::Warn, &format!("{}: {e}", m.method.as_deref().unwrap_or("?")))).ok()
}

fn dispatch(host: &Host, m: Message) {
    match m.kind() {
        Kind::Response(id) => host::complete(id, m.outcome()),
        Kind::Request(id, method) => {
            let reply = Reply::new(id, host.clone());
            match method {
                methods::INITIALIZE => initialize(host, &m, reply),
                methods::PING => reply.ok(Value::Null),
                _ if PLUGIN.with(|p| p.borrow().is_none()) => reply.err(RpcError::new(NOT_AVAILABLE, "not initialized")),
                methods::COMMAND_INVOKE => match m.params::<CommandInvoke>() {
                    Ok(c) => {
                        call(|p| p.command(c, reply));
                    }
                    Err(e) => reply.err(e),
                },
                _ => {
                    let method = method.to_string();
                    call(|p| p.request(&method, m.params.clone(), reply));
                }
            }
        }
        Kind::Notification(method) => notification(host, method, &m),
        Kind::Invalid => host.log(LogLevel::Warn, "message without id or method"),
    }
}

fn initialize(host: &Host, m: &Message, reply: Reply) {
    let Some(make) = MAKE.with(|f| f.borrow_mut().take()) else {
        reply.err(RpcError::new(INTERNAL_ERROR, "already initialized"));
        return;
    };
    let params: InitializeParams = match m.params() {
        Ok(p) => p,
        Err(e) => {
            reply.err(e);
            std::process::exit(2);
        }
    };
    if params.protocol_version != PROTOCOL_VERSION {
        host.log(LogLevel::Warn, &format!("host speaks protocol {}, plugin {PROTOCOL_VERSION}", params.protocol_version));
    }
    host.0.init_state(&params);
    let plugin = make(host.clone(), &params);
    PLUGIN.with(|p| *p.borrow_mut() = Some(plugin));
    let mut result = InitializeResult { protocol_version: PROTOCOL_VERSION, ..Default::default() };
    call(|p| {
        result.subscriptions = p.subscriptions();
        result.commands = p.commands();
    });
    reply.ok(result);
}

fn notification(host: &Host, method: &str, m: &Message) {
    use methods::*;
    match method {
        SHUTDOWN => exit(),
        INSTANCE_START => {
            if let Some(p) = parse::<InstanceStart>(host, m) {
                host.0.upsert_instance(&p.instance);
                call(|pl| pl.instance_start(p));
            }
        }
        INSTANCE_STOP => {
            if let Some(p) = parse::<InstanceRef>(host, m) {
                call(|pl| pl.instance_stop(&p.id));
            }
        }
        INSTANCE_OPEN => {
            if let Some(p) = parse(host, m) {
                call(|pl| pl.open(p));
            }
        }
        ITEM_ACTION => {
            if let Some(p) = parse(host, m) {
                call(|pl| pl.item_action(p));
            }
        }
        MENU_RUN => {
            if let Some(p) = parse(host, m) {
                call(|pl| pl.menu_run(p));
            }
        }
        CHIP_ACTION => {
            if let Some(p) = parse(host, m) {
                call(|pl| pl.chip_action(p));
            }
        }
        SETTINGS_ACTION => {
            if let Some(p) = parse(host, m) {
                call(|pl| pl.settings_action(p));
            }
        }
        SETTINGS_OPEN => {
            if let Some(p) = parse(host, m) {
                call(|pl| pl.settings_open(p));
            }
        }
        CONFIG_CHANGED => {
            if let Some(p) = parse::<ConfigChanged>(host, m) {
                host.0.update(|s| {
                    s.config = p.config.clone();
                    s.instances = p.instances.clone();
                    s.env = p.env.clone();
                });
                call(|pl| pl.config_changed(&p));
            }
        }
        THEME_CHANGED => {
            if let Some(p) = parse::<ThemeInfo>(host, m) {
                host.0.update(|s| s.theme = p);
                call(|pl| pl.theme_changed(p));
            }
        }
        BARS_CHANGED => {
            if let Ok(p) = serde_json::from_value::<Vec<BarInfo>>(m.params.clone()) {
                host.0.update(|s| s.bars = p.clone());
                call(|pl| pl.bars_changed(&p));
            }
        }
        SCHEDULE_CHANGED => {
            if let Some(p) = parse::<Schedule>(host, m) {
                host.0.update(|s| s.schedule = p.clone());
                call(|pl| pl.schedule_changed(&p));
            }
        }
        POPUP_DISMISS => {
            call(|pl| pl.popup_dismiss());
        }
        EVENT => {
            if let Some(p) = parse(host, m) {
                call(|pl| pl.event(p));
            }
        }
        other => {
            let other = other.to_string();
            call(|pl| pl.notification(&other, m.params.clone()));
        }
    }
}
