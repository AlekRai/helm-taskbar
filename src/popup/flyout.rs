use super::*;

pub(super) fn fly_size(n: usize, scale: f32) -> (i32, i32, i32) {
    let max_cols = load_ui().tray_cols.clamp(2, 10) as usize;
    let cols = n.clamp(1, max_cols);
    let rows = n.max(1).div_ceil(cols);
    (cols as i32, ((cols as f32 * 38.0 + 10.0) * scale).round() as i32, ((rows as f32 * 38.0 + 10.0) * scale).round() as i32)
}

pub(crate) fn toggle_tray_flyout(monitor: isize) {
    hide_tip();
    if POPUPS.with(|p| p.borrow().as_ref().is_some_and(|p| p.fly_open)) {
        close_popups();
        return;
    }
    let recent = TRACK
        .with(|t| t.closed_at.take())
        .is_some_and(|(t, k, m)| k == 3 && m == monitor && t.elapsed() < Duration::from_millis(400))
        && TRACK.with(|t| t.fly_kind.get()) == TRAY_KIND;
    let items = crate::tray::overflow_items();
    if recent || items.is_empty() {
        return;
    }
    let Some((rect, scale)) = with_bar(monitor, |b| (b.rect, b.scale)) else { return };
    TRACK.with(|t| t.open_mon.set(monitor));
    TRACK.with(|t| t.fly_mon.set(monitor));
    TRACK.with(|t| t.fly_kind.set(TRAY_KIND));
    close_popups();
    let Some((ui, hwnd)) = POPUPS.with(|p| p.borrow().as_ref().map(|p| (p.fly.clone_strong(), p.fly_hwnd))) else {
        return;
    };
    if hwnd.0.is_null() {
        return;
    }
    ui.set_svcs(ModelRc::default());
    ui.set_mail(ModelRc::default());
    ui.set_chip_rows(ModelRc::default());
    let (cols, w, h) = fly_size(items.len(), scale);
    ui.set_cols(cols);
    ui.set_items(ModelRc::new(VecModel::from(items)));
    show_fly(hwnd, rect, w, h, scale);
}

fn show_fly(hwnd: HWND, rect: RECT, w: i32, h: i32, scale: f32) {
    let mut cursor = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut cursor);
    }
    let x = (cursor.x - w / 2).clamp(rect.left + GAP, (rect.right - w - GAP).max(rect.left + GAP));
    place(hwnd, x, rect.top - h - GAP, w, h, scale);
    POPUPS.with(|p| p.borrow_mut().as_mut().map(|p| p.fly_open = true));
    start_dismiss();
}

const SVC_FLY_WIDTH: f32 = 220.0;
const MAIL_FLY_WIDTH: f32 = 440.0;
const MAIL_FLY_MIN_WIDTH: f32 = 240.0;

// Fits the mail list to its longest title (name column starts at 38px, tick button takes 42px, 12px margin).
fn mail_panel_width(rows: &[(SvcItem, String)]) -> f32 {
    let longest = rows.iter().map(|r| unsafe { crate::tasks::measure_text(r.0.name.as_str()) }).fold(0.0, f32::max);
    // Slint renders 13px text a little wider than the 14px GDI measurement scaled down.
    (38.0 + 42.0 + 12.0 + longest * 1.05).clamp(MAIL_FLY_MIN_WIDTH, MAIL_FLY_WIDTH)
}
const MAIL_PANEL_WIDTH: f32 = 560.0;
const MAIL_PANEL_HEIGHT: f32 = 760.0;

fn svc_fly_size(n: usize, scale: f32) -> (i32, i32) {
    ((SVC_FLY_WIDTH * scale).round() as i32, ((n as f32 * 34.0 + 10.0) * scale).round() as i32)
}

