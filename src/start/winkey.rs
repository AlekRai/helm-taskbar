use super::*;

// ---------- Win key ----------
// The keyboard hook swallows Win so the shell never sees it (no native Start, no SearchHost
// activation). A lone Win press toggles our launcher. If another key arrives while Win is held,
// Win is replayed (marked with MARK) followed by that key, so every Win combo still works.
// The rules live in `WinKey::on_key`, which is unit tested.
// winkey_hook.dll additionally blocks the native Start host's show message as a safety net.

// Tags our own injected key events so the hook ignores them.
pub(super) const MARK: usize = 0x5441;

// A held Win repeats; once that was seen, a swallowed Win with no repeat for this long was released
// without the hook seeing it.
const STALE_MS: u32 = 1500;
const REPEAT_MS: u32 = 100;

fn is_win(vk: u32) -> bool {
    vk == VK_LWIN.0 as u32 || vk == VK_RWIN.0 as u32
}

struct Key {
    vk: u32,
    down: bool,
    ext: bool,
    injected: bool,
    time: u32,
}

// What the hook does with one key: `replay` holds (vk, up, extended) keys to inject.
#[derive(Debug, Default, PartialEq)]
struct Verdict {
    swallow: bool,
    toggle: bool,
    replay: Vec<(u32, bool, bool)>,
    note: Option<&'static str>,
}

// Windows does not show the hook every key (none while an elevated window or the secure desktop
// has the keyboard, none after a hook timeout), so a press and its release may not both arrive.
// A lost release must not leave Win held here, and a release whose press we never swallowed must
// reach the system, or Windows keeps Win down.
struct WinKey {
    // A real Win press was swallowed and its release has not been seen.
    down: bool,
    // That press was replayed to the system for a combo.
    combo: bool,
    vk: u32,
    // Time of the last Win down (press or repeat).
    last: u32,
    synthetic: bool,
    typematic: bool,
}

impl WinKey {
    const fn new() -> Self {
        Self { down: false, combo: false, vk: 0, last: 0, synthetic: false, typematic: false }
    }

    // `released`: the Win we replayed is no longer down in the system, so its release went past us.
    fn on_key(&mut self, k: Key, released: bool) -> Verdict {
        let mut v = Verdict::default();
        let win = is_win(k.vk);
        if k.down && self.down {
            if self.combo && released {
                self.down = false;
                v.note = Some("win key: the release of a replayed Win was not seen; state reset");
            } else if !self.combo && !win && self.typematic && !self.synthetic && k.time.wrapping_sub(self.last) > STALE_MS {
                self.down = false;
                v.note = Some("win key: Win stopped repeating without a release; state reset");
            }
        }
        if win {
            v.swallow = true;
            if k.down {
                if !self.down {
                    self.down = true;
                    self.combo = false;
                    self.vk = k.vk;
                    self.synthetic = k.injected;
                } else if !self.combo && k.time.wrapping_sub(self.last) <= REPEAT_MS {
                    self.typematic = true;
                }
                self.last = k.time;
            } else if self.down {
                self.down = false;
                if self.combo {
                    v.replay.push((self.vk, true, true));
                } else {
                    v.toggle = true;
                }
            } else {
                v.swallow = false;
                v.note = Some("win key: release without a swallowed press; passed through");
            }
        } else if k.down && self.down && !self.combo && !k.injected {
            self.combo = true;
            v.replay = vec![(self.vk, false, true), (k.vk, false, k.ext)];
            v.swallow = true;
        }
        v
    }
}

static WIN: std::sync::Mutex<WinKey> = std::sync::Mutex::new(WinKey::new());
// Our injected Win is down (as far as we know).
static REPLAYED: AtomicBool = AtomicBool::new(false);
static TOGGLING: AtomicBool = AtomicBool::new(false);

