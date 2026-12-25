//! The bar's service strip: group buttons for plugin instances (mail, chat, launchers) and plugin chips.
//! Everything shown comes from the plugins (see `crate::plugins`); this module lays it out, tracks what
//! is new (flash, sound) and routes clicks back to the plugin that owns it.
use crate::plugins::{self, ChipEntry};
use crate::prelude::*;
use helm_plugin_protocol as hp;
use std::time::Instant;

// Width of one group button on the bar.
pub(crate) const SVC_BTN: f32 = 34.0;

pub(crate) const GROUPS: [(&str, &str); 2] = [("personal", "Personal"), ("work", "Work")];

// Finds the plugins and tells them which instances to run.
pub(crate) fn start() {
    plugins::start();
    sync_wanted();
}

// Enabled instances of enabled plugins whose group is in its hours.
fn sync_wanted() {
    let disabled = load_svc().disabled_plugins.clone();
    let wanted: Vec<ServiceCfg> = load_services()
        .into_iter()
        .filter(|c| c.enabled && group_visible(&c.group) && !disabled.contains(&c.plugin))
        .collect();
    plugins::sync_instances(&wanted);
}

// Called every tick: a scheduled group's instances stop outside its hours and start again in them.
pub(crate) fn schedule() {
    let key = load_svc().sched_group.clone();
    let vis = group_visible(&key);
    let kept = HELD.with(|h| h.get());
    if kept && !vis {
        // The last window closed after the day ended: clock out now so plugins wind down.
        HELD.with(|h| h.set(false));
        clock_out();
    } else {
        HELD.with(|h| h.set(vis && group_window_open(&key)));
    }
    sync_wanted();
}

// The schedule as plugins see it.
pub(crate) fn schedule_info() -> hp::Schedule {
    let o = load_svc();
    let (day_in, day_out, away) = clock_state();
    hp::Schedule {
        group: o.sched_group.clone(),
        days: o.sched_days as u8,
        start: o.sched_start.min(24) as u8,
        end: o.sched_end.min(24) as u8,
        clocked_in: day_in != 0 && day_in == today(),
        clocked_out: (day_out != 0 && day_out == today()) || today() < away,
        visible: GROUPS.iter().map(|(k, _)| (k.to_string(), group_visible(k))).collect(),
    }
}

// The scheduled group (the Work group by default) only shows on its days and hours.
pub(crate) fn group_visible(key: &str) -> bool {
    let o = load_svc();
    if key != o.sched_group {
        return true;
    }
    let (day_in, day_out, away) = clock_state();
    if day_out == today() {
        return false;
    }
    if day_in == today() {
        return true;
    }
    if CLOCK_OUT_TIMER.with(|t| t.running()) {
        return true;
    }
    if today() < away {
        return false;
    }
    let t = unsafe { GetLocalTime() };
    let (from, to) = (o.sched_start, o.sched_end);
    let hour = t.wHour as u32;
    let in_hours = if from <= to { (from..to).contains(&hour) } else { hour >= from || hour < to };
    (o.sched_days >> t.wDayOfWeek & 1 == 1 && in_hours) || group_window_open(key)
}

// A service of the group has its window on screen: the end of the day doesn't close it under the user.
fn group_window_open(key: &str) -> bool {
    load_services().iter().any(|c| {
        c.enabled
            && c.group == key
            && (!plugins::popup_rects_of(&c.id).is_empty() || !plugins::popup_rects_of(&c.plugin).is_empty())
    })
}

fn today() -> u32 {
    let t = unsafe { GetLocalTime() };
    t.wYear as u32 * 10000 + t.wMonth as u32 * 100 + t.wDay as u32
}

fn clock_file() -> Option<PathBuf> {
    config_dir().map(|d| d.join("clock.txt"))
}

// (day clocked in, day clocked out, first day back from being away) as YYYYMMDD, 0 when never; kept across restarts.
fn clock_state() -> (u32, u32, u32) {
    CLOCK.with(|c| {
        if c.get().is_none() {
            let text = clock_file().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
            let mut it = text.split_whitespace().map(|s| s.parse().unwrap_or(0));
            c.set(Some((it.next().unwrap_or(0), it.next().unwrap_or(0), it.next().unwrap_or(0))));
        }
        c.get().unwrap_or((0, 0, 0))
    })
}

