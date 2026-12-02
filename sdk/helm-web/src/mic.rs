// Microphone choice shared by the web plugins that make calls.
use helm_plugin_sdk::{ChoiceOption, Field, FieldKind, json};

const LIST_MICS: &str = r#"$k='HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture'; Get-ChildItem $k | ? { (Get-ItemProperty $_.PSPath).DeviceState -eq 1 } | % { $p=Get-ItemProperty "$($_.PSPath)\Properties"; "$($p.'{a45c254e-df1c-4efd-8020-67d146a850e0},2') ($($p.'{b3f8fa53-0004-438e-9003-51a46e139bfc},6'))" }"#;

// Names of the active capture devices, as the browser labels them.
pub fn microphones() -> Vec<String> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", LIST_MICS])
        .creation_flags(0x0800_0000)
        .output();
    let mut names: Vec<String> = Vec::new();
    if let Ok(o) = out {
        for l in String::from_utf8_lossy(&o.stdout).lines().map(str::trim).filter(|l| !l.is_empty()) {
            if !names.iter().any(|n| n == l) {
                names.push(l.to_string());
            }
        }
    }
    names
}

// The "mic" instance field: a dropdown of the microphones available now.
pub fn mic_field() -> Field {
    let opt = |v: &str, l: &str| ChoiceOption { value: json!(v), label: l.to_string() };
    let mut options = vec![opt("", "System default"), opt("none", "None (no microphone)")];
    options.extend(microphones().iter().map(|n| opt(n, n)));
    Field {
        key: "mic".into(),
        label: "Microphone".into(),
        help: "Applies to new calls.".into(),
        default: json!(""),
        kind: FieldKind::Choice { options },
    }
}