enum Job {
    Keys(Vec<(u32, bool, bool)>),
    Log(&'static str),
}

// One worker injects the replayed keys, in order: injecting inside a low-level hook would deadlock
// it, and a thread per replay could run a Win release before its press and leave Win held.
fn worker() -> &'static std::sync::mpsc::Sender<Job> {
    static TX: std::sync::OnceLock<std::sync::mpsc::Sender<Job>> = std::sync::OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for job in rx {
                match job {
                    Job::Keys(keys) => {
                        for (vk, up, ext) in keys {
                            let mut fl = KEYBD_EVENT_FLAGS(0);
                            if up {
                                fl |= KEYEVENTF_KEYUP;
                            }
                            if ext {
                                fl |= windows::Win32::UI::Input::KeyboardAndMouse::KEYEVENTF_EXTENDEDKEY;
                            }
                            if is_win(vk) && up {
                                REPLAYED.store(false, Ordering::SeqCst);
                            }
                            unsafe { keybd_event(vk as u8, 0, fl, MARK) };
                            if is_win(vk) && !up {
                                REPLAYED.store(true, Ordering::SeqCst);
                            }
                        }
                    }
                    Job::Log(msg) => log(msg),
                }
            }
        });
        tx
    })
}

fn win_logically_down() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    unsafe { (GetAsyncKeyState(VK_LWIN.0 as i32) | GetAsyncKeyState(VK_RWIN.0 as i32)) as u16 & 0x8000 != 0 }
}

pub(super) unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if code >= 0 {
            let k = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            if k.dwExtraInfo == MARK {
                // Counted so the key-state poll below never takes our replayed Win for a missed press.
                if is_win(k.vkCode) {
                    HOOK_WIN_EVENTS.fetch_add(1, Ordering::SeqCst);
                }
                return CallNextHookEx(None, code, wparam, lparam);
            }
            let msg = wparam.0 as u32;
            let key = Key {
                vk: k.vkCode,
                down: msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN,
                ext: k.flags.0 & 1 != 0,
                injected: k.flags.0 & 0x10 != 0,
                time: k.time,
            };
            if is_win(key.vk) {
                HOOK_WIN_EVENTS.fetch_add(1, Ordering::SeqCst);
            }
            let released = REPLAYED.load(Ordering::SeqCst) && !win_logically_down();
            let v = WIN.lock().unwrap_or_else(|e| e.into_inner()).on_key(key, released);
            if let Some(note) = v.note {
                let _ = worker().send(Job::Log(note));
            }
            if !v.replay.is_empty() {
                let _ = worker().send(Job::Keys(v.replay));
            }
            // Presses made while the UI thread is still busy opening the launcher are dropped: queued,
            // the second one would close it the moment it appears.
            if v.toggle && !TOGGLING.swap(true, Ordering::SeqCst) {
                let at = Instant::now();
                let queued = slint::invoke_from_event_loop(move || {
                    toggle_start_at_cursor();
                    TOGGLING.store(false, Ordering::SeqCst);
                    let ms = at.elapsed().as_millis();
                    if ms > 300 {
                        log(&format!("start: the Win key toggle took {ms} ms"));
                    }
                });
                if queued.is_err() {
                    TOGGLING.store(false, Ordering::SeqCst);
                }
            }
            if v.swallow {
                return LRESULT(1);
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }
}
pub(super) fn toggle_start_at_cursor() {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    let under = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) }.0 as isize;
    let monitor = if bar_keys().contains(&under) { under } else { primary_monitor() };
    toggle_start(monitor);
}

pub(super) static HOOKS: std::sync::Mutex<Vec<(u32, isize)>> = std::sync::Mutex::new(Vec::new());