fn set_clock_state(s: (u32, u32, u32)) {
    CLOCK.with(|c| c.set(Some(s)));
    if let Some(p) = clock_file() {
        let _ = std::fs::write(p, format!("{} {} {}", s.0, s.1, s.2));
    }
}

thread_local! {
    static CLOCK: Cell<Option<(u32, u32, u32)>> = const { Cell::new(None) };
    static CLOCK_OUT_TIMER: slint::Timer = slint::Timer::default();
    // The group was visible while a window was open.
    static HELD: Cell<bool> = const { Cell::new(false) };
}

// Clock in: the scheduled group shows for the rest of the day; ends being away.
fn clock_in() {
    CLOCK_OUT_TIMER.with(|t| t.stop());
    set_clock_state((today(), 0, 0));
    plugins::publish(hp::topics::CLOCK_IN, serde_json::Value::Null);
    schedule();
}

// Clock out: plugins get a few seconds to wind down (e.g. reset a chat status), then the group closes for the day.
fn clock_out() {
    away_until(clock_state().2);
}

// Clock out and stay out (vacation, sick leave): the group stays closed until `day` (YYYYMMDD), whatever the hours.
fn away_until(day: u32) {
    set_clock_state((0, clock_state().1, day));
    plugins::publish(hp::topics::CLOCK_OUT, serde_json::Value::Null);
    CLOCK_OUT_TIMER.with(|t| {
        t.start(slint::TimerMode::SingleShot, Duration::from_secs(8), || {
            set_clock_state((0, today(), clock_state().2));
            schedule();
        });
    });
}

// The group's kind and the monitor its menu opened on.
struct ClockProvider(usize, isize);

impl MenuProvider for ClockProvider {
    fn applies_to(&self, _: &AppInfo) -> bool {
        true
    }
    fn items(&self, _: &AppInfo) -> Vec<MenuItem> {
        let item = |id, label: &str| MenuItem { id, label: label.into(), enabled: true };
        let away = clock_state().2;
        let mut v = if today() < away {
            vec![item(1, &format!("Clock in (away until {})", crate::calendar::short_date(away)))]
        } else {
            vec![item(1, "Clock in")]
        };
        if GROUPS.get(self.0).is_some_and(|g| g.0 == load_svc().sched_group) {
            v.push(item(2, "Clock out"));
            v.push(item(3, "Away until\u{2026}"));
        }
        v
    }
    fn run(&self, id: usize, _: &AppInfo) {
        match id {
            1 => clock_in(),
            3 => crate::popup::pick_date(self.1, "Away \u{2013} pick the day you're back", away_until),
            _ => clock_out(),
        }
    }
}

// Right click on a group button: clock in or out, or go away until some day.
pub(crate) fn group_right_clicked(monitor: isize, kind: usize) {
    crate::popup::open_menu(monitor, vec![Box::new(ClockProvider(kind, monitor))], AppInfo::default());
}

// Menu ids of plugin-provided entries start here.
const PLUGIN_ITEMS: usize = 100;

fn plugin_items(items: &[hp::MenuItem]) -> impl Iterator<Item = MenuItem> + '_ {
    items.iter().enumerate().map(|(i, m)| MenuItem { id: PLUGIN_ITEMS + i, label: m.label.clone(), enabled: m.enabled })
}

struct ServiceProvider {
    id: String,
    extra: Vec<hp::MenuItem>,
}

impl MenuProvider for ServiceProvider {
    fn applies_to(&self, _: &AppInfo) -> bool {
        true
    }
    fn items(&self, _: &AppInfo) -> Vec<MenuItem> {
        let item = |id, label: &str| MenuItem { id, label: label.into(), enabled: true };
        let mut v: Vec<MenuItem> = plugin_items(&self.extra).collect();
        v.push(item(1, "Open"));
        v.push(item(2, "Settings"));
        v
    }
    fn run(&self, id: usize, _: &AppInfo) {
        match id {
            1 => open(&self.id),
            2 => open_service_settings(&self.id),
            _ => {
                if let Some(m) = self.extra.get(id.wrapping_sub(PLUGIN_ITEMS)) {
                    plugins::instance_menu_run(&self.id, &m.id);
                }
            }
        }
    }
}

// Right click on a service row: the plugin's own entries, open, or jump to its settings page.
pub(crate) fn service_right_clicked(monitor: isize, id: String) {
    let extra = plugins::instance_menu(&id);
    crate::popup::open_menu(monitor, vec![Box::new(ServiceProvider { id, extra })], AppInfo::default());
}

