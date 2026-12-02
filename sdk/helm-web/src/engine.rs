// The WebView2 side: one window per instance (hidden until opened), a popup panel for single items, and
// the messages adapter scripts send. Everything runs on the plugin's main thread.
use crate::{WebAdapter, js_str};
use helm_plugin_sdk::{
    self as sdk, ConfigChanged, Host, HostEnv, InitializeParams, InstanceInfo, Item, ItemAction, ItemActionKind, ItemsUpdate, LogLevel,
    Map, StatusUpdate, Value,
};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, ExecuteScriptCompletedHandler, FaviconChangedEventHandler, GetFaviconCompletedHandler,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler, PermissionRequestedEventHandler, WebMessageReceivedEventHandler, take_pwstr,
};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Com::{IStream, STREAM_SEEK_SET};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Interface, PCWSTR, PWSTR, w};

const CLASS: PCWSTR = w!("HelmWebService");
const PRELUDE: &str = include_str!("js/prelude.js");
const PANEL_JS: &str = include_str!("js/panel.js");
const PANEL_ID: &str = "__panel";

struct Svc {
    inst: InstanceInfo,
    url: String,
    profile: String,
    panel: bool,
    hwnd: HWND,
    controller: Option<ICoreWebView2Controller>,
    script_id: Option<String>,
    // Name the page reported (e.g. the signed-in account).
    page_name: Option<String>,
    unread: u32,
    meeting: bool,
    attention: bool,
    signin: bool,
    reported: bool,
    items: Vec<Item>,
    shown: bool,
    // Low-memory mode: the hidden page is the adapter's light page; the full page loads while shown.
    light: bool,
    icon: Option<String>,
    sent: Option<StatusUpdate>,
}

struct Ctx {
    host: Host,
    adapter: Rc<dyn WebAdapter>,
    base: PathBuf,
    env: HostEnv,
}

thread_local! {
    static CTX: RefCell<Option<Ctx>> = const { RefCell::new(None) };
    static SVCS: RefCell<Vec<Svc>> = const { RefCell::new(Vec::new()) };
    static ENVS: RefCell<HashMap<String, ICoreWebView2Environment>> = RefCell::new(HashMap::new());
    static PENDING: RefCell<HashMap<String, Vec<(String, HWND)>>> = RefCell::new(HashMap::new());
    static PANEL_SRC: RefCell<String> = const { RefCell::new(String::new()) };
    static THEMED: RefCell<HashSet<isize>> = RefCell::new(HashSet::new());
    static OPTS: RefCell<String> = const { RefCell::new(String::new()) };
    static LAST_TRIM: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
}

// The host connection (available once the plugin runs).
pub fn host() -> Host {
    sdk::host().expect("helm-web: plugin not running")
}

fn adapter() -> Rc<dyn WebAdapter> {
    CTX.with(|c| c.borrow().as_ref().map(|c| c.adapter.clone())).expect("helm-web: not initialised")
}

fn env() -> HostEnv {
    CTX.with(|c| c.borrow().as_ref().map(|c| c.env.clone())).unwrap_or_default()
}

fn base() -> PathBuf {
    CTX.with(|c| c.borrow().as_ref().map(|c| c.base.clone())).unwrap_or_default()
}

fn log(msg: &str) {
    if let Some(h) = CTX.with(|c| c.borrow().as_ref().map(|c| c.host.clone())) {
        h.info(msg);
    }
}

fn warn(msg: &str) {
    if let Some(h) = CTX.with(|c| c.borrow().as_ref().map(|c| c.host.clone())) {
        h.log(LogLevel::Warn, msg);
    }
}

