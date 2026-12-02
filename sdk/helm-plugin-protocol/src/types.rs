// Parameters and results of every method in `methods`.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

fn yes() -> bool {
    true
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct HostEnv {
    pub host_pid: u32,
    // %APPDATA%\Helm
    pub base_dir: String,
    // A folder the plugin owns (%APPDATA%\Helm\plugin-data\<id>).
    pub data_dir: String,
    pub low_memory: bool,
    pub dev: bool,
    // How often pages should poll for changes.
    pub poll_ms: u64,
    // Shared service options the user sets in Helm.
    pub panel_widen: bool,
    pub open_in_panel: bool,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
pub struct ThemeInfo {
    pub dark: bool,
    // 0xRRGGBB
    pub accent: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct BarInfo {
    pub monitor: i64,
    pub rect: Rect,
    pub scale: f32,
    pub primary: bool,
}

// Working hours and the clock in/out state the user keeps in Helm.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Schedule {
    // Group the schedule applies to ("work").
    pub group: String,
    // Bit 0 = Sunday.
    pub days: u8,
    pub start: u8,
    pub end: u8,
    pub clocked_in: bool,
    pub clocked_out: bool,
    // Which groups are currently shown.
    pub visible: BTreeMap<String, bool>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct InstanceInfo {
    pub id: String,
    pub name: String,
    pub group: String,
    pub enabled: bool,
    #[serde(default)]
    pub settings: Map<String, Value>,
}

impl InstanceInfo {
    pub fn str(&self, key: &str) -> Option<&str> {
        self.settings.get(key).and_then(Value::as_str)
    }

    pub fn bool(&self, key: &str) -> Option<bool> {
        self.settings.get(key).and_then(Value::as_bool)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct InitializeParams {
    pub protocol_version: u32,
    pub plugin_id: String,
    pub plugin_dir: String,
    // Plugin-wide settings ([plugins.<id>]).
    pub config: Map<String, Value>,
    pub instances: Vec<InstanceInfo>,
    pub env: HostEnv,
    pub theme: ThemeInfo,
    pub bars: Vec<BarInfo>,
    pub schedule: Schedule,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct InitializeResult {
    pub protocol_version: u32,
    // Event topics to receive.
    #[serde(default)]
    pub subscriptions: Vec<String>,
    // Commands other plugins may invoke on this one.
    #[serde(default)]
    pub commands: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct ConfigChanged {
    pub config: Map<String, Value>,
    pub instances: Vec<InstanceInfo>,
    pub env: HostEnv,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct InstanceStart {
    pub instance: InstanceInfo,
    // Show the main window right away (the user asked to open it).
    #[serde(default)]
    pub show: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct InstanceRef {
    pub id: String,
}

// Open an instance's main window, optionally at `target` (a URL or an item key).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct OpenParams {
    pub instance: String,
    #[serde(default)]
    pub target: Option<String>,
    // A taskbar click: hide the window if it's already showing instead of raising it.
    #[serde(default)]
    pub toggle: bool,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ItemActionKind {
    #[default]
    Open,
    // Open in a popup panel at `rect`.
    OpenPanel,
    MarkRead,
    // The user clicked the item (it can stop flashing).
    Seen,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct ItemAction {
    pub instance: String,
    pub key: String,
    pub action: ItemActionKind,
    #[serde(default)]
    pub rect: Option<Rect>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct StatusUpdate {
    pub instance: String,
    // Display name; None keeps the configured one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub unread: u32,
    // Needs the user's attention (flashes when notifications are on).
    #[serde(default)]
    pub attention: bool,
    // Signed out; the user must sign in again.
    #[serde(default)]
    pub signin: bool,
    #[serde(default)]
    pub in_call: bool,
    // png/ico file or an exe to take the icon from; None keeps the last one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    // Tooltip; None lets the host describe the status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tooltip: Option<String>,
    // Hide the instance from the bar and flyouts.
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub key: String,
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub preview: String,
    // Identity used to decide whether the item is new; defaults to `key`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify_key: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ItemsUpdate {
    pub instance: String,
    pub items: Vec<Item>,
    // New items notify (flash, sound); false for launcher lists.
    #[serde(default = "yes")]
    pub notify: bool,
    // Items have a mark-as-read button.
    #[serde(default = "yes")]
    pub mark_read: bool,
    // Items can open in a popup panel.
    #[serde(default = "yes")]
    pub panel: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel_width: Option<u32>,
}

impl Default for ItemsUpdate {
    fn default() -> Self {
        Self { instance: String::new(), items: Vec::new(), notify: true, mark_read: true, panel: true, panel_width: None }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Segment {
    pub text: String,
    // 0xRRGGBB; None uses the theme's text colour.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<u32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub bold: bool,
    // Logical pixels; longer text is elided.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_width: Option<f32>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct ChipRow {
    pub key: String,
    #[serde(default)]
    pub time: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub status: String,
    // 0 past, 1 current, 2 upcoming.
    #[serde(default)]
    pub state: u8,
    // Label of the row's button (empty = none); sends chip/action with action "button".
    #[serde(default)]
    pub action_label: String,
}

// A text button on the bar, beside the service groups; clicking it opens a flyout with `rows`.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Chip {
    pub id: String,
    pub segments: Vec<Segment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tooltip: Option<String>,
    #[serde(default)]
    pub rows: Vec<ChipRow>,
    // Shown only while this group is visible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct ChipRemove {
    pub id: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct ChipAction {
    pub chip: String,
    #[serde(default)]
    pub row: Option<String>,
    // "click" (chip or row), "button" (a row's button).
    pub action: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct MenuItem {
    pub id: String,
    pub label: String,
    #[serde(default = "yes")]
    pub enabled: bool,
}

// Context menu entries for "instance:<id>" or "chip:<id>"; the host adds its own.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct MenuSet {
    pub target: String,
    pub items: Vec<MenuItem>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct MenuRun {
    pub target: String,
    pub id: String,
}

// A plugin window the host should treat as its own popup: clicks inside don't dismiss popups,
// and "popup/dismiss" is sent when the user clicks elsewhere.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct PopupRegister {
    pub hwnd: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct SettingsAction {
    pub action: String,
    #[serde(default)]
    pub instance: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct SettingsOpen {
    #[serde(default)]
    pub instance: Option<String>,
}

// Replaces the manifest's settings schema at runtime.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct SettingsSchema {
    #[serde(default)]
    pub sections: Vec<crate::Section>,
    #[serde(default)]
    pub instance_fields: Vec<crate::Field>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct EventParams {
    pub topic: String,
    #[serde(default)]
    pub payload: Value,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Subscribe {
    pub topics: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct CommandRegister {
    pub commands: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct CommandInvoke {
    pub command: String,
    #[serde(default)]
    pub args: Value,
}

// Persist a setting: plugin-wide when `instance` is None.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct ConfigSet {
    #[serde(default)]
    pub instance: Option<String>,
    pub key: String,
    pub value: Value,
}

// "theme", "bars", "schedule", "env" or "instances".
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct HostQuery {
    pub what: String,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Error,
    Warn,
    #[default]
    Info,
    Debug,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct LogParams {
    #[serde(default)]
    pub level: LogLevel,
    pub message: String,
}

// Play the user's notification ("notify") or sign-in ("signin") sound.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct SoundParams {
    pub kind: String,
}