// Opens Settings on the Services tab at the page of this service.
pub(crate) fn open_service_settings(id: &str) {
    crate::settings::open_services_page(Some(id), None);
}

// Opens Settings on the Services tab at the page of this plugin.
pub(crate) fn open_plugin_settings(plugin: &str) {
    crate::settings::open_services_page(None, Some(plugin));
}

// ---------- what the plugins report ----------

// A configured, enabled instance that its plugin reports as shown.
struct Shown {
    cfg: ServiceCfg,
    status: hp::StatusUpdate,
    items: Option<hp::ItemsUpdate>,
}

impl Shown {
    fn name(&self) -> String {
        self.status.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| self.cfg.name.clone())
    }

    // Items that count as notifications (a launcher's list doesn't).
    fn notify_items(&self) -> &[hp::Item] {
        self.items.as_ref().filter(|u| u.notify).map_or(&[], |u| &u.items)
    }
}

fn shown() -> Vec<Shown> {
    load_services()
        .into_iter()
        .filter(|c| c.enabled)
        .filter_map(|cfg| {
            let status = plugins::status(&cfg.id).filter(|s| !s.hidden)?;
            Some(Shown { items: plugins::items(&cfg.id), cfg, status })
        })
        .collect()
}

fn in_group(all: &[Shown], kind: usize) -> Vec<&Shown> {
    let Some((key, _)) = GROUPS.get(kind) else { return Vec::new() };
    all.iter().filter(|s| s.cfg.group == *key).collect()
}

// Instance + item key, the identity used for flashing and hiding marked items.
fn item_id(instance: &str, key: &str) -> String {
    format!("{instance}\n{key}")
}

// Services with an item list flash while any of their items does; others use their attention flag.
fn flashing(s: &Shown) -> bool {
    if !s.cfg.flash || !load_svc().flash {
        return false;
    }
    let items = s.notify_items();
    if items.is_empty() {
        s.status.attention
    } else {
        FLASH.with(|f| {
            let f = f.borrow();
            items.iter().any(|m| f.contains(&item_id(&s.cfg.id, &m.key)))
        })
    }
}

fn group_item(name: &str, kind: usize, rows: &[&Shown]) -> SvcItem {
    SvcItem {
        name: name.into(),
        kind: kind as i32,
        count: rows.iter().map(|s| s.status.unread as i32).sum(),
        meeting: rows.iter().any(|s| s.status.in_call),
        signin: rows.iter().any(|s| s.status.signin),
        flashing: rows.iter().any(|s| flashing(s)),
        icon: slint::Image::default(),
        has_icon: false,
    }
}

fn row_item(kind: usize, s: &Shown, scale: f32) -> SvcItem {
    let mut it = group_item(&s.name(), kind, &[s]);
    if let Some(img) = plugins::icon_of(&s.cfg.id, &s.cfg.plugin, scale) {
        it.icon = img;
        it.has_icon = true;
    }
    it
}

// Kinds from here up are services in no group: one bar button each (kind - UNGROUPED_BASE indexes them).
const UNGROUPED_BASE: usize = 100;

fn ungrouped(all: &[Shown]) -> Vec<&Shown> {
    all.iter().filter(|s| !GROUPS.iter().any(|(k, _)| *k == s.cfg.group) && group_visible(&s.cfg.group)).collect()
}

fn ungrouped_at(all: &[Shown], kind: usize) -> Option<&Shown> {
    ungrouped(all).get(kind.checked_sub(UNGROUPED_BASE)?).copied()
}

// One button per visible group that has at least one shown instance, then one per ungrouped service.
pub(crate) fn groups(scale: f32) -> Vec<SvcItem> {
    let all = shown();
    let mut out: Vec<SvcItem> = GROUPS
        .iter()
        .enumerate()
        .filter_map(|(k, (key, name))| {
            if !group_visible(key) {
                return None;
            }
            let rows = in_group(&all, k);
            (!rows.is_empty()).then(|| group_item(name, k, &rows))
        })
        .collect();
    out.extend(ungrouped(&all).into_iter().enumerate().map(|(i, s)| row_item(UNGROUPED_BASE + i, s, scale)));
    out
}

// Click on a bar button: a group opens its flyout, an ungrouped service opens itself.
pub(crate) fn svc_clicked(monitor: isize, kind: usize) {
    if kind < UNGROUPED_BASE {
        crate::popup::toggle_services_flyout(monitor, kind);
    } else if let Some(id) = ungrouped_at(&shown(), kind).map(|s| s.cfg.id.clone()) {
        crate::popup::close_popups();
        open_toggle(&id);
    }
}