// Hooks every thread of the native Start host with winkey_hook.dll. Re-run periodically so a
// restarted host (new threads) is covered too.
pub(super) fn inject_win_key() {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, UnhookWindowsHookEx, WH_GETMESSAGE};
    use windows::core::s;
    unsafe {
        let mut pids = Vec::new();
        for title in [w!("Start"), w!("Search")] {
            if let Ok(win) = FindWindowW(w!("Windows.UI.Core.CoreWindow"), title) {
                let mut pid = 0u32;
                if GetWindowThreadProcessId(win, Some(&mut pid)) != 0 && pid != 0 {
                    pids.push(pid);
                }
            }
        }
        if pids.is_empty() {
            return;
        }
        let Ok(exe) = std::env::current_exe() else { return };
        let dll = exe.with_file_name("winkey_hook.dll");
        let wide = to_wide(&dll.to_string_lossy());
        let Ok(module) = LoadLibraryW(PCWSTR(wide.as_ptr())) else {
            log("start: could not load winkey_hook.dll");
            return;
        };
        let Some(proc) = GetProcAddress(module, s!("winkey_proc")) else { return };
        let proc: HOOKPROC = Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(i32, WPARAM, LPARAM) -> LRESULT>(proc));
        let mut tids = Vec::new();
        if let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) {
            let mut e = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
            if Thread32First(snap, &mut e).is_ok() {
                loop {
                    if pids.contains(&e.th32OwnerProcessID) {
                        tids.push(e.th32ThreadID);
                    }
                    if Thread32Next(snap, &mut e).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }

        let mut hooks = HOOKS.lock().unwrap();
        hooks.retain(|(tid, h)| {
            if tids.contains(tid) {
                true
            } else {
                let _ = UnhookWindowsHookEx(HHOOK(*h as *mut _));
                false
            }
        });
        for tid in tids {
            if hooks.iter().any(|(t, _)| *t == tid) {
                continue;
            }
            if let Ok(h) = SetWindowsHookExW(WH_GETMESSAGE, proc, Some(HINSTANCE(module.0)), tid) {
                hooks.push((tid, h.0 as isize));
            }
        }
    }
}

pub(super) fn search_host_pid() -> Option<u32> {
    unsafe {
        let win = FindWindowW(w!("Windows.UI.Core.CoreWindow"), w!("Search")).ok()?;
        let mut pid = 0u32;
        GetWindowThreadProcessId(win, Some(&mut pid));
        (pid != 0).then_some(pid)
    }
}

pub(super) unsafe fn nt_process_call(pid: u32, func: windows::core::PCSTR) {
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows::Win32::System::Threading::PROCESS_SUSPEND_RESUME;
    unsafe {
        let Ok(ntdll) = LoadLibraryW(w!("ntdll.dll")) else { return };
        let Some(f) = GetProcAddress(ntdll, func) else { return };
        let f: unsafe extern "system" fn(HANDLE) -> i32 = std::mem::transmute(f);
        if let Some(h) = open_process(PROCESS_SUSPEND_RESUME, pid) {
            f(h.0);
        }
    }
}

// SearchHost's hidden Search window grabs foreground after our launcher closes, which breaks
// focus on the next open, so keep it suspended while we run. Never freeze it while its UI is
// showing (frozen visible window eats mouse input), and always resume by the pid we froze.
pub(super) static SUSPENDED_PID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn search_window_visible() -> bool {
    unsafe {
        FindWindowW(w!("Windows.UI.Core.CoreWindow"), w!("Search"))
            .map(|w| IsWindowVisible(w).as_bool())
            .unwrap_or(false)
    }
}

pub(super) fn suspend_search_host() {
    let frozen = SUSPENDED_PID.load(Ordering::SeqCst);
    if search_window_visible() {
        // Native Search/Start is on screen: thaw it so it can be used and dismissed.
        if frozen != 0 {
            resume_search_host();
        }
        return;
    }
    let Some(pid) = search_host_pid() else { return };
    if frozen != pid {
        if frozen != 0 {
            unsafe { nt_process_call(frozen, windows::core::s!("NtResumeProcess")) };
        }
        SUSPENDED_PID.store(pid, Ordering::SeqCst);
        unsafe { nt_process_call(pid, windows::core::s!("NtSuspendProcess")) };
    }
}