pub(crate) fn init(host: Host, p: &InitializeParams, adapter: Rc<dyn WebAdapter>) {
    let mut base = PathBuf::from(&p.env.base_dir);
    if base.as_os_str().is_empty() {
        base = PathBuf::from(std::env::var("APPDATA").unwrap_or_default()).join("Helm");
    }
    CTX.with(|c| *c.borrow_mut() = Some(Ctx { host, adapter, base, env: p.env.clone() }));
    // Every web plugin shares the browser profiles, so all must start WebView2 with the same arguments.
    let mut args = String::from(
        "--disable-background-timer-throttling --disable-renderer-backgrounding --disable-backgrounding-occluded-windows",
    );
    if p.env.low_memory {
        args.push_str(" --disable-gpu --renderer-process-limit=3 --disable-features=IsolateOrigins,site-per-process");
    }
    if p.env.dev {
        args.push_str(" --remote-debugging-port=0");
    }
    // SAFETY: set before any WebView2 environment exists; no other thread reads the environment.
    unsafe { std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", args) };
    OPTS.with(|o| *o.borrow_mut() = opts_script());
}

fn with_svc<R>(id: &str, f: impl FnOnce(&mut Svc) -> R) -> Option<R> {
    SVCS.with(|s| s.try_borrow_mut().ok()?.iter_mut().find(|v| v.inst.id == id).map(f))
}

fn web(id: &str) -> Option<ICoreWebView2> {
    with_svc(id, |v| v.controller.clone()).flatten().and_then(|c| unsafe { c.CoreWebView2().ok() })
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

// Ids of the running instances.
pub fn running() -> Vec<String> {
    SVCS.with(|s| s.borrow().iter().filter(|v| !v.panel).map(|v| v.inst.id.clone()).collect())
}

// A running instance's settings.
pub fn instance(id: &str) -> Option<InstanceInfo> {
    with_svc(id, |v| v.inst.clone())
}

fn opts_script() -> String {
    let poll = match env().poll_ms {
        0 => 3000,
        n => n.clamp(1000, 120_000),
    };
    let mut m = Map::new();
    m.insert("poll".into(), poll.into());
    for (k, v) in adapter().opts() {
        m.insert(k, v);
    }
    format!("window.__opts = {};", Value::Object(m))
}

// Re-reads the adapter's options and hands them to every page that runs now or loads later.
pub(crate) fn refresh_opts() {
    let script = opts_script();
    if OPTS.with(|o| *o.borrow() == script) {
        return;
    }
    OPTS.with(|o| *o.borrow_mut() = script.clone());
    let ids: Vec<String> = SVCS.with(|s| s.borrow().iter().map(|v| v.inst.id.clone()).collect());
    for id in ids {
        run_script(&id, &script);
        register_script(&id, None);
    }
}

// Script a page runs on every load: options, the prelude, then the adapter (or the user's override).
fn page_script(inst: &InstanceInfo, panel: bool) -> String {
    let opts = OPTS.with(|o| o.borrow().clone());
    if panel {
        let a = adapter();
        let cfg = serde_json::json!({ "sel": a.panel_selector(), "isolate": a.panel_isolate() });
        return format!("{opts}\nwindow.__panel = {cfg};\n{PRELUDE}\n{PANEL_JS}");
    }
    let custom = base().join("services").join(format!("{}.js", inst.id));
    let body = std::fs::read_to_string(custom).unwrap_or_else(|_| adapter().script(inst));
    format!("{opts}\n{PRELUDE}\n{body}")
}

fn hidden_url(inst: &InstanceInfo) -> Option<String> {
    if env().low_memory { adapter().hidden_url(inst) } else { None }
}

// Creates the window (hidden unless `show`) and web view of an instance.
pub(crate) fn start(inst: &InstanceInfo, show: bool) {
    if with_svc(&inst.id, |_| ()).is_some() {
        if show {
            open(&inst.id);
        }
        return;
    }
    let url = adapter().url(inst);
    if url.is_empty() {
        warn(&format!("{}: no url set", inst.id));
        return;
    }
    let profile = inst.str("profile").filter(|p| !p.is_empty()).unwrap_or("main").to_string();
    let light = hidden_url(inst).is_some();
    fetch_icon(&inst.id);
    launch(inst.clone(), url, profile, false, light, show);
    push_status(&inst.id);
}

fn launch(inst: InstanceInfo, url: String, profile: String, panel: bool, light: bool, show: bool) {
    let Some(hwnd) = (unsafe { create_window(&inst.name, show, panel) }) else {
        warn(&format!("{}: window creation failed", inst.id));
        return;
    };
    let icon = cached_icon_path(&inst.id);
    let icon = (!panel && icon.is_file()).then(|| {
        if let Ok(png) = std::fs::read(&icon) {
            set_window_icon(hwnd, &png);
        }
        icon.to_string_lossy().into_owned()
    });
    let id = inst.id.clone();
    SVCS.with(|s| {
        s.borrow_mut().push(Svc {
            inst,
            url,
            profile: profile.clone(),
            panel,
            hwnd,
            controller: None,
            script_id: None,
            page_name: None,
            unread: 0,
            meeting: false,
            attention: false,
            signin: false,
            reported: false,
            items: Vec::new(),
            // Pages learn their visibility on the next tick (window.__shown).
            shown: false,
            light,
            icon,
            sent: None,
        })
    });
    start_webview(id, profile, hwnd);
}

unsafe fn create_window(title: &str, show: bool, panel: bool) -> Option<HWND> {
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).ok()?,
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassW(&class);
        let title = wide(title);
        let (style, ex) = if panel {
            (WS_POPUP | WS_BORDER, WS_EX_TOOLWINDOW | WS_EX_TOPMOST)
        } else if show {
            (WS_OVERLAPPEDWINDOW | WS_VISIBLE, WINDOW_EX_STYLE(0))
        } else {
            (WS_OVERLAPPEDWINDOW, WINDOW_EX_STYLE(0))
        };
        let hwnd = CreateWindowExW(
            ex,
            CLASS,
            PCWSTR(title.as_ptr()),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1600,
            1200,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .ok()?;
        if show {
            if !panel {
                center_on_cursor_monitor(hwnd);
            }
            // The process's first ShowWindow call obeys STARTUPINFO, so a hidden launch would hide this one.
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        Some(hwnd)
    }
}

fn start_webview(id: String, profile: String, hwnd: HWND) {
    if let Some(env) = ENVS.with(|e| e.borrow().get(&profile).cloned()) {
        create_controller(id, hwnd, env);
        return;
    }
    // Instances sharing a profile wait for the first one's environment instead of racing it.
    let first = PENDING.with(|p| {
        let mut p = p.borrow_mut();
        let waiting = p.entry(profile.clone()).or_default();
        waiting.push((id, hwnd));
        waiting.len() == 1
    });
    if !first {
        return;
    }
    let dir = base().join("web").join(&profile);
    let _ = std::fs::create_dir_all(&dir);
    let dir_w = wide(&dir.to_string_lossy());
    let handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |res, env| {
        let waiting = PENDING.with(|p| p.borrow_mut().remove(&profile)).unwrap_or_default();
        match (res, env) {
            (Ok(()), Some(env)) => {
                ENVS.with(|e| e.borrow_mut().insert(profile.clone(), env.clone()));
                for (id, hwnd) in waiting {
                    create_controller(id, hwnd, env.clone());
                }
            }
            (res, _) => warn(&format!("profile {profile}: WebView2 environment failed: {res:?}")),
        }
        Ok(())
    }));
    unsafe {
        if let Err(e) = CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), PCWSTR(dir_w.as_ptr()), None, &handler) {
            warn(&format!("WebView2 environment start failed: {e}"));
        }
    }
}