// Middle click on an ungrouped service's button: opens its window.
pub(crate) fn svc_middle_clicked(kind: usize) {
    if let Some(id) = ungrouped_at(&shown(), kind).map(|s| s.cfg.id.clone()) {
        crate::popup::close_popups();
        open_toggle(&id);
    }
}

// Right click on a bar button: a group's clock menu, or the service's own menu.
pub(crate) fn svc_right_clicked(monitor: isize, kind: usize) {
    if kind < UNGROUPED_BASE {
        group_right_clicked(monitor, kind);
    } else if let Some(id) = ungrouped_at(&shown(), kind).map(|s| s.cfg.id.clone()) {
        service_right_clicked(monitor, id);
    }
}

// (row for the flyout, instance id) for each instance in a group.
pub(crate) fn members(kind: usize, scale: f32) -> Vec<(SvcItem, String)> {
    let all = shown();
    in_group(&all, kind).into_iter().map(|s| (row_item(kind, s, scale), s.cfg.id.clone())).collect()
}

fn item_name(m: &hp::Item) -> String {
    match (m.from.is_empty(), m.title.is_empty()) {
        (false, false) => format!("{} \u{2014} {}", m.from, m.title),
        (true, _) => m.title.clone(),
        (false, true) => m.from.clone(),
    }
}

// The item list of an instance (unread mail, chats, launcher entries), each with its key.
pub(crate) fn mail_rows(id: &str, scale: f32) -> Vec<(SvcItem, String)> {
    let Some(s) = shown().into_iter().find(|s| s.cfg.id == id) else { return Vec::new() };
    let Some(u) = s.items.as_ref().filter(|u| !u.items.is_empty()) else { return Vec::new() };
    let base = row_item(0, &s, scale);
    MARKED.with(|m| m.borrow_mut().retain(|_, t| t.elapsed() < MARKED_HIDE));
    let max = if u.notify { load_svc().mail_max.max(1) as usize } else { usize::MAX };
    u.items
        .iter()
        .filter(|m| !MARKED.with(|h| h.borrow().contains_key(&item_id(id, &m.key))))
        .take(max)
        .map(|m| {
            let flashing = FLASH.with(|f| f.borrow().contains(&item_id(id, &m.key)));
            (SvcItem { name: item_name(m).into(), count: 0, meeting: false, signin: false, flashing, ..base.clone() }, m.key.clone())
        })
        .collect()
}

// ---------- the bar strip ----------

thread_local! {
    // The strip as last laid out, left to right: (key, width). Keys are "group:<key>" or "chip:<plugin>/<id>".
    static STRIP: RefCell<Vec<(String, f32)>> = const { RefCell::new(Vec::new()) };
    // Order being previewed while a button is dragged.
    static STRIP_DRAG: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
    // (plugin, chip id) of each chip in the bars' chip models, by index.
    static CHIP_KEYS: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) };
}

fn group_key(kind: usize) -> String {
    if kind >= UNGROUPED_BASE {
        return ungrouped_at(&shown(), kind).map_or_else(String::new, |s| format!("svc:{}", s.cfg.id));
    }
    format!("group:{}", GROUPS.get(kind).map_or("", |g| g.0))
}

fn visible_chips() -> Vec<ChipEntry> {
    plugins::chips()
        .into_iter()
        .filter(|c| c.chip.group.as_deref().is_none_or(group_visible) && c.chip.segments.iter().any(|s| !s.text.is_empty()))
        .collect()
}

// Lays out a chip's text runs; returns them and the chip's width.
fn chip_layout(c: &hp::Chip) -> (Vec<ChipSeg>, f32) {
    let mut x = 0.0;
    let mut segs: Vec<ChipSeg> = Vec::new();
    for s in c.segments.iter().filter(|s| !s.text.is_empty()) {
        let m = unsafe { crate::tasks::measure_text(&s.text) };
        // Bold runs (countdowns) snap so the width only changes now and then while the text ticks.
        let mut w = if s.bold { (m * 1.25 / 12.0).ceil() * 12.0 } else { m * 1.12 + 4.0 };
        if let Some(max) = s.max_width {
            w = w.min(max.max(0.0));
        }
        if !segs.is_empty() {
            x += 8.0;
        }
        let color = s.color.map(|c| slint::Color::from_rgb_u8((c >> 16) as u8, (c >> 8) as u8, c as u8));
        segs.push(ChipSeg { text: s.text.as_str().into(), color: color.unwrap_or_default(), has_color: color.is_some(), bold: s.bold, x, w });
        x += w;
    }
    (segs, x + 12.0)
}

