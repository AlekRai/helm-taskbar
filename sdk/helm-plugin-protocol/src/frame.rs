// Framing: every message is `Content-Length: N\r\n\r\n` followed by N bytes of UTF-8 JSON (as in LSP).
use crate::Message;
use std::io::{self, BufRead, Write};

pub fn encode(msg: &Message) -> Vec<u8> {
    let body = serde_json::to_vec(msg).unwrap_or_default();
    let mut out = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    out.extend_from_slice(&body);
    out
}

pub fn write_message(w: &mut impl Write, msg: &Message) -> io::Result<()> {
    w.write_all(&encode(msg))?;
    w.flush()
}

// Reads one message; Ok(None) at a clean end of stream.
pub fn read_message(r: &mut impl BufRead) -> io::Result<Option<Message>> {
    let mut len: Option<usize> = None;
    let mut line = String::new();
    loop {
        line.clear();
        if r.read_line(&mut line)? == 0 {
            return if len.is_none() { Ok(None) } else { Err(io::ErrorKind::UnexpectedEof.into()) };
        }
        let l = line.trim_end_matches(['\r', '\n']);
        if l.is_empty() {
            if len.is_some() {
                break;
            }
            continue;
        }
        if let Some(n) = header_len(l) {
            len = Some(n);
        }
    }
    let mut body = vec![0u8; len.unwrap_or(0)];
    r.read_exact(&mut body)?;
    serde_json::from_slice(&body).map(Some).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn header_len(line: &str) -> Option<usize> {
    let (k, v) = line.split_once(':')?;
    k.trim().eq_ignore_ascii_case("content-length").then(|| v.trim().parse().ok()).flatten()
}

// Incremental decoder for callers that receive arbitrary chunks.
#[derive(Default)]
pub struct Decoder {
    buf: Vec<u8>,
}

#[derive(Debug)]
pub enum DecodeError {
    Header(String),
    Json(serde_json::Error),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DecodeError::Header(h) => write!(f, "bad frame header: {h}"),
            DecodeError::Json(e) => write!(f, "bad message: {e}"),
        }
    }
}

impl std::error::Error for DecodeError {}

impl Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    // The next complete message, if any. A malformed frame is consumed and reported once.
    pub fn next(&mut self) -> Option<Result<Message, DecodeError>> {
        let end = self.buf.windows(4).position(|w| w == b"\r\n\r\n")?;
        let head = String::from_utf8_lossy(&self.buf[..end]).into_owned();
        let Some(len) = head.lines().find_map(header_len) else {
            self.buf.drain(..end + 4);
            return Some(Err(DecodeError::Header(head)));
        };
        let start = end + 4;
        if self.buf.len() < start + len {
            return None;
        }
        let body: Vec<u8> = self.buf.drain(..start + len).skip(start).collect();
        Some(serde_json::from_slice(&body).map_err(DecodeError::Json))
    }
}
