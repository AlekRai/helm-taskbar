// What running plugins reported: instance status and items, bar chips, menus and popup windows.
use super::*;
use std::time::SystemTime;

pub(crate) struct Live {
    pub(crate) plugin: String,
    pub(crate) status: Option<hp::StatusUpdate>,
    pub(crate) items: Option<hp::ItemsUpdate>,
    pub(crate) menu: Vec<hp::MenuItem>,
    icon: Icon,
}

#[derive(Default)]
struct Icon {
    // The file the plugin named, and its modification time when loaded.
    path: String,
    stamp: Option<SystemTime>,
    // Owned icon (png/ico files); exe icons come from the shared cache instead.
    owned: Option<isize>,
    shared: Option<isize>,
    // Converted images per pixel size.
    images: HashMap<u32, slint::Image>,
    // Reload on next use (the plugin sent the path again: the picture may have changed).
    dirty: bool,
}

impl Icon {
    fn release(&mut self) {
        if let Some(h) = self.owned.take() {
            unsafe {
                let _ = DestroyIcon(HICON(h as *mut c_void));
            }
        }
        self.shared = None;
        self.images.clear();
    }

    fn load(&mut self) {
        let stamp = std::fs::metadata(&self.path).and_then(|m| m.modified()).ok();
        if !self.dirty && stamp == self.stamp && (self.owned.is_some() || self.shared.is_some()) {
            return;
        }
        self.release();
        self.dirty = false;
        self.stamp = stamp;
        let lower = self.path.to_lowercase();
        unsafe {
            if lower.ends_with(".exe") || lower.ends_with(".dll") {
                let h = exe_icon(&self.path);
                self.shared = (!h.0.is_null()).then_some(h.0 as isize);
            } else if lower.ends_with(".ico") {
                let wide = to_wide(&self.path);
                if let Ok(h) = LoadImageW(None, PCWSTR(wide.as_ptr()), IMAGE_ICON, 64, 64, LR_LOADFROMFILE) {
                    self.owned = Some(h.0 as isize);
                }
            } else if let Ok(bytes) = std::fs::read(&self.path)
                && let Ok(h) = CreateIconFromResourceEx(&bytes, true, 0x0003_0000, 0, 0, LR_DEFAULTCOLOR)
            {
                self.owned = Some(h.0 as isize);
            }
        }
    }

    fn image(&mut self, scale: f32) -> Option<slint::Image> {
        if self.path.is_empty() {
            return None;
        }
        self.load();
        if let Some(h) = self.shared {
            return Some(cached_icon_image(HICON(h as *mut c_void), scale));
        }
        let h = self.owned?;
        let px = (load_ui().icon_size.clamp(12, 32) as f32 * scale).round() as u32;
        if let Some(img) = self.images.get(&px) {
            return Some(img.clone());
        }
        let img = unsafe { icon_image(HICON(h as *mut c_void), px) }?;
        self.images.insert(px, img.clone());
        Some(img)
    }
}

impl Drop for Icon {
    fn drop(&mut self) {
        self.release();
    }
}

#[derive(Clone)]
pub(crate) struct ChipEntry {
    pub(crate) plugin: String,
    pub(crate) chip: hp::Chip,
    pub(crate) menu: Vec<hp::MenuItem>,
}

impl ChipEntry {
    // Stable key used for the bar order: "chip:<plugin>/<chip>".
    pub(crate) fn key(&self) -> String {
        format!("chip:{}/{}", self.plugin, self.chip.id)
    }
}

thread_local! {
    static LIVE: RefCell<HashMap<String, Live>> = RefCell::new(HashMap::new());
    static CHIPS: RefCell<Vec<ChipEntry>> = const { RefCell::new(Vec::new()) };
    static PLUGIN_POPUPS: RefCell<Vec<(String, isize)>> = const { RefCell::new(Vec::new()) };
    // Last icon file each instance showed, kept after its plugin stops.
    static LAST_ICON: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
    // Icons loaded from files for stopped instances and plugin manifests, by path.
    static FILE_ICONS: RefCell<HashMap<String, Icon>> = RefCell::new(HashMap::new());
}

fn with_live<R>(plugin: &str, id: &str, f: impl FnOnce(&mut Live) -> R) -> R {
    LIVE.with(|l| {
        let mut l = l.borrow_mut();
        let e = l.entry(id.to_string()).or_insert_with(|| Live {
            plugin: plugin.to_string(),
            status: None,
            items: None,
            menu: Vec::new(),
            icon: Icon::default(),
        });
        e.plugin = plugin.to_string();
        f(e)
    })
}

pub(super) fn set_status(plugin: &str, mut s: hp::StatusUpdate) {
    with_live(plugin, &s.instance.clone(), |e| {
        if let Some(path) = s.icon.take() {
            LAST_ICON.with(|l| l.borrow_mut().insert(s.instance.clone(), path.clone()));
            if path != e.icon.path {
                e.icon.release();
                e.icon.path = path;
            }
            e.icon.dirty = true;
        }
        e.status = Some(s);
    });
}

pub(super) fn set_items(plugin: &str, u: hp::ItemsUpdate) {
    with_live(plugin, &u.instance.clone(), |e| e.items = Some(u));
}

pub(super) fn set_instance_menu(plugin: &str, id: &str, items: Vec<hp::MenuItem>) {
    with_live(plugin, id, |e| e.menu = items);
}