// Orders the present buttons: the dragged or saved order first, anything unlisted after in default order.
fn strip_order(present: &[(String, f32)]) -> Vec<(String, f32)> {
    let saved = STRIP_DRAG.with(|d| d.borrow().clone()).unwrap_or_else(|| load_svc().bar_order.clone());
    let mut out: Vec<(String, f32)> = saved.iter().filter_map(|k| present.iter().find(|p| p.0 == *k).cloned()).collect();
    for p in present {
        if !out.iter().any(|o| o.0 == p.0) {
            out.push(p.clone());
        }
    }
    out
}

fn set_floats(model: ModelRc<f32>, values: Vec<f32>) -> ModelRc<f32> {
    if model.row_count() == values.len() {
        for (i, v) in values.into_iter().enumerate() {
            if model.row_data(i) != Some(v) {
                model.set_row_data(i, v);
            }
        }
        model
    } else {
        ModelRc::new(VecModel::from(values))
    }
}

// Updates the chip model in place, so unchanged chips don't re-render.
fn set_chips(ui: &BarWindow, chips: Vec<(Vec<ChipSeg>, f32, f32)>) {
    let current = ui.get_chips();
    let to_item = |(segs, w, pos): (Vec<ChipSeg>, f32, f32)| ChipItem { segs: ModelRc::new(VecModel::from(segs)), w, pos };
    if current.row_count() != chips.len() {
        ui.set_chips(ModelRc::new(VecModel::from(chips.into_iter().map(to_item).collect::<Vec<_>>())));
        crate::tasks::CHIP_CHANGED.with(|c| c.set(true));
        return;
    }
    for (i, (segs, w, pos)) in chips.into_iter().enumerate() {
        let Some(old) = current.row_data(i) else { continue };
        let same = old.segs.row_count() == segs.len() && segs.iter().enumerate().all(|(j, s)| old.segs.row_data(j).as_ref() == Some(s));
        if same && old.w == w && old.pos == pos {
            continue;
        }
        if !same {
            crate::tasks::CHIP_CHANGED.with(|c| c.set(true));
        }
        let segs = if same { old.segs.clone() } else { ModelRc::new(VecModel::from(segs)) };
        current.set_row_data(i, ChipItem { segs, w, pos });
    }
}

// Fills a bar's groups and chips (none when this bar doesn't show services) and returns the width they take.
pub(crate) fn sync_bar(ui: &BarWindow, on: bool) -> f32 {
    let items = if on { groups(ui.window().scale_factor()) } else { Vec::new() };
    let chips = if on { visible_chips() } else { Vec::new() };
    let laid: Vec<(Vec<ChipSeg>, f32)> = chips.iter().map(|c| chip_layout(&c.chip)).collect();
    let mut present: Vec<(String, f32)> = chips.iter().zip(&laid).map(|(c, l)| (c.key(), l.1)).collect();
    present.extend(items.iter().map(|i| (group_key(i.kind as usize), SVC_BTN)));
    let order = strip_order(&present);
    let mut from_right: HashMap<String, f32> = HashMap::new();
    let mut acc = 0.0;
    for (k, w) in order.iter().rev() {
        from_right.insert(k.clone(), acc);
        acc += w;
    }
    let pos: Vec<f32> = items.iter().map(|i| from_right.get(&group_key(i.kind as usize)).copied().unwrap_or(0.0)).collect();
    ui.set_svc_pos(set_floats(ui.get_svc_pos(), pos));
    ui.set_strip_w(acc);
    if on {
        CHIP_KEYS.with(|k| *k.borrow_mut() = chips.iter().map(|c| (c.plugin.clone(), c.chip.id.clone())).collect());
        STRIP.with(|s| *s.borrow_mut() = order);
    }
    let chip_rows = chips.iter().zip(laid).map(|(c, (segs, w))| (segs, w, from_right.get(&c.key()).copied().unwrap_or(0.0))).collect();
    set_chips(ui, chip_rows);
    let current = ui.get_svc();
    if current.row_count() == items.len() {
        for (i, it) in items.into_iter().enumerate() {
            if current.row_data(i).is_none_or(|r| r != it) {
                current.set_row_data(i, it);
            }
        }
    } else {
        ui.set_svc(ModelRc::new(VecModel::from(items)));
    }
    acc
}

