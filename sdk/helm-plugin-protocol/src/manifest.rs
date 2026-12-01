// plugin.toml: what the host needs to know without starting the plugin.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    // Executable, relative to the plugin folder; defaults to "<id>.exe".
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "one")]
    pub protocol: u32,
    // Icon shown in settings (png/ico relative to the plugin folder, or an exe).
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub instances: InstanceMode,
    // Group new instances go to ("personal", "work", ...).
    #[serde(default)]
    pub default_group: Option<String>,
    // Instances created on first run.
    #[serde(default)]
    pub default_instance: Vec<InstanceDefault>,
    // Plugin-wide settings, rendered by the host.
    #[serde(default)]
    pub settings: Vec<Section>,
    // Per-instance settings, rendered on each instance's page.
    #[serde(default)]
    pub instance_fields: Vec<Field>,
    // The plugin shows its own settings window ("settings/open").
    #[serde(default)]
    pub settings_window: bool,
}

fn one() -> u32 {
    1
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Self, String> {
        toml::from_str(text).map_err(|e| e.to_string())
    }

    pub fn command(&self) -> String {
        self.command.clone().unwrap_or_else(|| format!("{}.exe", self.id))
    }

    // Plugin-wide settings with every declared default filled in.
    pub fn defaults(&self) -> Map<String, Value> {
        let mut m = Map::new();
        for f in self.settings.iter().flat_map(|s| &s.fields) {
            f.fill_default(&mut m);
        }
        m
    }

    pub fn instance_defaults(&self) -> Map<String, Value> {
        let mut m = Map::new();
        for f in &self.instance_fields {
            f.fill_default(&mut m);
        }
        m
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InstanceMode {
    // The plugin has no instances (bar chips, background helpers).
    #[default]
    None,
    // Exactly one instance, created by default.
    Single,
    // The user can add more instances.
    Multi,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct InstanceDefault {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub settings: Map<String, Value>,
}

fn yes() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Section {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub fields: Vec<Field>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Field {
    pub key: String,
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub help: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub default: Value,
    #[serde(flatten)]
    pub kind: FieldKind,
}

impl Field {
    // Adds the field's default value(s) to `m` (both keys for an hour range, none for buttons/info).
    pub fn fill_default(&self, m: &mut Map<String, Value>) {
        match &self.kind {
            FieldKind::Button { .. } | FieldKind::Info => {}
            FieldKind::HourRange { end_key, end_default } => {
                m.insert(self.key.clone(), self.default.clone());
                m.insert(end_key.clone(), end_default.clone());
            }
            _ => {
                m.insert(self.key.clone(), self.default.clone());
            }
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FieldKind {
    Toggle,
    Number {
        #[serde(default)]
        min: Option<f64>,
        #[serde(default)]
        max: Option<f64>,
        #[serde(default)]
        step: Option<f64>,
    },
    Text {
        #[serde(default)]
        placeholder: String,
    },
    Url {
        #[serde(default)]
        placeholder: String,
    },
    Choice {
        options: Vec<ChoiceOption>,
    },
    // Two hours of day (0-24): `key` holds the start, `end_key` the end.
    HourRange {
        end_key: String,
        #[serde(default)]
        end_default: Value,
    },
    File {
        // e.g. ["Scripts|*.ps1;*.rdp"]
        #[serde(default)]
        filters: Vec<String>,
        #[serde(default)]
        title: String,
    },
    // An editable table; the value is an array of objects keyed by column.
    List {
        columns: Vec<Column>,
    },
    // Sends "settings/action" with `action`.
    Button {
        action: String,
    },
    // Read-only text (label, plus help).
    Info,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ChoiceOption {
    pub value: Value,
    pub label: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Column {
    pub key: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub kind: ColumnKind,
    #[serde(default)]
    pub filters: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ColumnKind {
    #[default]
    Text,
    File,
}
