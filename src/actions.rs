use crate::prelude::*;

// ---------- click handlers (called from the Slint bars) ----------

pub(crate) const START_EXE: &str = "::start";

// Shared by app buttons and previews; restoring alone does not grant keyboard focus.
pub(crate) unsafe fn restore_app_window(hwnd: HWND) {
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            log(&format!("activation: window {hwnd:?} no longer exists"));
            return;
        }
        if IsIconic(hwnd).as_bool() {
            restore_window(hwnd);
            if IsIconic(hwnd).as_bool() {
                log(&format!("activation: window {hwnd:?} remained minimized after restore"));
            }
        }
        recover_offscreen_window(hwnd);
        crate::start::force_foreground(activation_target(hwnd));
    }
}

unsafe fn window_on_screen(hwnd: HWND) -> bool {
    unsafe {
        let mut rect = RECT::default();
        GetWindowRect(hwnd, &mut rect).is_ok()
            && !MonitorFromRect(&rect, MONITOR_DEFAULTTONULL).0.is_null()
    }
}

unsafe fn recover_offscreen_window(hwnd: HWND) {
    unsafe {
        // A window can retain the minimized parking coordinates after losing WS_MINIMIZE.
        // In that state SW_RESTORE and SetForegroundWindow succeed without making it visible.
        if IsIconic(hwnd).as_bool() || window_on_screen(hwnd) {
            return;
        }
        let mut rect = RECT::default();
        if let Err(error) = GetWindowRect(hwnd, &mut rect) {
            log(&format!("activation: could not read bounds for {hwnd:?}: {error}"));
            return;
        }
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            log(&format!("activation: could not find a work area for {hwnd:?}"));
            return;
        }
        let work = info.rcWork;
        let width = (rect.right - rect.left).clamp(1, (work.right - work.left).max(1));
        let height = (rect.bottom - rect.top).clamp(1, (work.bottom - work.top).max(1));
        let x = work.left + (work.right - work.left - width) / 2;
        let y = work.top + (work.bottom - work.top - height) / 2;
        if let Err(error) = SetWindowPos(
            hwnd, None, x, y, width, height, SWP_NOZORDER | SWP_NOACTIVATE,
        ) {
            log(&format!("activation: could not recover off-screen window {hwnd:?}: {error}"));
        } else {
            log(&format!("activation: recovered off-screen window {hwnd:?} from {},{}", rect.left, rect.top));
        }
    }
}

unsafe fn activation_target(hwnd: HWND) -> HWND {
    unsafe {
        let popup = GetLastActivePopup(hwnd);
        if !popup.0.is_null() && IsWindowVisible(popup).as_bool() && IsWindowEnabled(popup).as_bool() {
            popup
        } else {
            hwnd
        }
    }
}

fn click_foreground(live: HWND, cached: HWND, owned: bool) -> HWND {
    // Only our non-activating UI needs the last external selection.
    if owned { cached } else { live }
}