// Opens the flyout listing the services of one bar group (0 personal, 1 work).
pub(crate) fn toggle_services_flyout(monitor: isize, kind: usize) {
    hide_tip();
    if POPUPS.with(|p| p.borrow().as_ref().is_some_and(|p| p.fly_open)) {
        close_popups();
        return;
    }
    let recent = TRACK
        .with(|t| t.closed_at.take())
        .is_some_and(|(t, k, m)| k == 3 && m == monitor && t.elapsed() < Duration::from_millis(400))
        && TRACK.with(|t| t.fly_kind.get()) == kind as i32;
    let Some((rect, scale)) = with_bar(monitor, |b| (b.rect, b.scale)) else { return };
    let rows = crate::services::members(kind, scale);
    if recent || rows.is_empty() {
        return;
    }
    TRACK.with(|t| {
        t.open_mon.set(monitor);
        t.fly_mon.set(monitor);
        t.fly_kind.set(kind as i32);
    });
    close_popups();
    let Some((ui, hwnd)) = POPUPS.with(|p| p.borrow().as_ref().map(|p| (p.fly.clone_strong(), p.fly_hwnd))) else {
        return;
    };
    if hwnd.0.is_null() {
        return;
    }
    ui.set_items(ModelRc::default());
    ui.set_mail(ModelRc::default());
    ui.set_chip_rows(ModelRc::default());
    ui.set_sel_svc(-1);
    ui.set_svcs(ModelRc::new(VecModel::from(rows.into_iter().map(|r| r.0).collect::<Vec<_>>())));
    let (w, h) = svc_fly_size(ui.get_svcs().row_count(), scale);
    show_fly(hwnd, rect, w, h, scale);
}

const CHIP_FLY_WIDTH: f32 = 340.0;

fn chip_fly_height(n: usize, scale: f32) -> i32 {
    ((n as f32 * 46.0 + 10.0) * scale).round() as i32
}

// Opens the flyout listing a plugin chip's rows (e.g. today's meetings, each with a Join button).
pub(crate) fn toggle_chip_flyout(monitor: isize, plugin: &str, chip: &str) {
    hide_tip();
    if POPUPS.with(|p| p.borrow().as_ref().is_some_and(|p| p.fly_open)) {
        close_popups();
        return;
    }
    let same_chip = TRACK.with(|t| *t.chip.borrow() == (plugin.to_string(), chip.to_string()));
    let recent = TRACK
        .with(|t| t.closed_at.take())
        .is_some_and(|(t, k, m)| k == 3 && m == monitor && t.elapsed() < Duration::from_millis(400))
        && TRACK.with(|t| t.fly_kind.get()) == CHIP_KIND
        && same_chip;
    let rows = crate::services::chip_lines(plugin, chip);
    let Some((rect, scale)) = with_bar(monitor, |b| (b.rect, b.scale)) else { return };
    if recent || rows.is_empty() {
        return;
    }
    TRACK.with(|t| {
        t.open_mon.set(monitor);
        t.fly_mon.set(monitor);
        t.fly_kind.set(CHIP_KIND);
        *t.chip.borrow_mut() = (plugin.to_string(), chip.to_string());
    });
    close_popups();
    let Some((ui, hwnd)) = POPUPS.with(|p| p.borrow().as_ref().map(|p| (p.fly.clone_strong(), p.fly_hwnd))) else {
        return;
    };
    if hwnd.0.is_null() {
        return;
    }
    ui.set_items(ModelRc::default());
    ui.set_mail(ModelRc::default());
    ui.set_svcs(ModelRc::default());
    ui.set_sel_svc(-1);
    let n = rows.len();
    ui.set_chip_rows(ModelRc::new(VecModel::from(rows)));
    show_fly(hwnd, rect, (CHIP_FLY_WIDTH * scale).round() as i32, chip_fly_height(n, scale), scale);
}

// A click on a row of the open chip flyout, or on its button: the plugin handles it.
pub(crate) fn chip_row_action(index: usize, action: &str) {
    let (plugin, chip) = TRACK.with(|t| t.chip.borrow().clone());
    let key = crate::services::chip_row_key(&plugin, &chip, index);
    close_popups();
    if key.is_some() {
        crate::plugins::chip_action(&plugin, &chip, key, action);
    }
}