fn create_controller(id: String, hwnd: HWND, env: ICoreWebView2Environment) {
    let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |res, controller| {
        match (res, controller) {
            (Ok(()), Some(controller)) => attach(&id, hwnd, controller),
            _ => warn(&format!("{id}: WebView2 controller failed")),
        }
        Ok(())
    }));
    unsafe {
        if let Err(e) = env.CreateCoreWebView2Controller(hwnd, &handler) {
            warn(&format!("WebView2 controller start failed: {e}"));
        }
    }
}

// (Re)registers the page script; `then` is loaded once it is in place, so the first load can't miss it.
fn register_script(id: &str, then: Option<String>) {
    let Some(web) = web(id) else { return };
    let Some((inst, panel, old)) = with_svc(id, |v| (v.inst.clone(), v.panel, v.script_id.take())) else { return };
    if let Some(old) = old {
        let o = wide(&old);
        unsafe {
            let _ = web.RemoveScriptToExecuteOnDocumentCreated(PCWSTR(o.as_ptr()));
        }
    }
    let script = wide(&page_script(&inst, panel));
    let id = id.to_string();
    let handler = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(move |_, script_id| {
        with_svc(&id, |v| v.script_id = Some(script_id));
        if let Some(url) = &then {
            navigate(&id, url);
        }
        Ok(())
    }));
    unsafe {
        let _ = web.AddScriptToExecuteOnDocumentCreated(PCWSTR(script.as_ptr()), &handler);
    }
}

fn attach(id: &str, hwnd: HWND, controller: ICoreWebView2Controller) {
    let Some((url, light, inst)) = with_svc(id, |v| (v.url.clone(), v.light, v.inst.clone())) else {
        // Stopped while the view was starting.
        unsafe {
            let _ = controller.Close();
        }
        return;
    };
    let strict = adapter().strict_links();
    unsafe {
        let Ok(web) = controller.CoreWebView2() else { return };
        let mut token = 0i64;

        // The link-hover status bubble can get stuck on screen when a link opens in the browser.
        if let Ok(settings) = web.Settings() {
            let _ = settings.SetIsStatusBarEnabled(false);
            // Offer to save passwords and fill them in later, as a normal browser does (kept in the profile).
            if let Ok(s4) = settings.cast::<ICoreWebView2Settings4>() {
                let _ = s4.SetIsPasswordAutosaveEnabled(true);
                let _ = s4.SetIsGeneralAutofillEnabled(true);
            }
        }

        // Calls and screen sharing need mic, camera and screen permissions without prompts.
        let perms = PermissionRequestedEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                args.SetState(COREWEBVIEW2_PERMISSION_STATE_ALLOW)?;
            }
            Ok(())
        }));
        let _ = web.add_PermissionRequested(&perms, &mut token);

        // Sign-in pop-ups load in the same view, same-site and Microsoft links open normally,
        // and everything else goes to the default browser.
        let own = site(&url);
        let own_host = host_of(&url);
        let popups = NewWindowRequestedEventHandler::create(Box::new(move |sender, args| {
            let Some(args) = args else { return Ok(()) };
            let mut uri = PWSTR::null();
            args.Uri(&mut uri)?;
            let uri = take_pwstr(uri);
            if uri.is_empty() || uri == "about:blank" {
                return Ok(());
            }
            let host = host_of(&uri);
            if unwrap_redirect(&uri) != uri {
                args.SetHandled(true)?;
                shell_open(&unwrap_redirect(&uri));
            } else if is_auth_uri(&uri) {
                args.SetHandled(true)?;
                if let Some(web) = sender {
                    let u = wide(&uri);
                    let _ = web.Navigate(PCWSTR(u.as_ptr()));
                }
            } else if (site(&uri) != own && !is_microsoft(&host)) || (strict && host != own_host) {
                args.SetHandled(true)?;
                shell_open(&unwrap_redirect(&uri));
            }
            Ok(())
        }));
        let _ = web.add_NewWindowRequested(&popups, &mut token);

        // Clicked links that leave the service in the same view also go to the default browser.
        let own = site(&url);
        let own_host = host_of(&url);
        let navs = NavigationStartingEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut user = windows::core::BOOL::default();
            args.IsUserInitiated(&mut user)?;
            if !user.as_bool() {
                return Ok(());
            }
            let mut uri = PWSTR::null();
            args.Uri(&mut uri)?;
            let uri = take_pwstr(uri);
            if !(uri.starts_with("http://") || uri.starts_with("https://")) {
                return Ok(());
            }
            let host = host_of(&uri);
            if unwrap_redirect(&uri) != uri {
                args.SetCancel(true)?;
                shell_open(&unwrap_redirect(&uri));
                return Ok(());
            }
            if is_auth_uri(&uri) {
                return Ok(());
            }
            if (site(&uri) != own && !is_microsoft(&host)) || (strict && host != own_host) {
                args.SetCancel(true)?;
                shell_open(&unwrap_redirect(&uri));
            }
            Ok(())
        }));
        let _ = web.add_NavigationStarting(&navs, &mut token);

        let msg_id = id.to_string();
        let messages = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
            if let Some(args) = args {
                let mut msg = PWSTR::null();
                if args.TryGetWebMessageAsString(&mut msg).is_ok() {
                    on_message(&msg_id, &take_pwstr(msg));
                }
            }
            Ok(())
        }));
        let _ = web.add_WebMessageReceived(&messages, &mut token);

        // The page's favicon becomes the window (and so the taskbar button) icon and the bar icon.
        if let Ok(web15) = web.cast::<ICoreWebView2_15>() {
            let icon_id = id.to_string();
            let changed = FaviconChangedEventHandler::create(Box::new(move |sender, _| {
                if let Some(web15) = sender.and_then(|w| w.cast::<ICoreWebView2_15>().ok()) {
                    request_icon(&web15, hwnd, &icon_id);
                }
                Ok(())
            }));
            let _ = web15.add_FaviconChanged(&changed, &mut token);
        }

        let _ = controller.SetIsVisible(true);
        resize(&controller, hwnd);
        if env().low_memory
            && !IsWindowVisible(hwnd).as_bool()
            && let Ok(web19) = web.cast::<ICoreWebView2_19>()
        {
            let _ = web19.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW);
        }
    }
    with_svc(id, |v| v.controller = Some(controller));
    let first = if light && !unsafe { IsWindowVisible(hwnd).as_bool() } { hidden_url(&inst).unwrap_or(url) } else { url };
    register_script(id, Some(first));
}