pub(super) fn set_chip(plugin: &str, chip: hp::Chip) {
    CHIPS.with(|c| {
        let mut c = c.borrow_mut();
        match c.iter_mut().find(|e| e.plugin == plugin && e.chip.id == chip.id) {
            Some(e) => e.chip = chip,
            None => c.push(ChipEntry { plugin: plugin.into(), chip, menu: Vec::new() }),
        }
    });
    crate::tasks::CHIP_CHANGED.with(|c| c.set(true));
}

pub(super) fn remove_chip(plugin: &str, id: &str) {
    CHIPS.with(|c| c.borrow_mut().retain(|e| !(e.plugin == plugin && e.chip.id == id)));
    crate::tasks::CHIP_CHANGED.with(|c| c.set(true));
}

pub(super) fn set_chip_menu(plugin: &str, id: &str, items: Vec<hp::MenuItem>) {
    CHIPS.with(|c| {
        if let Some(e) = c.borrow_mut().iter_mut().find(|e| e.plugin == plugin && e.chip.id == id) {
            e.menu = items;
        }
    });
}

pub(super) fn add_popup(plugin: &str, hwnd: i64) {
    PLUGIN_POPUPS.with(|p| {
        let mut p = p.borrow_mut();
        if !p.iter().any(|(_, h)| *h == hwnd as isize) {
            p.push((plugin.into(), hwnd as isize));
        }
    });
}

pub(super) fn remove_popup(plugin: &str, hwnd: i64) {
    PLUGIN_POPUPS.with(|p| p.borrow_mut().retain(|(o, h)| !(o == plugin && *h == hwnd as isize)));
}

// Forgets everything a plugin reported (it exited).
pub(super) fn clear_plugin(plugin: &str) {
    LIVE.with(|l| {
        l.borrow_mut().retain(|_, e| {
            if e.plugin == plugin {
                e.icon.release();
                false
            } else {
                true
            }
        })
    });
    CHIPS.with(|c| c.borrow_mut().retain(|e| e.plugin != plugin));
    PLUGIN_POPUPS.with(|p| p.borrow_mut().retain(|(o, _)| o != plugin));
    crate::tasks::CHIP_CHANGED.with(|c| c.set(true));
}

// Forgets an instance that stopped.
pub(super) fn clear_instance(id: &str) {
    LIVE.with(|l| {
        if let Some(mut e) = l.borrow_mut().remove(id) {
            e.icon.release();
        }
    });
}

pub(crate) fn status(id: &str) -> Option<hp::StatusUpdate> {
    LIVE.with(|l| l.borrow().get(id).and_then(|e| e.status.clone()))
}

pub(crate) fn items(id: &str) -> Option<hp::ItemsUpdate> {
    LIVE.with(|l| l.borrow().get(id).and_then(|e| e.items.clone()))
}

pub(crate) fn instance_menu(id: &str) -> Vec<hp::MenuItem> {
    LIVE.with(|l| l.borrow().get(id).map(|e| e.menu.clone()).unwrap_or_default())
}

pub(crate) fn instance_icon(id: &str, scale: f32) -> Option<slint::Image> {
    LIVE.with(|l| l.borrow_mut().get_mut(id).and_then(|e| e.icon.image(scale)))
}

fn file_icon(path: &str, scale: f32) -> Option<slint::Image> {
    if path.is_empty() || !Path::new(path).exists() {
        return None;
    }
    FILE_ICONS.with(|f| {
        f.borrow_mut()
            .entry(path.to_string())
            .or_insert_with(|| {
                let mut i = Icon::default();
                i.path = path.to_string();
                i
            })
            .image(scale)
    })
}

// The plugin's own icon (manifest `icon`).
pub(crate) fn plugin_icon(plugin: &str, scale: f32) -> Option<slint::Image> {
    file_icon(&icon_path(plugin)?, scale)
}

// An instance's icon: live from its plugin, else the last one it showed, else its plugin's.
pub(crate) fn icon_of(id: &str, plugin: &str, scale: f32) -> Option<slint::Image> {
    instance_icon(id, scale)
        .or_else(|| LAST_ICON.with(|l| l.borrow().get(id).cloned()).and_then(|p| file_icon(&p, scale)))
        .or_else(|| plugin_icon(plugin, scale))
}

pub(crate) fn chips() -> Vec<ChipEntry> {
    CHIPS.with(|c| c.borrow().clone())
}

// Windows of every plugin that are currently on screen and count as Helm popups.
pub(crate) fn popup_rects() -> Vec<RECT> {
    visible_popups(None)
}

pub(crate) fn popup_rects_of(owner: &str) -> Vec<RECT> {
    visible_popups(Some(owner))
}

fn visible_popups(owner: Option<&str>) -> Vec<RECT> {
    PLUGIN_POPUPS.with(|p| {
        p.borrow()
            .iter()
            .filter(|(o, _)| owner.is_none_or(|w| w == o))
            .filter_map(|(_, h)| {
                let hwnd = HWND(*h as *mut c_void);
                let mut r = RECT::default();
                unsafe { (IsWindowVisible(hwnd).as_bool() && GetWindowRect(hwnd, &mut r).is_ok() && r.left > -10000).then_some(r) }
            })
            .collect()
    })
}

pub(crate) fn popup_owners() -> Vec<String> {
    PLUGIN_POPUPS.with(|p| {
        let mut v: Vec<String> = p.borrow().iter().map(|(o, _)| o.clone()).collect();
        v.sort();
        v.dedup();
        v
    })
}
