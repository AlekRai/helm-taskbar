//! Wire protocol between the Helm taskbar (host) and its plugins.
//!
//! Each plugin is a separate process started by the host with its stdin/stdout connected to anonymous pipes.
//! Both sides exchange JSON-RPC 2.0 messages, framed as `Content-Length: N\r\n\r\n{json}`.
//! See `methods` for every method and the type of its params.

mod frame;
mod manifest;
mod types;

pub use frame::*;
pub use manifest::*;
pub use types::*;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

pub const PROTOCOL_VERSION: u32 = 1;

// JSON-RPC error codes.
pub const PARSE_ERROR: i64 = -32700;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;
pub const TIMEOUT: i64 = -32000;
pub const NOT_AVAILABLE: i64 = -32001;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

impl std::error::Error for RpcError {}

impl RpcError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

// One JSON-RPC message: a request (method + id), a notification (method only) or a response (id only).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Message {
    #[serde(default = "v2")]
    pub jsonrpc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub params: Value,
    // A null result comes back as None.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

fn v2() -> String {
    "2.0".into()
}

impl Default for Message {
    fn default() -> Self {
        Self { jsonrpc: v2(), id: None, method: None, params: Value::Null, result: None, error: None }
    }
}

pub enum Kind<'a> {
    Request(u64, &'a str),
    Notification(&'a str),
    Response(u64),
    Invalid,
}

fn to_value(v: impl Serialize) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

impl Message {
    pub fn request(id: u64, method: &str, params: impl Serialize) -> Self {
        Self { id: Some(id), method: Some(method.into()), params: to_value(params), ..Default::default() }
    }

    pub fn notification(method: &str, params: impl Serialize) -> Self {
        Self { method: Some(method.into()), params: to_value(params), ..Default::default() }
    }

    pub fn response(id: u64, result: Result<Value, RpcError>) -> Self {
        match result {
            Ok(v) => Self { id: Some(id), result: Some(v), ..Default::default() },
            Err(e) => Self { id: Some(id), error: Some(e), ..Default::default() },
        }
    }

    pub fn kind(&self) -> Kind<'_> {
        match (self.id, self.method.as_deref()) {
            (Some(id), Some(m)) => Kind::Request(id, m),
            (None, Some(m)) => Kind::Notification(m),
            (Some(id), None) => Kind::Response(id),
            (None, None) => Kind::Invalid,
        }
    }

    pub fn params<T: DeserializeOwned>(&self) -> Result<T, RpcError> {
        let p = if self.params.is_null() { Value::Object(Default::default()) } else { self.params.clone() };
        serde_json::from_value(p).map_err(|e| RpcError::new(INVALID_PARAMS, e.to_string()))
    }

    // The response's outcome; a missing result is Null.
    pub fn outcome(&self) -> Result<Value, RpcError> {
        match &self.error {
            Some(e) => Err(e.clone()),
            None => Ok(self.result.clone().unwrap_or(Value::Null)),
        }
    }
}

// Method names. "→ plugin" are sent by the host, "→ host" by plugins. (R) = request, otherwise notification.
pub mod methods {
    // → plugin (R) InitializeParams -> InitializeResult. Always the first message.
    pub const INITIALIZE: &str = "initialize";
    // → plugin. Exit soon; the host kills the process after a grace period.
    pub const SHUTDOWN: &str = "shutdown";
    // → plugin (R) -> null. Liveness check.
    pub const PING: &str = "ping";
    // → plugin InstanceStart / InstanceRef
    pub const INSTANCE_START: &str = "instance/start";
    pub const INSTANCE_STOP: &str = "instance/stop";
    // → plugin OpenParams
    pub const INSTANCE_OPEN: &str = "instance/open";
    // → plugin ItemAction
    pub const ITEM_ACTION: &str = "item/action";
    // → plugin MenuRun
    pub const MENU_RUN: &str = "menu/run";
    // → plugin ChipAction
    pub const CHIP_ACTION: &str = "chip/action";
    // → plugin SettingsAction / SettingsOpen
    pub const SETTINGS_ACTION: &str = "settings/action";
    pub const SETTINGS_OPEN: &str = "settings/open";
    // → plugin ConfigChanged / ThemeInfo / Vec<BarInfo> / Schedule
    pub const CONFIG_CHANGED: &str = "config/changed";
    pub const THEME_CHANGED: &str = "theme/changed";
    pub const BARS_CHANGED: &str = "bars/changed";
    pub const SCHEDULE_CHANGED: &str = "schedule/changed";
    // → plugin. Hide registered popups (the user clicked elsewhere).
    pub const POPUP_DISMISS: &str = "popup/dismiss";
    // → plugin EventParams (topics it subscribed to).
    pub const EVENT: &str = "event";
    // both ways (R) CommandInvoke -> any. The host routes it to the plugin that registered the command.
    pub const COMMAND_INVOKE: &str = "command/invoke";