// Closes an instance's window and view; its profile's browser exits once nothing uses it.
pub(crate) fn stop(id: &str) {
    if PANEL_SRC.with(|p| *p.borrow() == id) {
        destroy(PANEL_ID);
    }
    destroy(id);
}

fn destroy(id: &str) {
    let gone = SVCS.with(|s| {
        let mut s = s.borrow_mut();
        s.iter().position(|v| v.inst.id == id).map(|i| s.remove(i))
    });
    let Some(v) = gone else { return };
    if v.panel {
        host().unregister_popup(v.hwnd.0 as isize);
    }
    if !SVCS.with(|s| s.borrow().iter().any(|o| o.profile == v.profile)) {
        ENVS.with(|e| e.borrow_mut().remove(&v.profile));
        PENDING.with(|p| p.borrow_mut().remove(&v.profile));
    }
    unsafe {
        if let Some(c) = &v.controller {
            let _ = c.Close();
        }
        let _ = DestroyWindow(v.hwnd);
    }
}

pub(crate) fn shutdown() {
    let ids: Vec<String> = SVCS.with(|s| s.borrow().iter().map(|v| v.inst.id.clone()).collect());
    for id in ids {
        destroy(&id);
    }
}

// Applies changed settings: an instance whose page or profile changed restarts.
pub(crate) fn config_changed(c: &ConfigChanged) {
    CTX.with(|x| {
        if let Some(x) = x.borrow_mut().as_mut() {
            x.env = c.env.clone();
        }
    });
    for inst in &c.instances {
        let Some((url, profile, shown)) = with_svc(&inst.id, |v| (v.url.clone(), v.profile.clone(), v.shown)) else { continue };
        let new_profile = inst.str("profile").filter(|p| !p.is_empty()).unwrap_or("main");
        if adapter().url(inst) != url || new_profile != profile {
            stop(&inst.id);
            start(inst, shown);
            continue;
        }
        with_svc(&inst.id, |v| {
            v.inst = inst.clone();
            set_title(v);
        });
        push_status(&inst.id);
    }
}

// Centers a hidden window on the monitor under the cursor, shrinking it to fit that monitor's work area.
unsafe fn center_on_cursor_monitor(hwnd: HWND) {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
    unsafe {
        let mut p = POINT::default();
        let mut r = RECT::default();
        if GetCursorPos(&mut p).is_err() || GetWindowRect(hwnd, &mut r).is_err() {
            return;
        }
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
            return;
        }
        let a = mi.rcWork;
        let w = (r.right - r.left).min(a.right - a.left);
        let h = (r.bottom - r.top).min(a.bottom - a.top);
        let _ = SetWindowPos(hwnd, None, a.left + (a.right - a.left - w) / 2, a.top + (a.bottom - a.top - h) / 2, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

// Shows an instance's window, bringing it to the front.
pub fn open(id: &str) {
    switch_hidden_mode(id, true);
    let Some(hwnd) = with_svc(id, |v| v.hwnd) else { return };
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            center_on_cursor_monitor(hwnd);
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
    }
}

// A taskbar click: hides the window when it is on screen, else shows it.
pub fn toggle(id: &str) {
    if let Some(hwnd) = with_svc(id, |v| v.hwnd) {
        unsafe {
            if IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_HIDE);
                return;
            }
        }
    }
    open(id);
}

// Shows an instance's window at `url` (e.g. one mail); the adapter may handle the url itself.
pub fn open_url(id: &str, url: &str) {
    if adapter().open_url(id, url) {
        return;
    }
    navigate(id, url);
    open(id);
}

pub fn navigate(id: &str, url: &str) {
    if let Some(web) = web(id) {
        let u = wide(url);
        unsafe {
            let _ = web.Navigate(PCWSTR(u.as_ptr()));
        }
    }
}