// Whether a bar's service buttons (counts, flash, sign-in mark) differ from what the plugins report now.
pub(crate) fn bar_stale(ui: &BarWindow, on: bool) -> bool {
    let items = if on { groups(ui.window().scale_factor()) } else { Vec::new() };
    let current = ui.get_svc();
    // Icons are left out: images don't compare equal reliably, and a new one comes with a status change.
    let key = |it: &SvcItem| (it.name.clone(), it.kind, it.count, it.meeting, it.signin, it.flashing, it.has_icon);
    current.row_count() != items.len() || items.iter().enumerate().any(|(i, it)| current.row_data(i).is_none_or(|r| key(&r) != key(it)))
}

// UI key of a strip button (group kind, or 1000 + chip index) to its saved-order key.
fn strip_key(key: i32) -> Option<String> {
    if key >= 1000 {
        CHIP_KEYS.with(|k| k.borrow().get((key - 1000) as usize).map(|(p, id)| format!("chip:{p}/{id}")))
    } else {
        usize::try_from(key).ok().filter(|k| *k < GROUPS.len() || *k >= UNGROUPED_BASE).map(group_key)
    }
}

// Live preview while a strip button is dragged; `center` is its distance from the strip's right end.
pub(crate) fn strip_drag_moved(monitor: isize, key: i32, center: f32) {
    let Some(key) = strip_key(key) else { return };
    let layout = STRIP.with(|s| s.borrow().clone());
    // Insert where the dragged button's centre falls among the other buttons, so unequal widths can't flip-flop.
    let others: Vec<&(String, f32)> = layout.iter().rev().filter(|p| p.0 != key).collect();
    let mut acc = 0.0;
    let mut slot = 0;
    for (_, w) in &others {
        if acc + w / 2.0 < center {
            slot += 1;
        }
        acc += w;
    }
    let mut list: Vec<String> = others.iter().map(|p| p.0.clone()).collect();
    list.reverse();
    list.insert(others.len() - slot, key.clone());
    if list == layout.iter().map(|p| p.0.clone()).collect::<Vec<_>>() && STRIP_DRAG.with(|d| d.borrow().is_none()) {
        return;
    }
    STRIP_DRAG.with(|d| *d.borrow_mut() = Some(list));
    crate::tasks::push_ui(monitor);
}

// Drop: saves the previewed order.
pub(crate) fn strip_dropped(monitor: isize, key: i32, center: f32) {
    strip_drag_moved(monitor, key, center);
    if let Some(list) = STRIP_DRAG.with(|d| d.borrow_mut().take()) {
        update_svc(|s| s.bar_order = list);
    }
    crate::tasks::push_ui(monitor);
}

// ---------- chips ----------

pub(crate) fn find_chip(plugin: &str, id: &str) -> Option<ChipEntry> {
    plugins::chips().into_iter().find(|c| c.plugin == plugin && c.chip.id == id)
}

fn chip_at(index: usize) -> Option<ChipEntry> {
    let (plugin, id) = CHIP_KEYS.with(|k| k.borrow().get(index).cloned())?;
    find_chip(&plugin, &id)
}

// The rows a chip's flyout lists.
pub(crate) fn chip_lines(plugin: &str, id: &str) -> Vec<ChipLine> {
    let Some(c) = find_chip(plugin, id) else { return Vec::new() };
    c.chip
        .rows
        .iter()
        .map(|r| ChipLine {
            title: r.title.as_str().into(),
            time: r.time.as_str().into(),
            state: r.state as i32,
            status: r.status.as_str().into(),
            action_label: r.action_label.as_str().into(),
        })
        .collect()
}

pub(crate) fn chip_row_key(plugin: &str, id: &str, index: usize) -> Option<String> {
    find_chip(plugin, id)?.chip.rows.get(index).map(|r| r.key.clone())
}

// Click: a chip with rows opens its flyout, else the plugin handles the click.
pub(crate) fn chip_clicked(monitor: isize, index: usize) {
    let Some(c) = chip_at(index) else { return };
    if c.chip.rows.is_empty() {
        crate::popup::close_popups();
        plugins::chip_action(&c.plugin, &c.chip.id, None, "click");
    } else {
        crate::popup::toggle_chip_flyout(monitor, &c.plugin, &c.chip.id);
    }
}

