// Helm plugin template. To start a new plugin, copy this folder to plugins\<id>, use that <id> as `id` in
// plugin.toml and as the package name in Cargo.toml (the host runs "<id>.exe"), then build it with
// `cargo build --release` (or taskbar\scripts\build-plugins.ps1). Folders starting with "_" are ignored
// by Helm, so this one never runs. See taskbar\docs\plugins.md.
#![windows_subsystem = "windows"]

use helm_plugin_sdk::*;
use std::collections::BTreeMap;

const CHIP: &str = "clicks";
const GREETING: &str = "hello.greeting";

struct Hello {
    host: Host,
    // Running instances and how often each was opened.
    opened: BTreeMap<String, u32>,
    clocked_in: bool,
}

fn count(inst: &InstanceInfo) -> u32 {
    inst.settings.get("count").and_then(Value::as_f64).unwrap_or(0.0) as u32
}

impl Hello {
    // An instance's badge, tooltip, flyout items and context menu.
    fn show(&self, id: &str) {
        let Some(inst) = self.host.instance(id) else { return };
        let greeting = inst.str("greeting").unwrap_or_default().to_string();
        self.host.status(StatusUpdate {
            instance: id.into(),
            unread: count(&inst),
            tooltip: Some(format!("{}: {greeting}", inst.name)),
            ..Default::default()
        });
        self.host.items(ItemsUpdate {
            instance: id.into(),
            items: vec![Item { key: "greeting".into(), from: inst.name.clone(), title: greeting, ..Default::default() }],
            notify: false,
            mark_read: false,
            panel: false,
            panel_width: None,
        });
        let clear = MenuItem { id: "clear".into(), label: "Clear the badge".into(), enabled: count(&inst) > 0 };
        self.host.menu(&format!("instance:{id}"), vec![clear]);
    }

    // The bar chip: how often instances were opened (green while clocked in), one flyout row each.
    fn chip(&self) {
        let config = self.host.config();
        if !config.get("chip").and_then(Value::as_bool).unwrap_or(true) || self.opened.is_empty() {
            self.host.remove_chip(CHIP);
            return;
        }
        let label = config.get("label").and_then(Value::as_str).unwrap_or("Hello").to_string();
        let total: u32 = self.opened.values().sum();
        let rows = self
            .opened
            .iter()
            .map(|(id, n)| ChipRow {
                key: id.clone(),
                title: self.host.instance(id).map_or_else(|| id.clone(), |i| i.name),
                status: format!("opened {n} times"),
                state: 2,
                action_label: "Reset".into(),
                ..Default::default()
            })
            .collect();
        self.host.chip(Chip {
            id: CHIP.into(),
            segments: vec![
                Segment { text: label, bold: true, ..Default::default() },
                Segment { text: format!(" {total}"), color: self.clocked_in.then_some(0x3ecf6e), ..Default::default() },
            ],
            tooltip: Some("Times the Hello instances were opened".into()),
            rows,
            group: None,
        });
    }
}

impl Plugin for Hello {
    fn subscriptions(&self) -> Vec<String> {
        vec![topics::CLOCK_IN.into(), topics::CLOCK_OUT.into()]
    }

    // Other plugins can call `host.invoke("hello.greeting", "<instance id>", ...)`.
    fn commands(&self) -> Vec<String> {
        vec![GREETING.into()]
    }

    fn instance_start(&mut self, p: InstanceStart) {
        self.opened.entry(p.instance.id.clone()).or_default();
        self.show(&p.instance.id);
        self.chip();
    }

    fn instance_stop(&mut self, id: &str) {
        self.opened.remove(id);
        self.chip();
    }

    // The user clicked the instance's bar button (or one of its items, with `target`).
    fn open(&mut self, p: OpenParams) {
        *self.opened.entry(p.instance).or_default() += 1;
        self.chip();
    }

    fn item_action(&mut self, a: ItemAction) {
        if a.action == ItemActionKind::Open {
            self.host.info(&format!("{}: {} clicked", a.instance, a.key));
        }
    }

    fn menu_run(&mut self, m: MenuRun) {
        if let Some(id) = m.target.strip_prefix("instance:")
            && m.id == "clear"
        {
            self.host.set_config(Some(id), "count", 0);
            self.show(id);
        }
    }

    fn chip_action(&mut self, a: ChipAction) {
        if a.action == "button"
            && let Some(n) = a.row.and_then(|r| self.opened.get_mut(&r))
        {
            *n = 0;
            self.chip();
        }
    }

    fn settings_action(&mut self, a: SettingsAction) {
        if a.action == "reset" {
            self.opened.values_mut().for_each(|n| *n = 0);
            self.chip();
        }
    }

    // The user changed a setting in Helm (the SDK already updated `host.config()` and `host.instance()`).
    fn config_changed(&mut self, _: &ConfigChanged) {
        let ids: Vec<String> = self.opened.keys().cloned().collect();
        for id in ids {
            self.show(&id);
        }
        self.chip();
    }

    fn event(&mut self, e: EventParams) {
        self.clocked_in = e.topic == topics::CLOCK_IN;
        self.chip();
    }

    fn command(&mut self, c: CommandInvoke, reply: Reply) {
        if c.command != GREETING {
            reply.err(RpcError::new(METHOD_NOT_FOUND, format!("unknown command {}", c.command)));
            return;
        }
        let id = c.args.as_str().unwrap_or_default();
        match self.host.instance(id) {
            Some(i) => reply.ok(i.str("greeting").unwrap_or_default()),
            None => reply.err(RpcError::new(INVALID_PARAMS, format!("no instance {id:?}"))),
        }
    }
}

fn main() {
    helm_plugin_sdk::run(|host, init| Hello { host, opened: BTreeMap::new(), clocked_in: init.schedule.clocked_in })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_matches_the_package() {
        let m = Manifest::parse(include_str!("../plugin.toml")).unwrap();
        assert_eq!(m.command(), format!("{}.exe", env!("CARGO_BIN_NAME")));
        assert_eq!(m.instance_defaults()["count"], json!(0));
    }
}