// Runs a script in an instance's page.
pub fn run_script(id: &str, script: &str) {
    if let Some(web) = web(id) {
        let js = wide(script);
        let done = ExecuteScriptCompletedHandler::create(Box::new(|_, _| Ok(())));
        unsafe {
            let _ = web.ExecuteScript(PCWSTR(js.as_ptr()), &done);
        }
    }
}

// Opens a url in the default browser.
pub fn shell_open(url: &str) {
    let u = wide(url);
    unsafe {
        ShellExecuteW(None, w!("open"), PCWSTR(u.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

pub(crate) fn item_action(a: ItemAction) {
    match a.action {
        ItemActionKind::Open => open_url(&a.instance, &a.key),
        ItemActionKind::OpenPanel => match a.rect {
            Some(r) => open_panel(&a.instance, &a.key, (r.x, r.y, r.w, r.h)),
            None => open_url(&a.instance, &a.key),
        },
        ItemActionKind::MarkRead => {
            run_script(&a.instance, &format!("window.__markRead && window.__markRead('{}')", js_str(&a.key)));
        }
        ItemActionKind::Seen => {}
    }
}

fn panel_hwnd() -> Option<HWND> {
    with_svc(PANEL_ID, |v| v.hwnd)
}

// Shows one item on its own (no folders or toolbar) in a borderless window at `rect` (x, y, w, h), using the
// profile of instance `id`. It hides itself when it loses focus.
fn open_panel(id: &str, url: &str, rect: (i32, i32, i32, i32)) {
    let Some(url) = adapter().panel_url(id, url) else {
        open_url(id, url);
        return;
    };
    let Some((inst, profile)) = with_svc(id, |v| (v.inst.clone(), v.profile.clone())) else { return };
    PANEL_SRC.with(|p| *p.borrow_mut() = id.to_string());
    if with_svc(PANEL_ID, |v| v.profile != profile).unwrap_or(false) {
        destroy(PANEL_ID);
    }
    let hwnd = match panel_hwnd() {
        Some(hwnd) => {
            navigate(PANEL_ID, &url);
            hwnd
        }
        None => {
            let panel = InstanceInfo { id: PANEL_ID.into(), name: inst.name.clone(), group: String::new(), enabled: true, settings: Map::new() };
            launch(panel, url, profile, true, false, false);
            let Some(h) = panel_hwnd() else { return };
            host().register_popup(h.0 as isize);
            h
        }
    };
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), rect.0, rect.1, rect.2, rect.3, SWP_SHOWWINDOW);
        let _ = SetForegroundWindow(hwnd);
    }
}

pub(crate) fn hide_panel() {
    let Some(hwnd) = panel_hwnd() else { return };
    let shown = unsafe { IsWindowVisible(hwnd).as_bool() };
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
    if shown {
        refresh_source();
    }
}

// Makes the instance that opened the panel re-read its items (the opened one is now read).
fn refresh_source() {
    let id = PANEL_SRC.with(|p| p.borrow().clone());
    run_script(&id, "window.__loadMails && window.__loadMails()");
}

pub(crate) fn tick() {
    // Options may depend on the time of day (e.g. hours set in the plugin's settings).
    refresh_opts();
    sync_shown();
    maybe_trim();
}

// Tells each page whether its window is on screen (adapters may rearrange a hidden page).
fn sync_shown() {
    let changed: Vec<(String, bool)> = SVCS.with(|s| {
        s.borrow_mut()
            .iter_mut()
            .filter_map(|v| {
                let now = unsafe { IsWindowVisible(v.hwnd).as_bool() };
                (now != v.shown).then(|| {
                    v.shown = now;
                    (v.inst.id.clone(), now)
                })
            })
            .collect()
    });
    for (id, shown) in changed {
        run_script(&id, &format!("window.__shown = {shown}"));
        set_memory_level(&id, !shown);
        switch_hidden_mode(&id, shown);
    }
}

// Light mode: the full page while shown, the adapter's light page while hidden.
fn switch_hidden_mode(id: &str, shown: bool) {
    let Some((inst, url, light)) = with_svc(id, |v| (v.inst.clone(), v.url.clone(), v.light)) else { return };
    if !light {
        return;
    }
    let Some(hidden) = hidden_url(&inst) else { return };
    let Some(web) = web(id) else { return };
    let mut src = PWSTR::null();
    let current = unsafe { web.Source(&mut src).map(|_| take_pwstr(src)).unwrap_or_default() };
    // Only swap between the light and the full page; an item opened by link stays.
    let on_hidden = current.starts_with(&hidden);
    if shown == on_hidden {
        navigate(id, if shown { &url } else { &hidden });
    }
}

// Hidden pages get the low memory target; a shown one runs normally.
fn set_memory_level(id: &str, low: bool) {
    if !env().low_memory {
        return;
    }
    if let Some(web19) = web(id).and_then(|w| w.cast::<ICoreWebView2_19>().ok()) {
        let level = if low { COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW } else { COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL };
        unsafe {
            let _ = web19.SetMemoryUsageTargetLevel(level);
        }
    }
}

// While every window is hidden, empties the working set of the web view processes once a minute.
fn maybe_trim() {
    if !env().low_memory || LAST_TRIM.with(|t| t.get().is_some_and(|t| t.elapsed().as_secs() < 60)) {
        return;
    }
    if SVCS.with(|s| s.borrow().iter().any(|v| unsafe { IsWindowVisible(v.hwnd).as_bool() })) {
        return;
    }
    LAST_TRIM.with(|t| t.set(Some(std::time::Instant::now())));
    use windows::Win32::System::{
        ProcessStatus::EmptyWorkingSet,
        Threading::{OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_SET_QUOTA},
    };
    let envs: Vec<ICoreWebView2Environment> = ENVS.with(|e| e.borrow().values().cloned().collect());
    for env in envs {
        let Ok(env13) = env.cast::<ICoreWebView2Environment13>() else { continue };
        unsafe {
            let Ok(list) = env13.GetProcessInfos() else { continue };
            let mut n = 0u32;
            let _ = list.Count(&mut n);
            for i in 0..n {
                let mut pid = 0i32;
                if list.GetValueAtIndex(i).and_then(|p| p.ProcessId(&mut pid)).is_err() {
                    continue;
                }
                if let Ok(h) = OpenProcess(PROCESS_SET_QUOTA | PROCESS_QUERY_INFORMATION, false, pid as u32) {
                    let _ = EmptyWorkingSet(h);
                    let _ = CloseHandle(h);
                }
            }
        }
    }
}

// Sends the instance's status to the host when it changed.
fn push_status(id: &str) {
    let update = with_svc(id, |v| {
        let s = StatusUpdate {
            instance: v.inst.id.clone(),
            name: v.page_name.clone(),
            unread: v.unread,
            attention: v.attention,
            signin: v.signin,
            in_call: v.meeting,
            icon: v.icon.clone(),
            tooltip: None,
            hidden: false,
        };
        (v.sent.as_ref() != Some(&s) && !v.panel).then(|| {
            v.sent = Some(s.clone());
            s
        })
    });
    if let Some(s) = update.flatten() {
        host().status(s);
    }
}

// Where an instance's last icon is kept, so the bar and settings can show it while it is not running.
pub(crate) fn cached_icon_path(id: &str) -> PathBuf {
    base().join("icons").join(format!("{id}.png"))
}

fn icon_ready(id: &str) {
    let path = cached_icon_path(id);
    let Ok(png) = std::fs::read(&path) else { return };
    with_svc(id, |v| {
        set_window_icon(v.hwnd, &png);
        v.icon = Some(path.to_string_lossy().into_owned());
        // Same path, new picture: make the host reload it.
        v.sent = None;
    });
    push_status(id);
}

// Pages that report no favicon get the adapter's public icon, downloaded once into the cache.
fn fetch_icon(id: &str) {
    use std::os::windows::process::CommandExt;
    let Some(url) = adapter().icon_url() else { return };
    let path = cached_icon_path(id);
    if path.exists() {
        return;
    }
    let id = id.to_string();
    let host = host();
    std::thread::spawn(move || {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("dl");
        let ok = std::process::Command::new("curl.exe")
            .args(["-sL", "--max-time", "20", "-o"])
            .arg(&tmp)
            .arg(url)
            .creation_flags(0x0800_0000)
            .status()
            .is_ok_and(|s| s.success());
        let Some(bytes) = ok.then(|| std::fs::read(&tmp).ok()).flatten() else { return };
        let _ = std::fs::remove_file(&tmp);
        let png = if bytes.starts_with(&[0x89, b'P', b'N', b'G']) { Some(bytes) } else { png_from_ico(&bytes) };
        if let Some(png) = png
            && std::fs::write(&path, png).is_ok()
        {
            host.post(move || icon_ready(&id));
        }
    });
}

// The largest frame of an .ico that is stored as PNG.
fn png_from_ico(b: &[u8]) -> Option<Vec<u8>> {
    let n = u16::from_le_bytes(b.get(4..6)?.try_into().ok()?) as usize;
    (0..n)
        .filter_map(|i| {
            let e = b.get(6 + 16 * i..22 + 16 * i)?;
            let size = u32::from_le_bytes(e[8..12].try_into().ok()?) as usize;
            let off = u32::from_le_bytes(e[12..16].try_into().ok()?) as usize;
            let data = b.get(off..off + size)?;
            // Skip the huge 256px frame; 64px or smaller is plenty.
            (data.starts_with(&[0x89, b'P', b'N', b'G']) && size < 20_000).then(|| data.to_vec())
        })
        .max_by_key(Vec::len)
}

fn request_icon(web: &ICoreWebView2_15, hwnd: HWND, id: &str) {
    let id = id.to_string();
    let done = GetFaviconCompletedHandler::create(Box::new(move |res, stream| {
        if res.is_ok()
            && let Some(bytes) = stream.and_then(|s| read_stream(&s))
        {
            set_window_icon(hwnd, &bytes);
            let path = cached_icon_path(&id);
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if std::fs::read(&path).ok().as_deref() != Some(&bytes[..]) && std::fs::write(&path, &bytes).is_ok() {
                icon_ready(&id);
            }
        }
        Ok(())
    }));
    unsafe {
        let _ = web.GetFavicon(COREWEBVIEW2_FAVICON_IMAGE_FORMAT_PNG, &done);
    }
}

fn read_stream(stream: &IStream) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf = vec![0u8; 16 * 1024];
    unsafe {
        let _ = stream.Seek(0, STREAM_SEEK_SET, None);
        loop {
            let mut read = 0u32;
            if stream.Read(buf.as_mut_ptr().cast(), buf.len() as u32, Some(&mut read)).is_err() || read == 0 {
                break;
            }
            out.extend_from_slice(&buf[..read as usize]);
        }
    }
    (!out.is_empty()).then_some(out)
}

