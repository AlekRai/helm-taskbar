//! Building blocks for Helm plugins that host web services (mail, chat) in WebView2 windows.
//!
//! Implement [`WebAdapter`] for the site and call [`run`]. Each instance gets a window with a web view;
//! closing the window only hides it, so the page keeps running and its adapter script can report unread
//! counts and items to the bar. Adapter scripts talk to the plugin through `window.__rt` (see
//! `js/prelude.js`): `report(unread, meeting)`, `items(rows)`, `name(n)`, `watchSignin()`, `log(t)` and
//! any custom `window.chrome.webview.postMessage('kind|body')` handled by [`WebAdapter::on_message`].

mod engine;
mod mic;

pub use mic::{mic_field, microphones};
pub use engine::{host, instance, navigate, open, open_url, run_script, running, shell_open};
pub use helm_plugin_sdk as sdk;

use sdk::*;
use std::rc::Rc;

// What makes one web service different from another. Every method but `script` has a default.
#[allow(unused_variables)]
pub trait WebAdapter: 'static {
    // Adapter script (runs in every page after the prelude).
    fn script(&self, inst: &InstanceInfo) -> String;
    // Extra entries for `window.__opts` (the poll interval is always there as `poll`, in ms).
    fn opts(&self) -> Map<String, Value> {
        Map::new()
    }
    // Page an instance loads; defaults to its "url" setting.
    fn url(&self, inst: &InstanceInfo) -> String {
        inst.str("url").unwrap_or_default().to_string()
    }
    // A lighter page to keep loaded while the window is hidden (low-memory mode only).
    fn hidden_url(&self, inst: &InstanceInfo) -> Option<String> {
        None
    }
    // Links to any other host open in the default browser (not only other sites).
    fn strict_links(&self) -> bool {
        false
    }
    // Icon to download once when the page doesn't report a favicon (png, or ico with png frames).
    fn icon_url(&self) -> Option<&'static str> {
        None
    }
    // CSS selector of the element that holds one open item, for the popup panel.
    fn panel_selector(&self) -> &'static str {
        ""
    }
    // Hide each existing sibling of the panel element rather than everything (pages that mount popups outside it).
    fn panel_isolate(&self) -> bool {
        false
    }
    fn panel_width(&self) -> u32 {
        560
    }
    // Identity that decides whether an item is new (defaults to its key).
    fn notify_key(&self, item: &Item) -> Option<String> {
        None
    }
    // A custom "kind|body" message from the page; return true when handled.
    fn on_message(&self, id: &str, kind: &str, body: &str) -> bool {
        false
    }
    // Open `url` in instance `id` yourself; return true when handled.
    fn open_url(&self, id: &str, url: &str) -> bool {
        false
    }
    // URL to show in the popup panel for an item; None opens it in the main window instead.
    fn panel_url(&self, id: &str, url: &str) -> Option<String> {
        Some(url.to_string())
    }
    fn subscriptions(&self) -> Vec<String> {
        Vec::new()
    }
    fn commands(&self) -> Vec<String> {
        Vec::new()
    }
    fn event(&self, e: EventParams) {}
    fn command(&self, c: CommandInvoke, reply: Reply) {
        reply.err(RpcError::new(METHOD_NOT_FOUND, format!("unknown command {}", c.command)));
    }
    fn menu_run(&self, m: MenuRun) {}
    fn chip_action(&self, a: ChipAction) {}
    fn settings_action(&self, a: SettingsAction) {}
    fn schedule_changed(&self, s: &Schedule) {}
    fn config_changed(&self) {}
    fn started(&self, inst: &InstanceInfo) {}
    fn stopped(&self, id: &str) {}
    fn tick(&self) {}
}

// Runs a web-service plugin; never returns.
pub fn run<A: WebAdapter>(adapter: A) -> ! {
    sdk::run(move |host, init| {
        let adapter: Rc<dyn WebAdapter> = Rc::new(adapter);
        engine::init(host, init, adapter.clone());
        WebPlugin { adapter }
    })
}

struct WebPlugin {
    adapter: Rc<dyn WebAdapter>,
}

impl Plugin for WebPlugin {
    fn subscriptions(&self) -> Vec<String> {
        self.adapter.subscriptions()
    }
    fn commands(&self) -> Vec<String> {
        self.adapter.commands()
    }
    fn instance_start(&mut self, p: InstanceStart) {
        engine::start(&p.instance, p.show);
        self.adapter.started(&p.instance);
    }
    fn instance_stop(&mut self, id: &str) {
        engine::stop(id);
        self.adapter.stopped(id);
    }
    fn open(&mut self, p: OpenParams) {
        match p.target {
            Some(t) => engine::open_url(&p.instance, &t),
            None if p.toggle => engine::toggle(&p.instance),
            None => engine::open(&p.instance),
        }
    }
    fn item_action(&mut self, a: ItemAction) {
        engine::item_action(a);
    }
    fn menu_run(&mut self, m: MenuRun) {
        self.adapter.menu_run(m);
    }
    fn chip_action(&mut self, a: ChipAction) {
        self.adapter.chip_action(a);
    }
    fn settings_action(&mut self, a: SettingsAction) {
        self.adapter.settings_action(a);
    }
    fn config_changed(&mut self, c: &ConfigChanged) {
        engine::config_changed(c);
        self.adapter.config_changed();
        engine::refresh_opts();
    }
    fn schedule_changed(&mut self, s: &Schedule) {
        self.adapter.schedule_changed(s);
        engine::refresh_opts();
    }
    fn popup_dismiss(&mut self) {
        engine::hide_panel();
    }
    fn event(&mut self, e: EventParams) {
        self.adapter.event(e);
    }
    fn command(&mut self, c: CommandInvoke, reply: Reply) {
        self.adapter.command(c, reply);
    }
    fn tick(&mut self) {
        engine::tick();
        self.adapter.tick();
    }
    fn shutdown(&mut self) {
        engine::shutdown();
    }
}

// Quotes a string for a single-quoted JS literal.
pub fn js_str(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\'', "\\'").replace('\n', "\\n").replace('\r', "")
}
