// A running plugin process: its pipes, the reader/writer threads, and requests awaiting an answer.
use super::*;
use std::io::{BufReader, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Instant;
use windows::Win32::System::JobObjects::*;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub(super) type Reply = Box<dyn FnOnce(Result<Value, hp::RpcError>)>;

struct Pending {
    deadline: Instant,
    done: Reply,
}

pub(super) struct Proc {
    child: Child,
    pub(super) pid: u32,
    pub(super) generation: u64,
    tx: mpsc::Sender<Vec<u8>>,
    // The plugin answered "initialize"; until then other messages wait in `queue`.
    pub(super) ready: bool,
    queue: Vec<Message>,
    next_id: u64,
    pending: HashMap<u64, Pending>,
    pub(super) started: Instant,
    // "shutdown" was sent; the process is killed if still alive at this time.
    pub(super) stopping: Option<Instant>,
    pub(super) last_ping: Instant,
}

// Every plugin runs in one job that dies with Helm, so a crash never leaves plugins behind.
// Processes the plugins start themselves (browsers, mstsc) break away and outlive it.
fn job() -> Option<HANDLE> {
    static JOB: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let h = *JOB.get_or_init(|| unsafe {
        let Ok(job) = CreateJobObjectW(None, PCWSTR::null()) else { return 0 };
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
        let _ = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const c_void,
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        job.0 as usize
    });
    (h != 0).then(|| HANDLE(h as *mut c_void))
}

static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl Proc {
    pub(super) fn spawn(id: &str, exe: &Path, dir: &Path, args: &[String], log: &Path) -> Result<Proc, String> {
        let stderr = std::fs::File::create(log).map(Stdio::from).unwrap_or_else(|_| Stdio::null());
        let mut child = Command::new(exe)
            .args(args)
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("{}: {e}", exe.display()))?;
        if let Some(job) = job() {
            unsafe {
                let _ = AssignProcessToJobObject(job, HANDLE(child.as_raw_handle()));
            }
        }
        let generation = GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            return Err("no pipes".into());
        };
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        // Dropping `tx` (with the Proc) closes stdin, which tells the plugin to exit.
        std::thread::spawn(move || {
            for buf in rx {
                if stdin.write_all(&buf).and_then(|_| stdin.flush()).is_err() {
                    break;
                }
            }
        });
        let owner = id.to_string();
        std::thread::spawn(move || {
            let mut r = BufReader::new(stdout);
            loop {
                match hp::read_message(&mut r) {
                    Ok(Some(m)) => {
                        let owner = owner.clone();
                        if slint::invoke_from_event_loop(move || host::on_message(&owner, generation, m)).is_err() {
                            return;
                        }
                    }
                    Ok(None) => break,
                    Err(e) if e.kind() == std::io::ErrorKind::InvalidData => continue,
                    Err(_) => break,
                }
            }
            let _ = slint::invoke_from_event_loop(move || super::exited(&owner, generation));
        });
        let now = Instant::now();
        Ok(Proc {
            pid: child.id(),
            child,
            generation,
            tx,
            ready: false,
            queue: Vec::new(),
            next_id: 1,
            pending: HashMap::new(),
            started: now,
            stopping: None,
            last_ping: now,
        })
    }

    fn write(&self, m: &Message) {
        let _ = self.tx.send(hp::encode(m));
    }

    // Sends now if the plugin is initialized, else once it is.
    pub(super) fn send(&mut self, m: Message) {
        if self.ready {
            self.write(&m);
        } else {
            self.queue.push(m);
        }
    }

    pub(super) fn flush(&mut self) {
        for m in std::mem::take(&mut self.queue) {
            self.write(&m);
        }
    }

    // `immediate` skips the queue (only "initialize" needs that).
    pub(super) fn request(&mut self, method: &str, params: impl serde::Serialize, timeout: Duration, immediate: bool, done: Reply) {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(id, Pending { deadline: Instant::now() + timeout, done });
        let m = Message::request(id, method, params);
        if immediate {
            self.write(&m);
        } else {
            self.send(m);
        }
    }

    pub(super) fn take_reply(&mut self, id: u64) -> Option<Reply> {
        self.pending.remove(&id).map(|p| p.done)
    }

    pub(super) fn take_expired(&mut self, now: Instant) -> Vec<Reply> {
        let late: Vec<u64> = self.pending.iter().filter(|(_, p)| p.deadline <= now).map(|(id, _)| *id).collect();
        late.into_iter().filter_map(|id| self.pending.remove(&id)).map(|p| p.done).collect()
    }

    pub(super) fn take_all_replies(&mut self) -> Vec<Reply> {
        self.pending.drain().map(|(_, p)| p.done).collect()
    }

    pub(super) fn respond(&self, id: u64, result: Result<Value, hp::RpcError>) {
        self.write(&Message::response(id, result));
    }

    pub(super) fn shutdown(&mut self) {
        self.write(&Message::notification(methods::SHUTDOWN, Value::Null));
        self.stopping = Some(Instant::now() + Duration::from_secs(3));
    }

    pub(super) fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    pub(super) fn exit_code(&mut self) -> Option<i32> {
        self.child.try_wait().ok().flatten().and_then(|s| s.code())
    }

    // The process ended (its pipe may still be open in a process it started).
    pub(super) fn is_dead(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)))
    }
}