pub(crate) unsafe fn activate(monitor: isize, entry: &Entry, foreground: HWND) {
    unsafe {
        if entry.exe == START_EXE {
            toggle_start(monitor);
            return;
        }
        if entry.hwnd.0.is_null() {
            let wide = to_wide(&entry.exe);
            ShellExecuteW(None, w!("open"), PCWSTR(wide.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
            return;
        }
        let target = entry.hwnd;
        if target == foreground && !IsIconic(target).as_bool() && window_on_screen(target) {
            minimize_window(target);
        } else {
            restore_app_window(target);
        }
        refresh(monitor);
    }
}

pub(crate) fn on_app_clicked(monitor: isize, index: usize) {
    // Sample before dismissing popups, which can change the foreground themselves.
    let live = unsafe { GetForegroundWindow() };
    let owned = is_ours(live) || (!live.0.is_null() && live == tray_hwnd());
    crate::popup::hide_preview();
    let target = with_bar(monitor, |b| {
        b.shown.get(index).filter(|s| !s.closing).map(|s| {
            (s.entry.clone(), click_foreground(live, b.foreground, owned))
        })
    })
    .flatten();
    if target.as_ref().is_none_or(|(e, _)| e.exe != START_EXE) {
        close_popups();
    }
    if let Some((entry, fg)) = target {
        unsafe { activate(monitor, &entry, fg) };
    }
}

// Previews the order while a button is dragged; `center` is its middle x in the button area.
pub(crate) fn on_app_drag_moved(monitor: isize, index: usize, center: f32) {
    unsafe {
        if let Ok(c) = LoadCursorW(None, IDC_ARROW) {
            SetCursor(Some(c));
        }
    }
    let changed = with_bar(monitor, |b| {
        let key = b.shown.get(index).filter(|s| !s.closing)?.key.clone();
        if b.drag.is_none() {
            let x = b.model.row_data(index)?.x;
            b.drag = Some((key.clone(), x));
            // Capture keeps our arrow cursor when the pointer leaves the bar mid-drag.
            unsafe {
                let _ = SetCapture(b.hwnd);
            }
        }
        let (target_key, _) = b
            .slots
            .iter()
            .min_by(|a, c| (a.1 - center).abs().total_cmp(&(c.1 - center).abs()))?
            .clone();
        let mut list: Vec<String> = match &b.drag_order {
            Some(cur) => cur.clone(),
            None => b.entries.iter().map(entry_key).collect(),
        };
        let f = list.iter().position(|e| *e == key)?;
        let t = list.iter().position(|e| *e == target_key)?;
        if f == t {
            return None;
        }
        let e = list.remove(f);
        list.insert(t, e);
        b.drag_order = Some(list);
        Some(())
    })
    .flatten();
    if changed.is_some() {
        push_ui(monitor);
    }
}

// Called when a dragged button is dropped: commits the previewed order.
pub(crate) fn on_app_reordered(monitor: isize, index: usize, center: f32) {
    on_app_drag_moved(monitor, index, center);
    unsafe {
        let _ = ReleaseCapture();
    }
    let done = with_bar(monitor, |b| {
        b.drag = None;
        let keys = b.drag_order.take()?;
        let ordered: Vec<&Entry> =
            keys.iter().filter_map(|k| b.entries.iter().find(|e| entry_key(e) == *k)).collect();
        let hwnds: Vec<isize> =
            ordered.iter().filter(|e| !e.hwnd.0.is_null()).map(|e| e.hwnd.0 as isize).collect();
        let exes: Vec<String> = ordered.iter().map(|e| e.exe.to_lowercase()).collect();
        Some((b.device.clone(), exes, hwnds))
    })
    .flatten();
    if let Some((device, list, hwnds)) = done {
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            for (rank, h) in hwnds.into_iter().enumerate() {
                s.win_rank.insert(h, rank);
            }
            s.layout.retain(|(d, _)| *d != device);
            s.layout.extend(list.into_iter().map(|e| (device.clone(), e)));
            save_order(&s.layout);
        });
        let recs: Vec<WinRec> = STATE.with(|s| {
            let s = s.borrow();
            let mut v = Vec::new();
            for b in s.bars.values() {
                for e in b.entries.iter().filter(|e| !e.hwnd.0.is_null()) {
                    if let Some(&rank) = s.win_rank.get(&(e.hwnd.0 as isize)) {
                        v.push(WinRec { exe: e.exe.clone(), title: e.title.clone(), hwnd: e.hwnd.0 as isize, pid: e.pid, rank });
                    }
                }
            }
            v
        });
        STATE.with(|s| s.borrow_mut().saved_windows = recs.clone());
        save_windows(recs);
    }
    unsafe { refresh(monitor) };
    push_ui(monitor);
}

pub(crate) fn on_app_right_clicked(monitor: isize, index: usize) {
    crate::popup::hide_preview();
    let target = with_bar(monitor, |b| {
        b.shown.get(index).filter(|s| !s.closing).map(|s| (s.entry.clone(), b.device.clone()))
    })
    .flatten();
    if let Some((entry, device)) = target {
        open_menu(monitor, app_providers(), app_info(&entry, &device));
    }
}

pub(crate) fn on_bar_right_clicked(monitor: isize) {
    let device = with_bar(monitor, |b| b.device.clone()).unwrap_or_default();
    open_menu(monitor, bar_providers(), AppInfo { device, ..Default::default() });
}

