use crate::prelude::*;
use std::os::windows::process::CommandExt;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::Registry::*;
use windows::Win32::System::TaskScheduler::{ITaskFolder, ITaskService, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN, TaskScheduler};
use windows::Win32::System::Variant::VARIANT;
use windows::core::BSTR;
use windows::Win32::System::Threading::{CreateMutexW, INFINITE, PROCESS_SYNCHRONIZE, WaitForSingleObject};

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const VALUE: PCWSTR = w!("Helm");
const TASK: &str = "Helm";
const OLD_VALUE: PCWSTR = w!("rust_taskbar");
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn exe_command() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    Some(format!("\"{}\"", exe.display()))
}

fn exe_path() -> Option<String> {
    Some(std::env::current_exe().ok()?.display().to_string())
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn command_tag(exe: &str) -> String {
    format!("<Command>{}</Command>", xml_escape(exe))
}

// A logon task starts with the session; Run entries wait several seconds for Explorer to finish its own startup.
// Priority 4 keeps normal CPU, I/O and memory priority (tasks default to below normal).
fn task_xml(exe: &str) -> Option<String> {
    let user = xml_escape(&format!("{}\\{}", std::env::var("USERDOMAIN").ok()?, std::env::var("USERNAME").ok()?));
    Some(format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Starts the Helm taskbar at sign-in.</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>4</Priority>
  </Settings>
  <Actions Context="Author"><Exec>{}</Exec></Actions>
</Task>"#,
        command_tag(exe)
    ))
}

fn task_folder() -> Option<ITaskFolder> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let svc: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER).ok()?;
        let empty = VARIANT::default();
        svc.Connect(&empty, &empty, &empty, &empty).ok()?;
        svc.GetFolder(&BSTR::from("\\")).ok()
    }
}

fn task_definition() -> Option<String> {
    unsafe { Some(task_folder()?.GetTask(&BSTR::from(TASK)).ok()?.Xml().ok()?.to_string()) }
}

fn register_task() -> bool {
    let Some(xml) = exe_path().and_then(|exe| task_xml(&exe)) else { return false };
    let Some(folder) = task_folder() else { return false };
    let empty = VARIANT::default();
    let res = unsafe {
        folder.RegisterTask(&BSTR::from(TASK), &BSTR::from(xml), TASK_CREATE_OR_UPDATE.0, &empty, &empty, TASK_LOGON_INTERACTIVE_TOKEN, &empty)
    };
    if let Err(e) = &res {
        log(&format!("autostart: could not register the logon task, falling back to the Run key: {e}"));
    }
    res.is_ok()
}

fn delete_task() {
    if let Some(folder) = task_folder() {
        let _ = unsafe { folder.DeleteTask(&BSTR::from(TASK), 0) };
    }
}

fn run_entry_exists() -> bool {
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, None, KEY_QUERY_VALUE, &mut key).is_err() {
            return false;
        }
        let found = RegQueryValueExW(key, VALUE, None, None, None, None).is_ok();
        let _ = RegCloseKey(key);
        found
    }
}

fn set_run_entry(on: bool) {
    unsafe {
        let mut key = HKEY::default();
        if RegCreateKeyExW(HKEY_CURRENT_USER, RUN_KEY, None, PCWSTR::null(), REG_OPTION_NON_VOLATILE, KEY_SET_VALUE, None, &mut key, None).is_err() {
            return;
        }
        if on {
            if let Some(cmd) = exe_command() {
                let wide = to_wide(&cmd);
                let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
                if let Err(e) = RegSetValueExW(key, VALUE, None, REG_SZ, Some(bytes)).ok() {
                    log(&format!("autostart: could not write the Run key: {e}"));
                }
            }
        } else {
            let _ = RegDeleteValueW(key, VALUE);
        }
        let _ = RegCloseKey(key);
    }
}

pub(crate) fn is_enabled() -> bool {
    task_definition().is_some() || run_entry_exists()
}

