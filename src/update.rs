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

fn checkout(exe: &Path) -> Option<PathBuf> {
    exe.ancestors().find(|d| d.join(".git").exists() && d.join("Cargo.toml").exists()).map(Path::to_path_buf)
}

fn release(exe: &Path) -> bool {
    exe.parent().and_then(Path::file_name).is_some_and(|n| n == "release")
}

// The bundled plugins: git submodules in plugins\<id>, each its own cargo project sharing plugins\target.
struct Bundled {
    id: String,
    dir: PathBuf,
    exe: PathBuf,
}

fn bundled(repo: &Path, release: bool) -> Vec<Bundled> {
    let root = repo.join("plugins");
    let Ok(rd) = std::fs::read_dir(&root) else { return Vec::new() };
    let mut out: Vec<Bundled> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|d| d.file_name().is_some_and(|n| !n.to_string_lossy().starts_with(['_', '.']) && n != "target"))
        .filter(|d| d.join("Cargo.toml").is_file())
        .filter_map(|dir| {
            let text = std::fs::read_to_string(dir.join("plugin.toml")).ok()?;
            let manifest = helm_plugin_protocol::Manifest::parse(&text).ok()?;
            let exe = root.join("target").join(if release { "release" } else { "debug" }).join(manifest.command());
            Some(Bundled { id: manifest.id.clone(), dir, exe })
        })
        .collect();
    out.sort_by(|a, b| a.dir.cmp(&b.dir));
    out
}

fn build_plugin(p: &Bundled, release: bool) -> Result<(), String> {
    let mut args = vec!["build"];
    if release {
        args.push("--release");
    }
    // Run from the plugin folder so cargo picks up plugins\.cargo\config.toml (the shared target folder).
    run(&p.dir, &cargo(), &args).map(|_| ())
}

// Checks out submodules that are not there yet (a checkout updated by a build from before plugins
// were submodules); leaves initialised ones alone so local plugin work is kept.
fn init_submodules(repo: &Path) -> Result<bool, String> {
    if !repo.join(".gitmodules").is_file() {
        return Ok(false);
    }
    let missing: Vec<String> = run(repo, "git", &["submodule", "status"])?
        .lines()
        .filter_map(|l| l.strip_prefix('-'))
        .filter_map(|l| l.split_whitespace().nth(1).map(str::to_string))
        .collect();
    if missing.is_empty() {
        return Ok(false);
    }
    let mut args = vec!["submodule", "update", "--init", "--quiet", "--"];
    args.extend(missing.iter().map(String::as_str));
    run(repo, "git", &args)?;
    Ok(true)
}

// winkey_hook.dll is its own cargo project (outside the workspace): Start menu hosts keep the DLL beside
// helm.exe loaded, so it is built in winkey_hook\target and installed by moving the loaded one aside.
// Returns whether a new DLL was installed.
fn ensure_hook(repo: &Path, exe: &Path, release: bool, build: bool) -> Result<bool, String> {
    let dir = repo.join("winkey_hook");
    if !dir.join("Cargo.toml").is_file() {
        return Ok(false);
    }
    let built = dir.join("target").join(if release { "release" } else { "debug" }).join("winkey_hook.dll");
    if build || !built.is_file() {
        let mut args = vec!["build"];
        if release {
            args.push("--release");
        }
        run(&dir, &cargo(), &args).map_err(|e| format!("Building winkey_hook failed: {e}"))?;
    }
    let dest = exe.with_file_name("winkey_hook.dll");
    let new = std::fs::read(&built).map_err(|e| format!("could not read {}: {e}", built.display()))?;
    if std::fs::read(&dest).is_ok_and(|old| old == new) {
        return Ok(false);
    }
    let folder = exe.parent().unwrap_or(Path::new("."));
    // Copies moved aside earlier can go once no Start host has them loaded any more.
    if let Ok(rd) = std::fs::read_dir(folder) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with("winkey_hook.") && name.ends_with(".old.dll") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    if dest.exists() {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
        let aside = folder.join(format!("winkey_hook.{stamp}.old.dll"));
        if std::fs::remove_file(&dest).is_err() {
            std::fs::rename(&dest, &aside).map_err(|e| format!("could not move the loaded winkey_hook.dll: {e}"))?;
        }
    }
    std::fs::write(&dest, new).map_err(|e| format!("could not install winkey_hook.dll: {e}"))?;
    Ok(true)
}

