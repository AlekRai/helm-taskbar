// The pipes to the host are the process's stdin/stdout. They are taken over here and the standard
// handles pointed at NUL, so stray prints (or child processes) can't corrupt the protocol.
use crate::host::Job;
use crate::*;
use std::fs::File;
use std::io::{BufReader, Write};
use std::os::windows::io::FromRawHandle;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Console::*;

pub(crate) fn take_stdio() -> (Option<File>, Box<dyn Write + Send>) {
    unsafe {
        let input = GetStdHandle(STD_INPUT_HANDLE).unwrap_or_default();
        let output = GetStdHandle(STD_OUTPUT_HANDLE).unwrap_or_default();
        let err = GetStdHandle(STD_ERROR_HANDLE).unwrap_or_default();
        if input.is_invalid() || input.0.is_null() || output.is_invalid() || output.0.is_null() {
            eprintln!("helm plugin: no host pipes; run it from Helm or pass --standalone");
            std::process::exit(2);
        }
        for h in [input, output, err] {
            if !h.is_invalid() && !h.0.is_null() {
                let _ = SetHandleInformation(h, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0));
            }
        }
        if let Ok(nul) = CreateFileW(
            w!("NUL"),
            (GENERIC_READ | GENERIC_WRITE).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        ) {
            let _ = SetStdHandle(STD_INPUT_HANDLE, nul);
            let _ = SetStdHandle(STD_OUTPUT_HANDLE, nul);
        }
        let input = File::from_raw_handle(input.0 as _);
        let output = File::from_raw_handle(output.0 as _);
        (Some(input), Box::new(std::io::BufWriter::new(output)))
    }
}

// --standalone: messages for the host go to the console the plugin was started from.
pub(crate) fn console() -> Box<dyn Write + Send> {
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
    match std::fs::OpenOptions::new().write(true).open("CONOUT$") {
        Ok(f) => Box::new(f),
        Err(_) => Box::new(std::io::sink()),
    }
}

pub(crate) fn spawn_reader(input: File, host: Host) {
    std::thread::Builder::new()
        .name("helm-host-reader".into())
        .spawn(move || {
            let mut r = BufReader::new(input);
            loop {
                match read_message(&mut r) {
                    Ok(Some(m)) => host.0.push(Job::Msg(m)),
                    Ok(None) => break,
                    Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                        host.log(LogLevel::Warn, &format!("bad message from host: {e}"));
                    }
                    Err(_) => break,
                }
            }
            host.0.push(Job::Eof);
        })
        .expect("reader thread");
}