// The logon task is preferred; the Run key is only the fallback when the task cannot be registered.
pub(crate) fn set_enabled(on: bool) {
    if on {
        set_run_entry(!register_task());
    } else {
        delete_task();
        set_run_entry(false);
    }
}

// First run turns autostart on; afterwards the user's choice wins. An enabled entry is re-pointed at the current exe.
// Off the UI thread: talking to the Task Scheduler must not hold back the first paint.
pub(crate) fn init() {
    std::thread::spawn(init_blocking);
}

fn init_blocking() {
    remove_startup_delay();
    let marker = config_dir().map(|d| d.join("autostart_initialized"));
    if let Some(marker) = marker
        && !marker.exists() {
            if let Some(dir) = marker.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&marker, "");
            set_enabled(true);
            return;
        }
    let old = old_entry_exists();
    let task = task_definition();
    let current = exe_path().is_some_and(|exe| task.as_ref().is_some_and(|xml| xml.contains(&command_tag(&exe))));
    if old || run_entry_exists() || (task.is_some() && !current) {
        set_enabled(true);
    }
    if old {
        remove_old_entry();
    }
}

// Windows holds Run-key programs back for about ten seconds after sign-in; a zero delay starts Helm at once.
fn remove_startup_delay() {
    unsafe {
        let mut key = HKEY::default();
        let sub = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Serialize");
        if RegCreateKeyExW(HKEY_CURRENT_USER, sub, None, PCWSTR::null(), REG_OPTION_NON_VOLATILE, KEY_SET_VALUE | KEY_QUERY_VALUE, None, &mut key, None).is_err() {
            return;
        }
        let mut cur = [0u8; 4];
        let mut len = 4u32;
        let ok = RegQueryValueExW(key, w!("StartupDelayInMSec"), None, None, Some(cur.as_mut_ptr()), Some(&mut len)).is_ok();
        if !ok || u32::from_le_bytes(cur) != 0 {
            let _ = RegSetValueExW(key, w!("StartupDelayInMSec"), None, REG_DWORD, Some(&0u32.to_le_bytes()));
        }
        let _ = RegCloseKey(key);
    }
}

fn old_entry_exists() -> bool {
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, None, KEY_QUERY_VALUE, &mut key).is_err() {
            return false;
        }
        let found = RegQueryValueExW(key, OLD_VALUE, None, None, None, None).is_ok();
        let _ = RegCloseKey(key);
        found
    }
}

// Drops the Run entry from when the app was called rust_taskbar.
fn remove_old_entry() {
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, None, KEY_SET_VALUE, &mut key).is_ok() {
            let _ = RegDeleteValueW(key, OLD_VALUE);
            let _ = RegCloseKey(key);
        }
    }
}

pub(crate) fn spawn_watchdog() -> Option<std::process::Child> {
    let exe = std::env::current_exe().ok()?;
    std::process::Command::new(exe)
        .arg("--watchdog")
        .arg(std::process::id().to_string())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok()
}

// Runs in the guardian process: when the taskbar dies without a clean exit, bring Explorer's taskbar back.
pub(crate) fn run_watchdog(pid: u32) {
    unsafe {
        if let Some(h) = open_process(PROCESS_SYNCHRONIZE, pid) {
            WaitForSingleObject(h.0, INFINITE);
        }
        restore_native_taskbars();
        broadcast_taskbar_created_public();
        // The dead process may have left SearchHost suspended.
        crate::start::resume_search_host();
    }
}

// Returns false if another instance already owns the mutex.
pub(crate) fn acquire_single_instance() -> bool {
    unsafe {
        let Ok(h) = CreateMutexW(None, true, w!("Local\\Helm_single_instance")) else { return true };
        let already = GetLastError() == ERROR_ALREADY_EXISTS;
        if already {
            let _ = CloseHandle(h);
        }
        !already
    }
}