// PNG data is accepted directly as icon resource bits.
fn set_window_icon(hwnd: HWND, png: &[u8]) {
    unsafe {
        for (kind, size) in [(ICON_BIG, 32), (ICON_SMALL, 16)] {
            let Ok(icon) = CreateIconFromResourceEx(png, true, 0x0003_0000, size, size, LR_DEFAULTCOLOR) else {
                continue;
            };
            let prev = SendMessageW(hwnd, WM_SETICON, Some(WPARAM(kind as usize)), Some(LPARAM(icon.0 as isize)));
            if prev.0 != 0 {
                let _ = DestroyIcon(HICON(prev.0 as *mut _));
            }
        }
    }
}

// Gmail wraps mail links as google.com/url?q=<target>; opens the target itself.
fn unwrap_redirect(uri: &str) -> String {
    let host = host_of(uri);
    let google = host.ends_with("google.com") && uri.contains("/url?");
    let facebook = host.ends_with("facebook.com") && uri.contains("/l.php?");
    if (google || facebook)
        && let Some(q) = uri.split(['?', '&']).find_map(|p| p.strip_prefix("q=").or_else(|| p.strip_prefix("url=")).or_else(|| p.strip_prefix("u=")))
    {
        let mut out = Vec::new();
        let b = q.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%'
                && i + 2 < b.len()
                && let Ok(v) = u8::from_str_radix(&q[i + 1..i + 3], 16)
            {
                out.push(v);
                i += 3;
            } else {
                out.push(if b[i] == b'+' { b' ' } else { b[i] });
                i += 1;
            }
        }
        if let Ok(s) = String::from_utf8(out)
            && s.starts_with("http")
        {
            return s;
        }
    }
    uri.to_string()
}