// At startup: a checkout without its plugins (fresh clone, or just updated from a build that had the
// services built in) gets them fetched and built in the background, then they start as usual.
pub(crate) fn ensure_plugins() {
    let Some(exe) = std::env::current_exe().ok() else { return };
    let Some(repo) = checkout(&exe) else { return };
    let release = release(&exe);
    std::thread::spawn(move || {
        if BUSY.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Err(e) = ensure_hook(&repo, &exe, release, false) {
            log(&format!("start: {e}"));
        }
        let mut changed = match init_submodules(&repo) {
            Ok(c) => c,
            Err(e) => {
                log(&format!("plugins: could not fetch the bundled plugins: {e}"));
                false
            }
        };
        for p in bundled(&repo, release).iter().filter(|p| !p.exe.is_file()) {
            log(&format!("plugins: building {}", p.dir.display()));
            match build_plugin(p, release) {
                Ok(()) => changed = true,
                Err(e) => log(&format!("plugins: could not build {}: {e}", p.dir.display())),
            }
        }
        BUSY.store(false, Ordering::SeqCst);
        if changed {
            let _ = slint::invoke_from_event_loop(crate::plugins::rescan);
        }
    });
}

// Runs `f` on the UI thread and returns its result.
fn on_ui_ret<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> Option<R> {
    let (tx, rx) = std::sync::mpsc::channel();
    slint::invoke_from_event_loop(move || {
        let _ = tx.send(f());
    })
    .ok()?;
    rx.recv_timeout(std::time::Duration::from_secs(10)).ok()
}

// Runs `f` on the UI thread and waits for it.
fn on_ui(f: impl FnOnce() + Send + 'static) {
    on_ui_ret(f);
}

// ---------- plugin changes ----------

// Written by scripts\update-plugin.ps1 to keep a plugin stopped while it builds it itself.
fn hold_file(repo: &Path, id: &str) -> PathBuf {
    repo.join("plugins").join("target").join(format!(".hold-{id}"))
}

// Newest change among a plugin's sources (not its build output).
fn newest_source(dir: &Path) -> Option<std::time::SystemTime> {
    let mut newest = None;
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(t) = e.file_type() else { continue };
            if t.is_dir() {
                if name != "target" && name != ".git" {
                    todo.push(e.path());
                }
            } else if let Ok(m) = e.metadata().and_then(|m| m.modified()) {
                newest = newest.max(Some(m));
            }
        }
    }
    newest
}

static SEEN: std::sync::Mutex<Vec<(String, std::time::SystemTime)>> = std::sync::Mutex::new(Vec::new());

// Whether a plugin's sources changed since it was last built here (or seen to have been).
fn changed(p: &Bundled) -> Option<std::time::SystemTime> {
    let src = newest_source(&p.dir)?;
    let mut seen = SEEN.lock().ok()?;
    let at = match seen.iter().position(|(id, _)| *id == p.id) {
        Some(i) => i,
        None => {
            let built = std::fs::metadata(&p.exe).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
            seen.push((p.id.clone(), built));
            seen.len() - 1
        }
    };
    (src > seen[at].1).then_some(src)
}

fn mark_built(p: &Bundled, src: std::time::SystemTime) {
    if let Ok(mut seen) = SEEN.lock() {
        seen.retain(|(id, _)| *id != p.id);
        seen.push((p.id.clone(), src));
    }
}