struct ChipProvider(ChipEntry);

impl MenuProvider for ChipProvider {
    fn applies_to(&self, _: &AppInfo) -> bool {
        true
    }
    fn items(&self, _: &AppInfo) -> Vec<MenuItem> {
        let mut v: Vec<MenuItem> = plugin_items(&self.0.menu).collect();
        v.push(MenuItem { id: 1, label: "Settings".into(), enabled: true });
        v
    }
    fn run(&self, id: usize, _: &AppInfo) {
        if id == 1 {
            open_plugin_settings(&self.0.plugin);
        } else if let Some(m) = self.0.menu.get(id.wrapping_sub(PLUGIN_ITEMS)) {
            plugins::chip_menu_run(&self.0.plugin, &self.0.chip.id, &m.id);
        }
    }
}

pub(crate) fn chip_right_clicked(monitor: isize, index: usize) {
    if let Some(c) = chip_at(index) {
        crate::popup::open_menu(monitor, vec![Box::new(ChipProvider(c))], AppInfo::default());
    }
}

pub(crate) fn chip_tip(index: usize) -> String {
    chip_at(index).and_then(|c| c.chip.tooltip).unwrap_or_default()
}

// ---------- actions ----------

pub(crate) fn open(id: &str) {
    plugins::open(id, None);
}

// Open from a bar or flyout click: a window already on screen is hidden instead.
pub(crate) fn open_toggle(id: &str) {
    plugins::open_toggle(id);
}

pub(crate) fn open_item(id: &str, key: &str) {
    plugins::item_action(id, key, hp::ItemActionKind::Open, None);
}

pub(crate) fn open_panel(id: &str, key: &str, rect: (i32, i32, i32, i32)) {
    let (x, y, w, h) = rect;
    plugins::item_action(id, key, hp::ItemActionKind::OpenPanel, Some(hp::Rect { x, y, w, h }));
}

// Asks the plugin to mark an item read; it is hidden at once and shows again if still there after a minute.
pub(crate) fn mark_read(id: &str, key: &str) {
    plugins::item_action(id, key, hp::ItemActionKind::MarkRead, None);
    MARKED.with(|m| m.borrow_mut().insert(item_id(id, key), Instant::now()));
}

// Group button !: opens every instance of the group that needs signing in again.
pub(crate) fn signin_clicked(kind: usize) {
    let all = shown();
    let rows = if kind >= UNGROUPED_BASE { ungrouped_at(&all, kind).into_iter().collect() } else { in_group(&all, kind) };
    for s in rows.into_iter().filter(|s| s.status.signin) {
        plugins::open(&s.cfg.id, None);
    }
}

// Mouse over a flashing item stops its flash.
pub(crate) fn mail_seen(id: &str, key: &str) {
    if FLASH.with(|f| f.borrow_mut().remove(&item_id(id, key))) {
        plugins::item_action(id, key, hp::ItemActionKind::Seen, None);
    }
}

const MARKED_HIDE: Duration = Duration::from_secs(60);

thread_local! {
    // Items just marked read: hidden from the list at once, shown again if still there after a minute.
    static MARKED: RefCell<HashMap<String, Instant>> = RefCell::new(HashMap::new());
    // Notify keys ever listed, items new since start-up that still flash, and when each instance was first seen.
    static SEEN: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    static FLASH: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    static SIGNIN: RefCell<HashMap<String, bool>> = RefCell::new(HashMap::new());
    static COUNTS: RefCell<HashMap<String, u32>> = RefCell::new(HashMap::new());
    static FIRST: RefCell<HashMap<String, Instant>> = RefCell::new(HashMap::new());
}

