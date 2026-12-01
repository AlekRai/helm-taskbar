//! Self-update for a build that runs from its git checkout: fetch, fast-forward, rebuild, restart.
use crate::prelude::*;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::System::Threading::{PROCESS_SYNCHRONIZE, WaitForSingleObject};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
// The commit this exe was built from (see build.rs); empty when it was built outside git.
const BUILT_COMMIT: &str = env!("HELM_COMMIT");
static BUSY: AtomicBool = AtomicBool::new(false);

fn short(commit: &str) -> &str {
    commit.get(..7).unwrap_or("unknown")
}

pub(crate) fn version_text() -> String {
    format!("Version {}", short(BUILT_COMMIT))
}

fn status(text: String) {
    let _ = slint::invoke_from_event_loop(move || {
        crate::settings::with_window(|ui| {
            ui.set_update_busy(BUSY.load(Ordering::SeqCst));
            ui.set_update_status(text.into());
        });
    });
}

// Runs a console tool hidden; on failure returns the last line it printed.
fn run(dir: &Path, program: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(program)
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("could not run {program}: {e}"))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).trim().to_string());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    log(&format!("update: {program} {} failed:\n{err}", args.join(" ")));
    Err(err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("failed").trim().to_string())
}

fn cargo() -> String {
    std::env::var_os("USERPROFILE")
        .map(|h| PathBuf::from(h).join(".cargo\\bin\\cargo.exe"))
        .filter(|p| p.exists())
        .map_or_else(|| "cargo".into(), |p| p.to_string_lossy().into_owned())
}

// Returns the commit that is now running or about to be, and whether a new build was started.
fn update() -> Result<(String, bool), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let repo = exe
        .ancestors()
        .find(|d| d.join(".git").exists() && d.join("Cargo.toml").exists())
        .ok_or("This build does not run from its git checkout")?
        .to_path_buf();

    status("Checking for updates...".into());
    run(&repo, "git", &["fetch", "--quiet"])?;
    if run(&repo, "git", &["rev-list", "--count", "HEAD..@{u}"])? != "0" {
        run(&repo, "git", &["merge", "--ff-only", "--quiet", "@{u}"])?;
    }
    let head = run(&repo, "git", &["rev-parse", "HEAD"])?;
    if head == BUILT_COMMIT {
        return Ok((head, false));
    }

    status(format!("Building {}...", short(&head)));
    // A running exe cannot be overwritten, but it can be renamed out of the way.
    let old = exe.with_extension("old.exe");
    let _ = std::fs::remove_file(&old);
    std::fs::rename(&exe, &old).map_err(|e| format!("could not move the running exe: {e}"))?;
    let mut args = vec!["build", "--workspace"];
    if exe.parent().and_then(Path::file_name).is_some_and(|n| n == "release") {
        args.push("--release");
    }
    let built = run(&repo, &cargo(), &args);
    if built.is_err() || !exe.exists() {
        let _ = std::fs::remove_file(&exe);
        let _ = std::fs::rename(&old, &exe);
        return Err(format!("Build failed: {}", built.err().unwrap_or_else(|| "no exe was produced".into())));
    }
    Command::new(&exe)
        .arg("--after")
        .arg(std::process::id().to_string())
        .current_dir(&repo)
        .spawn()
        .map_err(|e| format!("could not start the new build: {e}"))?;
    Ok((head, true))
}

// The Update button: works in the background and reports through the Settings window.
pub(crate) fn start() {
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        let result = update();
        BUSY.store(false, Ordering::SeqCst);
        match result {
            Ok((head, true)) => {
                status(format!("Restarting into {}...", short(&head)));
                let _ = slint::invoke_from_event_loop(|| unsafe { quit_all() });
            }
            Ok((head, false)) => status(format!("Up to date (version {})", short(&head))),
            Err(e) => status(format!("Update failed: {e}")),
        }
    });
}

// Startup of a freshly built exe: wait for the instance that launched it, then drop its exe.
pub(crate) fn finish(after: Option<u32>) {
    if let Some(h) = after.and_then(|pid| open_process(PROCESS_SYNCHRONIZE, pid)) {
        unsafe { WaitForSingleObject(h.0, 15_000) };
    }
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(exe.with_extension("old.exe"));
    }
}