// Stops the plugin, rebuilds it and lets Helm pick up the new exe and plugin.toml.
fn rebuild(p: &Bundled, release: bool) -> Result<(), String> {
    let id = p.id.clone();
    on_ui(move || crate::plugins::hold(&id, true));
    let mut stopped = false;
    for _ in 0..60 {
        let id = p.id.clone();
        if on_ui_ret(move || crate::plugins::is_stopped(&id)).unwrap_or(true) {
            stopped = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    let result = if stopped { build_plugin(p, release) } else { Err("the plugin did not stop".into()) };
    let id = p.id.clone();
    on_ui(move || {
        crate::plugins::hold(&id, false);
        crate::plugins::rescan();
    });
    result
}

// Rebuilds the plugins whose sources changed; returns how many were rebuilt.
fn rebuild_changed(repo: &Path, plugins: &[Bundled], release: bool) -> Result<usize, String> {
    let mut n = 0;
    for p in plugins {
        if hold_file(repo, &p.id).exists() {
            continue;
        }
        let Some(src) = changed(p) else { continue };
        status(format!("Rebuilding plugin {}...", p.id));
        log(&format!("plugins: {} changed, rebuilding", p.id));
        mark_built(p, src);
        rebuild(p, release).map_err(|e| format!("Building plugin {} failed: {e}", p.id))?;
        n += 1;
    }
    Ok(n)
}

// Watches the bundled plugins: edited sources rebuild and restart that plugin, and a hold file (see
// scripts\update-plugin.ps1) keeps a plugin stopped while the script builds it.
pub(crate) fn watch_plugins() {
    let Some(exe) = std::env::current_exe().ok() else { return };
    let Some(repo) = checkout(&exe) else { return };
    let release = release(&exe);
    std::thread::spawn(move || {
        let mut held: Vec<String> = Vec::new();
        loop {
            std::thread::sleep(std::time::Duration::from_secs(2));
            let plugins = bundled(&repo, release);
            let want: Vec<String> = plugins.iter().filter(|p| hold_file(&repo, &p.id).exists()).map(|p| p.id.clone()).collect();
            if want != held {
                let (add, drop): (Vec<_>, Vec<_>) =
                    (want.iter().filter(|i| !held.contains(i)).cloned().collect(), held.iter().filter(|i| !want.contains(i)).cloned().collect());
                let released = !drop.is_empty();
                on_ui(move || {
                    add.iter().for_each(|i| crate::plugins::hold(i, true));
                    drop.iter().for_each(|i| crate::plugins::hold(i, false));
                    if released {
                        crate::plugins::rescan();
                    }
                });
                held = want;
            }
            if BUSY.swap(true, Ordering::SeqCst) {
                continue;
            }
            if let Err(e) = rebuild_changed(&repo, &plugins, release) {
                log(&format!("plugins: {e}"));
            }
            BUSY.store(false, Ordering::SeqCst);
        }
    });
}

// Returns the commit that is now running or about to be, and whether a new build was started.
fn update() -> Result<(String, bool), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let repo = checkout(&exe).ok_or("This build does not run from its git checkout")?;
    let release = release(&exe);

    status("Checking for updates...".into());
    run(&repo, "git", &["fetch", "--quiet"])?;
    let status_of = |repo: &Path| -> Result<String, String> {
        if repo.join(".gitmodules").is_file() { run(repo, "git", &["submodule", "status"]) } else { Ok(String::new()) }
    };
    let before = status_of(&repo)?;
    if run(&repo, "git", &["rev-list", "--count", "HEAD..@{u}"])? != "0" {
        run(&repo, "git", &["merge", "--ff-only", "--quiet", "@{u}"])?;
    }
    if repo.join(".gitmodules").is_file() {
        run(&repo, "git", &["submodule", "sync", "--quiet"])?;
        run(&repo, "git", &["submodule", "update", "--init", "--quiet"])?;
    }
    let after = status_of(&repo)?;
    let head = run(&repo, "git", &["rev-parse", "HEAD"])?;
    let plugins = bundled(&repo, release);
    // The plugins build against sdk\ in this checkout, so a new taskbar commit rebuilds them too.
    let stale = head != BUILT_COMMIT || before != after || plugins.iter().any(|p| !p.exe.is_file());
    if !stale {
        let n = rebuild_changed(&repo, &plugins, release)?;
        if n > 0 {
            status(format!("Rebuilt {n} changed plugin(s)"));
        }
        return Ok((head, false));
    }

    if !plugins.is_empty() {
        status(format!("Building plugins for {}...", short(&head)));
        // A running plugin's exe is locked; they stay stopped until the restart.
        on_ui(|| crate::plugins::pause(true));
        for p in &plugins {
            if let Err(e) = build_plugin(p, release) {
                on_ui(|| crate::plugins::pause(false));
                let name = p.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                return Err(format!("Building plugin {name} failed: {e}"));
            }
        }
    }
    if head == BUILT_COMMIT {
        restart(&exe, &repo)?;
        return Ok((head, true));
    }

    status(format!("Building {}...", short(&head)));
    if let Err(e) = ensure_hook(&repo, &exe, release, true) {
        on_ui(|| crate::plugins::pause(false));
        return Err(e);
    }
    // A running exe cannot be overwritten, but it can be renamed out of the way.
    let old = exe.with_extension("old.exe");
    let _ = std::fs::remove_file(&old);
    if let Err(e) = std::fs::rename(&exe, &old) {
        on_ui(|| crate::plugins::pause(false));
        return Err(format!("could not move the running exe: {e}"));
    }
    let mut args = vec!["build", "--workspace"];
    if release {
        args.push("--release");
    }
    let built = run(&repo, &cargo(), &args);
    if built.is_err() || !exe.exists() {
        let _ = std::fs::remove_file(&exe);
        let _ = std::fs::rename(&old, &exe);
        on_ui(|| crate::plugins::pause(false));
        return Err(format!("Build failed: {}", built.err().unwrap_or_else(|| "no exe was produced".into())));
    }
    restart(&exe, &repo)?;
    Ok((head, true))
}

fn restart(exe: &Path, repo: &Path) -> Result<(), String> {
    Command::new(exe)
        .arg("--after")
        .arg(std::process::id().to_string())
        .current_dir(repo)
        .spawn()
        .map(|_| ())
        .map_err(|e| {
            on_ui(|| crate::plugins::pause(false));
            format!("could not start the new build: {e}")
        })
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