// Keeps the open chip flyout's rows current; closes it when the chip or its rows are gone.
fn refresh_chip_rows() {
    let Some((ui, hwnd)) = POPUPS.with(|p| p.try_borrow().ok().and_then(|p| p.as_ref().map(|p| (p.fly.clone_strong(), p.fly_hwnd)))) else {
        return;
    };
    let (plugin, chip) = TRACK.with(|t| t.chip.borrow().clone());
    let rows = crate::services::chip_lines(&plugin, &chip);
    let current = ui.get_chip_rows();
    if rows.is_empty() {
        close_popups();
        return;
    }
    if rows.len() != current.row_count() {
        let scale = with_bar(TRACK.with(|t| t.fly_mon.get()), |b| b.scale).unwrap_or(1.0);
        let h = chip_fly_height(rows.len(), scale);
        ui.set_chip_rows(ModelRc::new(VecModel::from(rows)));
        unsafe {
            let mut r = RECT::default();
            if GetWindowRect(hwnd, &mut r).is_ok() {
                let _ = SetWindowPos(hwnd, None, r.left, r.bottom - h, r.right - r.left, h, SWP_NOACTIVATE | SWP_NOZORDER);
            }
        }
        return;
    }
    for (i, r) in rows.into_iter().enumerate() {
        if current.row_data(i).is_none_or(|c| c != r) {
            current.set_row_data(i, r);
        }
    }
}

// Opens the n-th row of the open services flyout: an instance with an item list (unread mail, launcher
// entries) shows it next to the rows instead of opening right away.
pub(crate) fn svc_row_clicked(index: usize) {
    let kind = TRACK.with(|t| t.fly_kind.get());
    if kind < 0 {
        return;
    }
    let mon = TRACK.with(|t| t.fly_mon.get());
    let scale = with_bar(mon, |b| b.scale).unwrap_or(1.0);
    let Some(id) = crate::services::members(kind as usize, scale).get(index).map(|r| r.1.clone()) else { return };
    // A launcher's list always shows; a notification list only when mail lists are on.
    let list = crate::plugins::items(&id).is_some_and(|u| !u.notify || load_svc().mail_list);
    let mails = if list { crate::services::mail_rows(&id, scale) } else { Vec::new() };
    if mails.is_empty() {
        close_popups();
        crate::services::open_toggle(&id);
        return;
    }
    show_mail_list(id, index, mails, scale);
}

// Middle click on a service row: opens its full window.
pub(crate) fn svc_row_middle(index: usize) {
    let kind = TRACK.with(|t| t.fly_kind.get());
    if kind < 0 {
        return;
    }
    let mon = TRACK.with(|t| t.fly_mon.get());
    let scale = with_bar(mon, |b| b.scale).unwrap_or(1.0);
    let id = crate::services::members(kind as usize, scale).get(index).map(|r| r.1.clone());
    close_popups();
    if let Some(id) = id {
        crate::services::open_toggle(&id);
    }
}

// Right click on a service row: its context menu.
pub(crate) fn svc_row_right(index: usize) {
    let kind = TRACK.with(|t| t.fly_kind.get());
    if kind < 0 {
        return;
    }
    let mon = TRACK.with(|t| t.fly_mon.get());
    let scale = with_bar(mon, |b| b.scale).unwrap_or(1.0);
    if let Some(id) = crate::services::members(kind as usize, scale).get(index).map(|r| r.1.clone()) {
        crate::services::service_right_clicked(mon, id);
    }
}

// Hovering a mail row stops it flashing.
pub(crate) fn mail_row_hovered(index: usize, on: bool) {
    tooltip::mail_hovered(index, on);
    if !on {
        return;
    }
    // Rows appearing under a still cursor while the window grows aren't a real hover.
    if LIST_SHOWN.with(|l| l.get()).is_some_and(|t| t.elapsed().as_millis() < load_svc().hover_guard_ms as u128) {
        return;
    }
    let id = TRACK.with(|t| t.mail_id.borrow().clone());
    if let Some(key) = crate::services::mail_rows(&id, 1.0).get(index).map(|r| r.1.clone()) {
        crate::services::mail_seen(&id, &key);
        refresh_mail_panel();
    }
}

// Asks the plugin to mark the n-th item read; the list drops it at once.
pub(crate) fn mail_row_read(index: usize) {
    let id = TRACK.with(|t| t.mail_id.borrow().clone());
    if !crate::plugins::items(&id).is_some_and(|u| u.mark_read) {
        return;
    }
    let Some(key) = crate::services::mail_rows(&id, 1.0).get(index).map(|r| r.1.clone()) else { return };
    crate::services::mark_read(&id, &key);
    refresh_mail_panel();
}