    // → host StatusUpdate / ItemsUpdate
    pub const STATUS_UPDATE: &str = "status/update";
    pub const ITEMS_UPDATE: &str = "items/update";
    // → host Chip / ChipRemove
    pub const CHIP_UPDATE: &str = "chip/update";
    pub const CHIP_REMOVE: &str = "chip/remove";
    // → host MenuSet
    pub const MENU_SET: &str = "menu/set";
    // → host PopupRegister
    pub const POPUP_REGISTER: &str = "popup/register";
    pub const POPUP_UNREGISTER: &str = "popup/unregister";
    // → host EventParams / Subscribe / CommandRegister
    pub const EVENT_PUBLISH: &str = "event/publish";
    pub const EVENT_SUBSCRIBE: &str = "event/subscribe";
    pub const COMMAND_REGISTER: &str = "command/register";
    // → host ConfigSet
    pub const CONFIG_SET: &str = "config/set";
    // → host SettingsSchema
    pub const SETTINGS_SCHEMA: &str = "settings/schema";
    // → host (R) HostQuery -> the matching value
    pub const HOST_QUERY: &str = "host/query";
    // → host LogParams / SoundParams
    pub const LOG: &str = "log";
    pub const SOUND_PLAY: &str = "sound/play";
}

// Events the host publishes to subscribers.
pub mod topics {
    // The user clocked in (payload null).
    pub const CLOCK_IN: &str = "host.clock_in";
    // The user clocked out; the host waits a few seconds before hiding the group.
    pub const CLOCK_OUT: &str = "host.clock_out";
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn roundtrip() {
        let m = Message::request(7, methods::INSTANCE_START, InstanceStart { show: true, ..Default::default() });
        let mut d = Decoder::new();
        d.push(&encode(&m));
        let back = d.next().unwrap().unwrap();
        assert_eq!(back, m);
        let p: InstanceStart = back.params().unwrap();
        assert!(p.show);
        assert!(matches!(back.kind(), Kind::Request(7, "instance/start")));
    }

    #[test]
    fn null_result_is_ok_null() {
        let m = Message::response(3, Ok(Value::Null));
        let mut d = Decoder::new();
        d.push(&encode(&m));
        let back = d.next().unwrap().unwrap();
        assert!(matches!(back.kind(), Kind::Response(3)));
        assert_eq!(back.outcome(), Ok(Value::Null));
    }

    #[test]
    fn partial_frames() {
        let a = encode(&Message::notification(methods::LOG, LogParams { level: LogLevel::Warn, message: "hi".into() }));
        let b = encode(&Message::response(1, Err(RpcError::new(TIMEOUT, "late"))));
        let all: Vec<u8> = a.iter().chain(b.iter()).copied().collect();
        let mut d = Decoder::new();
        let mut got = Vec::new();
        for chunk in all.chunks(5) {
            d.push(chunk);
            while let Some(m) = d.next() {
                got.push(m.unwrap());
            }
        }
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].params::<LogParams>().unwrap().message, "hi");
        assert_eq!(got[1].outcome().unwrap_err().code, TIMEOUT);
    }

    #[test]
    fn bad_frames_are_skipped() {
        let mut d = Decoder::new();
        d.push(b"Bogus: 1\r\n\r\nContent-Length: 4\r\n\r\nnope");
        d.push(&encode(&Message::notification("x", Value::Null)));
        assert!(d.next().unwrap().is_err());
        assert!(d.next().unwrap().is_err());
        assert_eq!(d.next().unwrap().unwrap().method.as_deref(), Some("x"));
        assert!(d.next().is_none());
    }

    #[test]
    fn blocking_reader() {
        let mut bytes = encode(&Message::notification("a", json!({"k": 1})));
        bytes.extend(encode(&Message::notification("b", Value::Null)));
        let mut r = std::io::BufReader::new(&bytes[..]);
        assert_eq!(read_message(&mut r).unwrap().unwrap().params, json!({"k": 1}));
        assert_eq!(read_message(&mut r).unwrap().unwrap().method.as_deref(), Some("b"));
        assert!(read_message(&mut r).unwrap().is_none());
    }

    #[test]
    fn manifest() {
        let m = Manifest::parse(
            r#"
id = "demo"
name = "Demo"
instances = "multi"
default_group = "work"

[[default_instance]]
id = "demo1"
name = "Demo 1"
settings = { url = "https://example.com" }

[[settings]]
title = "General"
fields = [
  { key = "fast", label = "Fast", type = "toggle", default = true },
  { key = "hours", label = "Hours", type = "hour_range", end_key = "hours_end", default = 6, end_default = 15 },
  { key = "mode", label = "Mode", type = "choice", options = [{ value = "a", label = "A" }, { value = 2, label = "B" }] },
  { key = "scripts", label = "Scripts", type = "list", columns = [{ key = "name" }, { key = "path", kind = "file" }] },
]

[[instance_fields]]
key = "url"
label = "Address"
type = "url"
"#,
        )
        .unwrap();
        assert_eq!(m.command(), "demo.exe");
        assert_eq!(m.instances, InstanceMode::Multi);
        assert_eq!(m.default_instance[0].settings["url"], json!("https://example.com"));
        let d = m.defaults();
        assert_eq!(d["fast"], json!(true));
        assert_eq!(d["hours_end"], json!(15));
        assert!(matches!(&m.settings[0].fields[2].kind, FieldKind::Choice { options } if options[1].value == json!(2)));
        assert!(matches!(&m.settings[0].fields[3].kind, FieldKind::List { columns } if columns[1].kind == ColumnKind::File));
        assert!(matches!(m.instance_fields[0].kind, FieldKind::Url { .. }));
        assert!(m.instance_defaults().contains_key("url"));
    }
}