// Resumes the process we froze; with no record (startup, watchdog) resumes whatever hosts Search.
pub(crate) fn resume_search_host() {
    let pid = match SUSPENDED_PID.swap(0, Ordering::SeqCst) {
        0 => search_host_pid(),
        p => Some(p),
    };
    if let Some(pid) = pid {
        unsafe { nt_process_call(pid, windows::core::s!("NtResumeProcess")) };
    }
}

pub(crate) fn install_win_key_hook() {
    // First, and on its own thread: a busy UI thread can never make the hook time out, and the
    // slow setup below leaves no gap in which Win reaches the native Start menu.
    worker();
    std::thread::spawn(|| unsafe {
        let module = GetModuleHandleW(None).map(|m| HINSTANCE(m.0)).ok();
        if let Err(e) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), module, 0) {
            log(&format!("win key: could not install the keyboard hook: {e}"));
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
    grant_app_container_access();
    inject_win_key();
    // Heal a host left frozen by a previous crash, then freeze it again if it is hidden.
    resume_search_host();
    suspend_search_host();
    let timer = slint::Timer::default();
    // Off the UI thread: the thread walk takes tens of ms and would stutter bar animations.
    timer.start(slint::TimerMode::Repeated, std::time::Duration::from_secs(3), || {
        static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if BUSY.swap(true, Ordering::SeqCst) {
            return;
        }
        std::thread::spawn(|| {
            inject_win_key();
            suspend_search_host();
            BUSY.store(false, Ordering::SeqCst);
        });
    });
    std::mem::forget(timer);

    // Windows skips the keyboard hook for some Win presses (seen while our launcher is focused),
    // so also watch the physical key state and toggle when the hook missed a press.
    let poll = slint::Timer::default();
    let state = std::cell::Cell::new((false, 0u32));
    poll.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(15), move || crate::prof::t("win key poll (15 ms)", || {
        let down = win_logically_down();
        let (was_down, seen) = state.get();
        let now = HOOK_WIN_EVENTS.load(Ordering::SeqCst);
        if down && !was_down {
            state.set((true, now));
        } else if !down && was_down {
            state.set((false, now));
            // Hook never saw this press (Windows skips it while our window is focused): toggle ourselves.
            if seen == now {
                toggle_start_at_cursor();
            }
        }
    }));
    std::mem::forget(poll);
}
pub(super) static HOOK_WIN_EVENTS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

// The Start host is a sandboxed app: it can only load our DLL if app packages may read it.
pub(super) fn grant_app_container_access() {
    use std::os::windows::process::CommandExt;
    if let Ok(exe) = std::env::current_exe() {
        let dll = exe.with_file_name("winkey_hook.dll");
        let _ = std::process::Command::new("icacls")
            .arg(dll)
            .args(["/grant", "*S-1-15-2-1:(RX)", "*S-1-15-2-2:(RX)"])
            .creation_flags(0x0800_0000)
            .status();
    }
}

