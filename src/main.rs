#![windows_subsystem = "windows"]
//! Custom Windows taskbar. Slint draws the bar and popups; Win32 calls do the shell work.
//!
//! Everything runs on the single UI thread. Global state lives in `thread_local!` cells
//! (`STATE`, `TRAY`, the config store, the popup windows). Never hold a `borrow_mut()` across a
//! call that can re-enter (Slint callbacks, `push_ui`, window creation), and use
//! `try_with_popup_uis` where popups may already be borrowed.

mod actions;
mod autostart;
mod calendar;
mod config;
mod icons;
mod menu;
mod plugins;
mod popup;
mod prof;
mod prelude;
mod quick;
mod services;
mod shell;
mod state;
mod settings;
mod start;
mod tasks;
mod theme;
mod tray;
mod update;
mod ui {
    slint::include_modules!();
}
mod util;

use prelude::*;

fn refresh_all() {
    for mon in bar_keys() {
        unsafe {
            position_bar(mon);
            refresh(mon);
        }
    }
}

fn tick() {
    use prof::t;
    t("tick: sync_clock_timer", sync_clock_timer);
    t("tick: update_clocks", update_clocks);
    if t("tick: reload_if_changed", reload_if_changed) {
        apply_to_state();
        crate::theme::apply_theme_all();
        STATE.with(|s| s.borrow_mut().file_icons.clear());
    }
    unsafe {
        t("tick: hide_native_taskbars", || hide_native_taskbars());
        t("tick: sync_bars", || sync_bars());
        t("tick: finalize_bars", || finalize_bars());
        t("tick: finalize_popups", || finalize_popups());
    }
    t("tick: raise_tray", raise_tray);
    if t("tick: prune_dead", prune_dead) {
        push_tray();
    }
    save_cache();
    t("tick: forget_flashing_dead", forget_flashing_dead);
    t("tick: services::schedule", crate::services::schedule);
    t("tick: plugins::tick", crate::plugins::tick);
    t("tick: services::track_mail", crate::services::track_mail);
    t("tick: tasks::sync_services", crate::tasks::sync_services);
    t("tick: refresh_services_flyout", crate::popup::refresh_services_flyout);
    t("tick: settings::sync_open_window", crate::settings::sync_open_window);
    t("tick: refresh_all", refresh_all);
    prof::report();
}
// winit registers raw keyboard input, and Windows then skips our own low-level keyboard hook while
// a Helm window has focus: Win pressed in the launcher reached the shell, which gave the foreground
// to the hidden Search host, and the next open could not take keyboard focus.
struct NoRawInput;

impl slint::winit_030::CustomApplicationHandler for NoRawInput {
    fn resumed(&mut self, event_loop: &slint::winit_030::winit::event_loop::ActiveEventLoop) -> slint::winit_030::EventResult {
        event_loop.listen_device_events(slint::winit_030::winit::event_loop::DeviceEvents::Never);
        slint::winit_030::EventResult::Propagate
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--watchdog") {
        if let Some(pid) = args.get(2).and_then(|p| p.parse().ok()) {
            autostart::run_watchdog(pid);
        }
        return;
    }
    let after = (args.get(1).map(String::as_str) == Some("--after")).then(|| args.get(2)?.parse().ok()).flatten();
    update::finish(after);
    if !autostart::acquire_single_instance() {
        return;
    }
    util::install_crash_log();
    autostart::init();
    let mut watchdog = autostart::spawn_watchdog();
    if let Err(e) = slint::BackendSelector::new().with_winit_custom_application_handler(NoRawInput).select() {
        log(&format!("startup: could not select the winit backend: {e}"));
    }
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        apply_to_state();
        init_popups();
        sync_bars();
        install_zorder_hooks();
    }
    init_tray();
    start::install_win_key_hook();
    // Native handles only exist once the event loop runs, so finish setup quickly there.
    let setup = std::rc::Rc::new(slint::Timer::default());
    let setup2 = setup.clone();
    setup.start(slint::TimerMode::Repeated, Duration::from_millis(30), move || {
        unsafe {
            finalize_bars();
            finalize_popups();
        }
        refresh_all();
        if all_finalized() && popups_ready() {
            setup2.stop();
            // Heavy parts start only after the bars have painted.
            services::start();
            update::ensure_plugins();
            update::watch_plugins();
            start::prewarm();
        }
    });

    let refresh_timer = slint::Timer::default();
    refresh_timer.start(slint::TimerMode::Repeated, Duration::from_millis(500), tick);
    sync_clock_timer();
    let lang_timer = slint::Timer::default();
    lang_timer.start(slint::TimerMode::Repeated, Duration::from_millis(100), || prof::t("lang poll (100 ms)", crate::quick::sync_lang));

    let _ = slint::run_event_loop_until_quit();
    plugins::shutdown_all();
    shutdown_tray();
    unsafe { restore_native_taskbars() };
    if let Some(w) = watchdog.as_mut() {
        let _ = w.kill();
    }
}