fn host_of(uri: &str) -> String {
    uri.split("://").nth(1).unwrap_or("").split(['/', '?', '#']).next().unwrap_or("").to_lowercase()
}

// The last two labels of the host, e.g. "google.com".
fn site(uri: &str) -> String {
    let host = host_of(uri);
    let labels: Vec<&str> = host.split('.').collect();
    labels[labels.len().saturating_sub(2)..].join(".")
}

fn host_in(host: &str, list: &[&str]) -> bool {
    list.iter().any(|h| host == *h || host.ends_with(&format!(".{h}")))
}

fn is_auth(host: &str) -> bool {
    host_in(host, &["accounts.google.com", "login.microsoftonline.com", "login.live.com", "facebook.com"])
}

// Facebook pages (stories, posts) open in the browser; only its sign-in flow stays in the view.
fn is_auth_uri(uri: &str) -> bool {
    let host = host_of(uri);
    if !host_in(&host, &["facebook.com"]) {
        return is_auth(&host);
    }
    let path = uri.split("://").nth(1).and_then(|r| r.find('/').map(|i| &r[i..])).unwrap_or("");
    ["/checkpoint", "/recover", "/two_step", "/device", "/security"].iter().any(|p| path.starts_with(p))
        || path.contains("/dialog/")
        || path.contains("/login")
}

fn is_microsoft(host: &str) -> bool {
    host_in(host, &["microsoft.com", "office.com", "cloud.microsoft", "live.com", "sharepoint.com", "office365.com", "microsoftonline.com"])
}

// A dark page gets a dark title bar in the page's own colour; a light page keeps the default one.
fn set_caption_theme(hwnd: HWND, (r, g, b): (u32, u32, u32)) {
    use windows::Win32::Graphics::Dwm::{DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    let dark = (r * 299 + g * 587 + b * 114) / 1000 < 128;
    let flag = dark as u32;
    let (caption, text) = if dark { (r | g << 8 | b << 16, 0x00ff_ffff_u32) } else { (0xffff_ffff, 0xffff_ffff) };
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &flag as *const _ as *const _, 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &caption as *const _ as *const _, 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_TEXT_COLOR, &text as *const _ as *const _, 4);
    }
}