// Gives keyboard focus to a window even though another process owns the foreground.
pub(crate) unsafe fn force_foreground(hwnd: HWND) {
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            log(&format!("activation: invalid foreground target {hwnd:?}"));
            return;
        }
        if GetForegroundWindow() == hwnd || SetForegroundWindow(hwnd).as_bool() {
            return;
        }
        let fg = GetForegroundWindow();
        if let Ok(s) = FindWindowW(w!("Windows.UI.Core.CoreWindow"), w!("Search"))
            && s == fg {
                // Async: a plain ShowWindow would block if the Search host is busy.
                let _ = ShowWindowAsync(s, SW_HIDE);
            }
        let fg = GetForegroundWindow();
        let theirs = GetWindowThreadProcessId(fg, None);
        let ours = GetCurrentThreadId();
        if theirs != 0 && theirs != ours {
            let _ = AttachThreadInput(theirs, ours, true);
            let _ = SetForegroundWindow(hwnd);
            let _ = AttachThreadInput(theirs, ours, false);
        } else {
            let _ = SetForegroundWindow(hwnd);
        }
        if GetForegroundWindow() != hwnd {
            // A synthetic key press makes us the last-input process, which lifts the foreground lock.
            keybd_event(0x12, 0, KEYBD_EVENT_FLAGS(0), MARK);
            keybd_event(0x12, 0, KEYEVENTF_KEYUP, MARK);
            let _ = SetForegroundWindow(hwnd);
        }
        if GetForegroundWindow() != hwnd {
            SwitchToThisWindow(hwnd, true);
        }
        if GetForegroundWindow() != hwnd {
            log(&format!("activation: could not foreground {hwnd:?}; foreground={:?}", GetForegroundWindow()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LWIN: u32 = 0x5B;
    const R: u32 = 0x52;

    fn key(vk: u32, down: bool, time: u32) -> Key {
        Key { vk, down, ext: false, injected: false, time }
    }

    #[test]
    fn lone_press_toggles_and_combo_is_replayed_in_order() {
        let mut w = WinKey::new();
        assert_eq!(w.on_key(key(LWIN, true, 0), false), Verdict { swallow: true, ..Default::default() });
        assert_eq!(w.on_key(key(LWIN, false, 50), false), Verdict { swallow: true, toggle: true, ..Default::default() });

        w.on_key(key(LWIN, true, 100), false);
        let combo = w.on_key(key(R, true, 150), false);
        assert_eq!(combo, Verdict { swallow: true, replay: vec![(LWIN, false, true), (R, false, false)], ..Default::default() });
        assert_eq!(w.on_key(key(R, false, 180), false), Verdict::default());
        let up = w.on_key(key(LWIN, false, 200), false);
        assert_eq!(up, Verdict { swallow: true, replay: vec![(LWIN, true, true)], ..Default::default() });
    }

    // Swallowing it left Win held in Windows: the press had reached the system.
    #[test]
    fn release_without_a_swallowed_press_passes_through() {
        let v = WinKey::new().on_key(key(LWIN, false, 0), false);
        assert!(!v.swallow && !v.toggle && v.replay.is_empty());
    }

    // Win+L and the like: the release happens where the hook cannot see it.
    #[test]
    fn lost_release_of_a_combo_does_not_eat_the_next_press() {
        let mut w = WinKey::new();
        w.on_key(key(LWIN, true, 0), false);
        w.on_key(key(0x4C, true, 50), false);
        assert!(w.on_key(key(LWIN, true, 9000), true).swallow);
        assert!(w.on_key(key(LWIN, false, 9050), false).toggle);

        w.on_key(key(LWIN, true, 10_000), false);
        w.on_key(key(0x4C, true, 10_050), false);
        assert_eq!(w.on_key(key(R, true, 19_000), true).replay, vec![]);
        assert!(!w.down);
    }

    #[test]
    fn lost_release_of_a_lone_press_does_not_turn_typing_into_combos() {
        let mut w = WinKey::new();
        // A held Win repeats, which shows this keyboard does.
        for t in [0, 500, 533, 566] {
            w.on_key(key(LWIN, true, t), false);
        }
        assert_eq!(w.on_key(key(R, true, 600), false).replay.len(), 2);
        w.on_key(key(LWIN, false, 700), false);

        w.on_key(key(LWIN, true, 1000), false);
        let typed = w.on_key(key(R, true, 5000), false);
        assert!(!typed.swallow && typed.replay.is_empty());

        // Without that evidence a long hold is still a combo.
        let mut w = WinKey::new();
        w.on_key(key(LWIN, true, 1000), false);
        assert_eq!(w.on_key(key(R, true, 5000), false).replay.len(), 2);
    }
}