// Middle click on an item: opens it in the instance's full window (or runs a launcher entry).
pub(crate) fn mail_row_middle(index: usize) {
    let id = TRACK.with(|t| t.mail_id.borrow().clone());
    let key = crate::services::mail_rows(&id, 1.0).get(index).map(|r| r.1.clone());
    close_popups();
    if let Some(key) = key {
        crate::services::open_item(&id, &key);
    }
}

// Shows the n-th item alone in a panel beside the flyout.
pub(crate) fn mail_row_clicked(index: usize) {
    let id = TRACK.with(|t| t.mail_id.borrow().clone());
    let flags = crate::plugins::items(&id).map(|u| (u.panel, u.panel_width));
    let Some((true, panel_width)) = flags.filter(|_| load_svc().open_in_panel) else {
        mail_row_middle(index);
        return;
    };
    let key = crate::services::mail_rows(&id, 1.0).get(index).map(|r| r.1.clone());
    let Some(key) = key else { return };
    let mon = TRACK.with(|t| t.fly_mon.get());
    let Some((screen, scale)) = with_bar(mon, |b| (b.rect, b.scale)) else { return };
    let Some((ui, hwnd)) = POPUPS.with(|p| p.borrow().as_ref().map(|p| (p.fly.clone_strong(), p.fly_hwnd))) else {
        return;
    };
    let mut r = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut r) }.is_err() {
        return;
    }
    let panel_w = panel_width.map_or(MAIL_PANEL_WIDTH, |w| w as f32);
    let w = (panel_w * scale).round() as i32;
    let mut area = screen;
    unsafe {
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(HMONITOR(mon as *mut _), &mut mi).as_bool() {
            area = mi.rcMonitor;
        }
    }
    let h = ((MAIL_PANEL_HEIGHT * scale).round() as i32).min(r.bottom - area.top - GAP);
    ui.set_sel_mail(index as i32);
    // The panel sits beside the flyout, on the side the mail list grew towards.
    let x = if ui.get_mail_left() { (r.left - w).max(area.left) } else { r.right.min(area.right - w) };
    crate::services::open_panel(&id, &key, (x, r.bottom - h, w, h));
}

thread_local! {
    static LIST_SHOWN: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
}

fn show_mail_list(id: String, svc_row: usize, rows: Vec<(SvcItem, String)>, scale: f32) {
    let Some((ui, hwnd)) = POPUPS.with(|p| p.borrow().as_ref().map(|p| (p.fly.clone_strong(), p.fly_hwnd))) else {
        return;
    };
    hide_tip();
    LIST_SHOWN.with(|l| l.set(Some(std::time::Instant::now())));
    TRACK.with(|t| *t.mail_id.borrow_mut() = id);
    ui.set_sel_svc(svc_row as i32);
    let n = rows.len().max(ui.get_svcs().row_count());
    let mon = TRACK.with(|t| t.fly_mon.get());
    let screen = with_bar(mon, |b| b.rect).unwrap_or_default();
    let mail_w = mail_panel_width(&rows);
    ui.set_mail_w(mail_w);
    let w = ((SVC_FLY_WIDTH + mail_w) * scale).round() as i32;
    let h = ((n as f32 * 34.0 + 10.0) * scale).round() as i32;
    unsafe {
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_ok() {
            // The panel grows away from the screen centre, keeping the service rows where they were.
            let shown = ui.get_mail().row_count() > 0;
            let left = if shown { ui.get_mail_left() } else { (r.left + r.right) / 2 > (screen.left + screen.right) / 2 };
            ui.set_mail_left(left);
            ui.set_mail(ModelRc::new(VecModel::from(rows.into_iter().map(|r| r.0).collect::<Vec<_>>())));
            let x = if left { r.right - w } else { r.left };
            let _ = SetWindowPos(hwnd, None, x, r.bottom - h, w, h, SWP_NOACTIVATE | SWP_NOZORDER);
        }
    }
}
// Keeps an open services flyout's counts and flash in sync.
pub(crate) fn refresh_services_flyout() {
    let open = POPUPS.with(|p| p.try_borrow().ok().is_some_and(|p| p.as_ref().is_some_and(|p| p.fly_open)));
    let kind = TRACK.with(|t| t.fly_kind.get());
    if open && kind == CHIP_KIND {
        refresh_chip_rows();
        return;
    }
    if !open || kind < 0 {
        return;
    }
    refresh_group(kind as usize);
    refresh_mail_panel();
}