// Called every tick: items that appeared since an instance settled flash and sound.
pub(crate) fn track_mail() {
    let o = load_svc();
    let settle = Duration::from_secs(o.flash_settle_s as u64);
    let mut chime = false;
    let mut expired = false;
    let mut live: HashSet<String> = HashSet::new();
    for s in shown() {
        let id = &s.cfg.id;
        let settled = FIRST.with(|f| f.borrow_mut().entry(id.clone()).or_insert_with(Instant::now).elapsed() > settle);
        for m in s.notify_items() {
            let key = item_id(id, &m.key);
            live.insert(key.clone());
            // A chat with a newer last message has a new notify key, so it sounds again.
            let fresh = SEEN.with(|seen| seen.borrow_mut().insert(item_id(id, m.notify_key.as_deref().unwrap_or(&m.key))));
            if fresh && settled {
                FLASH.with(|f| f.borrow_mut().insert(key));
                chime = true;
            }
        }
        if SIGNIN.with(|m| m.borrow_mut().insert(id.clone(), s.status.signin)) == Some(false) && s.status.signin {
            expired = true;
        }
        // Any rise in an unread count is a notification too (services without an item list, re-unread mail).
        let prev = COUNTS.with(|c| c.borrow_mut().insert(id.clone(), s.status.unread));
        if settled && prev.is_some_and(|p| s.status.unread > p) {
            chime = true;
        }
    }
    // Items that are gone stop flashing.
    FLASH.with(|f| f.borrow_mut().retain(|k| live.contains(k)));
    if chime && o.sound {
        notify_sound();
    }
    if expired && o.signin_alert {
        signin_sound();
    }
}

// A plugin asked for a sound: "signin" (session expired), anything else the new-item sound.
pub(crate) fn play(kind: &str) {
    let o = load_svc();
    if kind == "signin" {
        if o.signin_alert {
            signin_sound();
        }
    } else if o.sound {
        notify_sound();
    }
}

// Plays the custom sound if one is set, else the Windows notification sound.
pub(crate) fn notify_sound() {
    play_sound(&load_svc().sound_file.clone());
}

// The session-expired sound: its own file when set, else the regular alert sound.
pub(crate) fn signin_sound() {
    let file = load_svc().signin_sound_file.clone();
    if file.is_empty() || !config_dir().unwrap_or_default().join(&file).is_file() {
        notify_sound();
    } else {
        play_sound(&file);
    }
}

fn play_sound(file: &str) {
    use windows::Win32::Media::Audio::{PlaySoundW, SND_ALIAS, SND_ASYNC, SND_NODEFAULT};
    use windows::Win32::Media::Multimedia::mciSendStringW;
    let path = config_dir().unwrap_or_default().join(file);
    if !file.is_empty() && path.is_file() {
        let cmd = |s: String| {
            let w = to_wide(&s);
            unsafe { mciSendStringW(PCWSTR(w.as_ptr()), None, None) }
        };
        cmd("close helmsound".into());
        if cmd(format!("open \"{}\" alias helmsound", path.display())) == 0 {
            cmd("play helmsound from 0".into());
            return;
        }
    }
    unsafe {
        let _ = PlaySoundW(w!("Notification.Default"), None, SND_ALIAS | SND_ASYNC | SND_NODEFAULT);
    }
}

// ---------- tooltips ----------

// Tooltip for the n-th listed item: sender, subject and a preview of the body.
pub(crate) fn mail_tip(id: &str, index: usize) -> String {
    if !load_svc().mail_preview {
        return String::new();
    }
    let Some(key) = mail_rows(id, 1.0).get(index).map(|r| r.1.clone()) else { return String::new() };
    let Some(u) = plugins::items(id) else { return String::new() };
    let Some(m) = u.items.iter().find(|m| m.key == key) else { return String::new() };
    let head = if m.from.is_empty() || m.title.is_empty() { format!("{}{}", m.from, m.title) } else { format!("{}\n{}", m.from, m.title) };
    if m.preview.is_empty() { head } else { format!("{head}\n\n{}", m.preview) }
}

fn describe(s: &Shown) -> String {
    if let Some(t) = s.status.tooltip.as_ref().filter(|t| !t.is_empty()) {
        return t.clone();
    }
    let name = s.name();
    let call = if s.status.in_call { " (in a meeting)" } else { "" };
    if s.status.signin {
        return format!("{name}: sign in again");
    }
    match s.status.unread {
        0 => format!("{name}: no unread{call}"),
        n => format!("{name}: {n} unread{call}"),
    }
}

// Tooltip for a bar group button: one line per instance.
pub(crate) fn group_tip(kind: usize) -> String {
    if kind >= UNGROUPED_BASE {
        return ungrouped_at(&shown(), kind).map(describe).unwrap_or_default();
    }
    let Some((_, name)) = GROUPS.get(kind) else { return String::new() };
    let all = shown();
    let lines: Vec<String> = in_group(&all, kind).into_iter().map(describe).collect();
    format!("{name}\n{}", lines.join("\n"))
}

pub(crate) fn row_tip(kind: usize, index: usize) -> String {
    let all = shown();
    in_group(&all, kind).get(index).map(|s| describe(s)).unwrap_or_default()
}