pub(crate) fn on_clock_clicked(monitor: isize) {
    if is_primary(monitor) {
        toggle_quick(monitor);
    } else {
        toggle_calendar(monitor);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, Write};

    const LOCK_FOREGROUND: u32 = WM_APP + 100;

    unsafe extern "system" fn test_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe {
            if msg == LOCK_FOREGROUND {
                return LRESULT((SetForegroundWindow(hwnd).as_bool()
                    && LockSetForegroundWindow(LSFW_LOCK).is_ok()) as isize);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
    }

    fn hwnd(value: usize) -> HWND {
        HWND(value as *mut c_void)
    }

    #[test]
    fn live_foreground_wins_over_stale_selection() {
        let selected = hwnd(1);
        let actual = hwnd(2);
        assert_eq!(click_foreground(actual, selected, false), actual);
        assert_eq!(click_foreground(HWND::default(), selected, false), HWND::default());
    }

    #[test]
    fn helm_foreground_preserves_external_selection() {
        assert_eq!(click_foreground(hwnd(2), hwnd(1), true), hwnd(1));
    }

    struct TestWindow(HWND);

    impl TestWindow {
        unsafe fn new(owner: Option<HWND>) -> Self {
            unsafe {
                static REGISTER: std::sync::Once = std::sync::Once::new();
                REGISTER.call_once(|| {
                    let class = WNDCLASSW {
                        lpfnWndProc: Some(test_proc),
                        lpszClassName: w!("HelmActivationRegression"),
                        ..Default::default()
                    };
                    assert_ne!(RegisterClassW(&class), 0);
                });
                Self(CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("HelmActivationRegression"),
                    w!("Helm activation regression"),
                    WS_OVERLAPPEDWINDOW,
                    100,
                    100,
                    320,
                    200,
                    owner,
                    None,
                    None,
                    None,
                ).expect("create regression window"))
            }
        }
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            unsafe { DestroyWindow(self.0).expect("destroy regression window") };
        }
    }

    struct RestoreForeground(HWND);

    impl Drop for RestoreForeground {
        fn drop(&mut self) {
            unsafe {
                let _ = SetForegroundWindow(self.0);
            }
        }
    }

    #[test]
    #[ignore = "requires an interactive desktop; briefly changes foreground"]
    fn native_restore_focus_minimize_and_modal_dialog() {
        unsafe {
            let _foreground = RestoreForeground(GetForegroundWindow());
            let window = TestWindow::new(None);
            let other = TestWindow::new(None);
            let entry = Entry {
                hwnd: window.0,
                title: "regression".into(),
                exe: "regression.exe".into(),
                pid: GetCurrentProcessId(),
                icon: HICON::default(),
                pinned: false,
            };
            let _ = ShowWindow(window.0, SW_SHOWMAXIMIZED);
            let _ = ShowWindow(window.0, SW_MINIMIZE);
            assert!(IsIconic(window.0).as_bool());
            restore_app_window(window.0);
            assert!(!IsIconic(window.0).as_bool());
            assert!(IsZoomed(window.0).as_bool(), "restore must preserve maximized state");
            assert_eq!(GetForegroundWindow(), window.0);

            let _ = ShowWindow(other.0, SW_SHOWNORMAL);
            assert_eq!(GetForegroundWindow(), other.0);
            let fg = click_foreground(GetForegroundWindow(), window.0, false);
            activate(0, &entry, fg);
            assert!(!IsIconic(window.0).as_bool(), "stale selection must not minimize a background app");
            assert_eq!(GetForegroundWindow(), window.0);
            activate(0, &entry, GetForegroundWindow());
            assert!(IsIconic(window.0).as_bool(), "clicking the active app must still minimize");
            restore_app_window(window.0);
            assert!(!IsIconic(window.0).as_bool());
            assert!(IsZoomed(window.0).as_bool());

            let dialog = TestWindow::new(Some(window.0));
            let _ = ShowWindow(dialog.0, SW_SHOWNORMAL);
            let _ = EnableWindow(window.0, false);
            assert_eq!(activation_target(window.0), dialog.0);
            restore_app_window(window.0);
            assert_eq!(GetForegroundWindow(), dialog.0, "focus belongs to the modal dialog");
            let _ = ShowWindow(dialog.0, SW_HIDE);
            let _ = EnableWindow(window.0, true);
            assert_eq!(activation_target(window.0), window.0, "hidden popups must not receive focus");
        }
    }

    #[test]
    #[ignore = "requires an interactive desktop; briefly changes foreground"]
    fn native_recovers_normal_window_at_minimized_parking_coordinates() {
        unsafe {
            let _foreground = RestoreForeground(GetForegroundWindow());
            let window = TestWindow::new(None);
            let _ = ShowWindow(window.0, SW_SHOWNORMAL);
            SetWindowPos(window.0, None, -32000, -32000, 640, 360, SWP_NOZORDER | SWP_NOACTIVATE).unwrap();
            assert!(!IsIconic(window.0).as_bool(), "reproduce missing WS_MINIMIZE");
            assert!(!window_on_screen(window.0));
            let _ = ShowWindow(window.0, SW_RESTORE);
            assert!(!window_on_screen(window.0), "ordinary restore must reproduce the failure");
            crate::start::force_foreground(window.0);
            let entry = Entry {
                hwnd: window.0,
                title: "off-screen regression".into(),
                exe: "regression.exe".into(),
                pid: GetCurrentProcessId(),
                icon: HICON::default(),
                pinned: false,
            };
            activate(0, &entry, window.0);
            assert!(!IsIconic(window.0).as_bool(), "focused off-screen app must recover, not minimize");
            assert!(window_on_screen(window.0));
            let mut rect = RECT::default();
            GetWindowRect(window.0, &mut rect).unwrap();
            assert_eq!(rect.right - rect.left, 640);
            assert_eq!(rect.bottom - rect.top, 360);
            restore_app_window(window.0);
            let mut after = RECT::default();
            GetWindowRect(window.0, &mut after).unwrap();
            assert_eq!(rect, after, "on-screen windows must not move or resize");
        }
    }

    struct TestProcess(std::process::Child);

    impl Drop for TestProcess {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    #[ignore = "helper process for native_foreground_recovery"]
    fn native_foreign_foreground_holder() {
        if std::env::var_os("HELM_ACTIVATION_TEST_CHILD").is_none() {
            return;
        }
        unsafe {
            let window = TestWindow::new(None);
            let _ = ShowWindow(window.0, SW_SHOWNOACTIVATE);
            println!("HELM_TEST_HWND={}", window.0.0 as usize);
            std::io::stdout().flush().unwrap();
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                if msg.message == WM_CLOSE {
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    #[test]
    #[ignore = "requires an interactive desktop; briefly changes foreground"]
    fn native_foreground_recovery() {
        unsafe {
            let _foreground = RestoreForeground(GetForegroundWindow());
            let window = TestWindow::new(None);
            let _ = ShowWindow(window.0, SW_SHOWNORMAL);
            crate::start::force_foreground(window.0);
            assert_eq!(GetForegroundWindow(), window.0, "test must own foreground before granting it");
            let mut child = TestProcess(std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--ignored", "--exact", "actions::tests::native_foreign_foreground_holder", "--nocapture"])
                .env("HELM_ACTIVATION_TEST_CHILD", "1")
                .stdout(std::process::Stdio::piped())
                .spawn()
                .expect("start foreign window process"));
            let output = child.0.stdout.take().unwrap();
            let mut output = std::io::BufReader::new(output);
            let foreign = (&mut output).lines().find_map(|line| {
                let line = line.expect("read foreign window handle");
                line.split_once("HELM_TEST_HWND=").map(|(_, value)| hwnd(value.parse().unwrap()))
            }).expect("foreign window handle");
            AllowSetForegroundWindow(child.0.id()).expect("allow test process to take focus");
            let mut locked = 0usize;
            assert_ne!(SendMessageTimeoutW(
                foreign, LOCK_FOREGROUND, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 1000, Some(&mut locked),
            ).0, 0);
            assert_ne!(locked, 0, "foreign process must own and lock foreground");
            assert_eq!(GetForegroundWindow(), foreign);
            assert!(!SetForegroundWindow(window.0).as_bool(), "ordinary activation must be rejected");

            restore_app_window(window.0);
            assert_eq!(GetForegroundWindow(), window.0, "fallback must recover rejected cross-process activation");
            PostMessageW(Some(foreign), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
            assert!(child.0.wait().unwrap().success());
        }
    }
}