// Once the opened mail's panel is gone, re-reads the unread list (the opened mail is no longer unread).
fn refresh_mail_panel() {
    let Some((ui, hwnd)) = POPUPS.with(|p| p.try_borrow().ok().and_then(|p| p.as_ref().map(|p| (p.fly.clone_strong(), p.fly_hwnd)))) else {
        return;
    };
    if ui.get_mail().row_count() == 0 || !crate::plugins::popup_rects().is_empty() {
        return;
    }
    ui.set_sel_mail(-1);
    let id = TRACK.with(|t| t.mail_id.borrow().clone());
    let scale = with_bar(TRACK.with(|t| t.fly_mon.get()), |b| b.scale).unwrap_or(1.0);
    let rows = crate::services::mail_rows(&id, scale);
    let current = ui.get_mail();
    let same = rows.len() == current.row_count() && rows.iter().enumerate().all(|(i, r)| current.row_data(i).is_some_and(|c| c == r.0));
    if same {
        return;
    }
    if !rows.is_empty() {
        show_mail_list(id, ui.get_sel_svc().max(0) as usize, rows, scale);
        return;
    }
    // Nothing unread any more: shrink back to the service rows.
    ui.set_mail(ModelRc::default());
    ui.set_sel_svc(-1);
    let (w, h) = svc_fly_size(ui.get_svcs().row_count(), scale);
    unsafe {
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_ok() {
            let x = if ui.get_mail_left() { r.right - w } else { r.left };
            let _ = SetWindowPos(hwnd, None, x, r.bottom - h, w, h, SWP_NOACTIVATE | SWP_NOZORDER);
        }
    }
}

fn refresh_group(kind: usize) {
    let Some(ui) = POPUPS.with(|p| p.try_borrow().ok().and_then(|p| p.as_ref().map(|p| p.fly.clone_strong()))) else {
        return;
    };
    let scale = with_bar(TRACK.with(|t| t.fly_mon.get()), |b| b.scale).unwrap_or(1.0);
    let rows: Vec<SvcItem> = crate::services::members(kind, scale).into_iter().map(|r| r.0).collect();
    let current = ui.get_svcs();
    if current.row_count() != rows.len() {
        close_popups();
        return;
    }
    for (i, r) in rows.into_iter().enumerate() {
        if current.row_data(i).is_none_or(|c| c != r) {
            current.set_row_data(i, r);
        }
    }
}

// Keeps an open flyout in sync when overflow icons come, go or change.
pub(crate) fn refresh_tray_flyout() {
    let Some((ui, hwnd, open)) =
        POPUPS.with(|p| p.try_borrow().ok().and_then(|p| p.as_ref().map(|p| (p.fly.clone_strong(), p.fly_hwnd, p.fly_open))))
    else {
        return;
    };
    if !open {
        return;
    }
    let kind = TRACK.with(|t| t.fly_kind.get());
    if kind != TRAY_KIND {
        if kind >= 0 {
            refresh_group(kind as usize);
        }
        return;
    }
    let items = crate::tray::overflow_items();
    if items.is_empty() {
        close_popups();
        return;
    }
    let scale = with_bar(TRACK.with(|t| t.fly_mon.get()), |b| b.scale).unwrap_or(1.0);
    let (cols, w, h) = fly_size(items.len(), scale);
    ui.set_cols(cols);
    crate::tray::sync_model(&ui.get_items(), items.clone(), |m| ui.set_items(m));
    unsafe {
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_ok() {
            let _ = SetWindowPos(hwnd, None, r.left, r.bottom - h, w, h, SWP_NOACTIVATE | SWP_NOZORDER);
        }
    }
}