// Widens the panel to fit its content (`client_w` physical px), growing away from the screen edge it is nearest to.
fn grow_panel(hwnd: HWND, client_w: i32) {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
    unsafe {
        let mut r = RECT::default();
        let mut c = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() || GetClientRect(hwnd, &mut c).is_err() {
            return;
        }
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return;
        }
        let frame = (r.right - r.left) - (c.right - c.left);
        let width = (client_w + frame).min(mi.rcMonitor.right - mi.rcMonitor.left);
        if width <= r.right - r.left {
            return;
        }
        let mid = (mi.rcMonitor.left + mi.rcMonitor.right) / 2;
        let mut left = if r.right > mid { r.right - width } else { r.left };
        left = left.clamp(mi.rcMonitor.left, mi.rcMonitor.right - width);
        let _ = SetWindowPos(hwnd, None, left, r.top, width, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

// Messages from page scripts, "kind|body": "unread|meeting" reports, the prelude's kinds, then the adapter's own.
fn on_message(id: &str, msg: &str) {
    let Some((a, b)) = msg.split_once('|') else { return };
    match a {
        "log" => log(&format!("[{id}] {b}")),
        "theme" => {
            let v: Vec<u32> = b.split(',').filter_map(|x| x.parse().ok()).collect();
            if let (&[r, g, bl], Some(hwnd)) = (&v[..], with_svc(id, |v| v.hwnd)) {
                // Only the first colour counts; later page colour changes must not recolour the title bar.
                if THEMED.with(|t| t.borrow_mut().insert(hwnd.0 as isize)) {
                    set_caption_theme(hwnd, (r, g, bl));
                }
            }
        }
        "panelw" => {
            if let (true, Ok(w), Some(hwnd)) = (env().panel_widen, b.parse::<i32>(), panel_hwnd()) {
                grow_panel(hwnd, w);
            }
        }
        "items" => set_items(id, b),
        // The light page was sent to a sign-in page: use the full page from now on.
        "login" => {
            let url = with_svc(id, |v| {
                let was = v.light;
                v.light = false;
                was.then(|| v.url.clone())
            });
            if let Some(url) = url.flatten() {
                log(&format!("[{id}] light page needs sign-in, using the full page"));
                navigate(id, &url);
            }
        }
        "signin" => {
            with_svc(id, |v| v.signin = b == "1");
            push_status(id);
        }
        "name" => {
            with_svc(id, |v| {
                v.page_name = Some(b.to_string());
                set_title(v);
            });
            push_status(id);
        }
        _ => match a.parse::<u32>() {
            Ok(unread) => report(id, unread, b == "1"),
            Err(_) => {
                if !adapter().on_message(id, a, b) {
                    log(&format!("[{id}] unknown message {a}"));
                }
            }
        },
    }
}

fn report(id: &str, unread: u32, meeting: bool) {
    with_svc(id, |v| {
        let more = unread > v.unread || (meeting && !v.meeting);
        if v.reported && more {
            v.attention = true;
        }
        // Read elsewhere (e.g. in an already open window): nothing left to flash for.
        if unread == 0 && !meeting {
            v.attention = false;
        }
        v.reported = true;
        v.unread = unread;
        v.meeting = meeting;
        set_title(v);
    });
    push_status(id);
}

// "from\ttitle\turl\tpreview" lines.
fn set_items(id: &str, body: &str) {
    let a = adapter();
    let items: Vec<Item> = body
        .lines()
        .filter_map(|l| {
            let mut p = l.split('\t');
            let (from, title, key) = (p.next()?, p.next()?, p.next()?);
            let mut it = Item { key: key.into(), from: from.into(), title: title.into(), preview: p.next().unwrap_or_default().into(), notify_key: None };
            it.notify_key = a.notify_key(&it);
            Some(it)
        })
        .collect();
    let changed = with_svc(id, |v| {
        (v.items != items).then(|| {
            v.items = items.clone();
        })
    });
    if changed.flatten().is_some() {
        host().items(ItemsUpdate {
            instance: id.to_string(),
            items,
            panel: !a.panel_selector().is_empty(),
            panel_width: Some(a.panel_width()),
            ..Default::default()
        });
    }
}

// Window title (shown on the taskbar button): "(5) name" while something is unread.
fn set_title(v: &Svc) {
    let name = v.page_name.as_deref().unwrap_or(&v.inst.name);
    let title = if v.unread > 0 { format!("({}) {name}", v.unread) } else { name.to_string() };
    let t = wide(&title);
    let hwnd = v.hwnd;
    // SetWindowTextW sends WM_SETTEXT synchronously, which doesn't touch SVCS.
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(t.as_ptr()));
    }
}

unsafe fn resize(controller: &ICoreWebView2Controller, hwnd: HWND) {
    unsafe {
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let _ = controller.SetBounds(rc);
    }
}

fn find_hwnd<R>(hwnd: HWND, f: impl FnOnce(&mut Svc) -> R) -> Option<R> {
    SVCS.with(|s| s.try_borrow_mut().ok()?.iter_mut().find(|v| v.hwnd == hwnd).map(f))
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_SIZE => {
                if let Some(c) = find_hwnd(hwnd, |v| v.controller.clone()).flatten() {
                    resize(&c, hwnd);
                }
                LRESULT(0)
            }
            WM_SETFOCUS => {
                if let Some(c) = find_hwnd(hwnd, |v| v.controller.clone()).flatten() {
                    let _ = c.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
                }
                LRESULT(0)
            }
            WM_ACTIVATE => {
                let active = (wp.0 & 0xffff) != 0;
                let (panel, id) = find_hwnd(hwnd, |v| (v.panel, v.inst.id.clone())).unwrap_or((false, String::new()));
                if !active && panel {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    refresh_source();
                }
                if active && !id.is_empty() && find_hwnd(hwnd, |v| std::mem::take(&mut v.attention)).unwrap_or(false) {
                    push_status(&id);
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_CLOSE => {
                let _ = ShowWindow(hwnd, SW_HIDE);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirect_unwrapped() {
        assert_eq!(unwrap_redirect("https://www.google.com/url?q=https%3A%2F%2Fexample.com%2Fa&sa=D"), "https://example.com/a");
        assert_eq!(unwrap_redirect("https://example.com/x"), "https://example.com/x");
    }

    #[test]
    fn sites() {
        assert_eq!(site("https://mail.google.com/mail/u/0/"), "google.com");
        assert!(is_auth("accounts.google.com"));
        assert!(is_microsoft("teams.cloud.microsoft"));
        assert!(!is_microsoft("example.com"));
    }
}
