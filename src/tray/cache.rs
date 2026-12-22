use super::*;

// Icons are remembered on disk so a restarted Helm still has those whose owner doesn't answer
// "TaskbarCreated" (SYSTEM processes such as NVIDIA's never receive our broadcast).

thread_local! {
    static DIRTY: Cell<bool> = const { Cell::new(false) };
    static SAVED: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
}

fn cache_path() -> Option<PathBuf> {
    Some(crate::config::config_dir()?.join("tray-cache.bin"))
}

pub(super) fn mark_dirty() {
    DIRTY.with(|d| d.set(true));
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    out.extend((s.len() as u32).to_le_bytes());
    out.extend(s.as_bytes());
}

// Writes the icon list when it changed, at most every few seconds (some icons animate).
pub(crate) fn save_cache() {
    if !DIRTY.with(|d| d.get()) || SAVED.with(|s| s.get()).is_some_and(|t| t.elapsed().as_secs() < 3) {
        return;
    }
    DIRTY.with(|d| d.set(false));
    SAVED.with(|s| s.set(Some(std::time::Instant::now())));
    let Some(path) = cache_path() else { return };
    let mut out = Vec::new();
    TRAY.with(|t| {
        for i in t.borrow().iter() {
            out.extend((i.hwnd as i64).to_le_bytes());
            out.extend(i.uid.to_le_bytes());
            out.extend(i.guid);
            out.extend(i.callback.to_le_bytes());
            out.extend(i.version.to_le_bytes());
            out.push(i.hidden as u8);
            put_str(&mut out, &i.tip);
            put_str(&mut out, &i.exe);
            match i.image.to_rgba8() {
                Some(buf) => {
                    out.extend(buf.width().to_le_bytes());
                    out.extend(buf.height().to_le_bytes());
                    out.extend(buf.as_bytes());
                }
                None => out.extend([0u8; 8]),
            }
        }
    });
    let _ = std::fs::write(path, out);
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn str(&mut self) -> Option<String> {
        let n = self.u32()? as usize;
        String::from_utf8(self.take(n)?.to_vec()).ok()
    }
    fn icon(&mut self) -> Option<TrayIcon> {
        let hwnd = i64::from_le_bytes(self.take(8)?.try_into().ok()?) as isize;
        let uid = self.u32()?;
        let guid: [u8; 16] = self.take(16)?.try_into().ok()?;
        let callback = self.u32()?;
        let version = self.u32()?;
        let hidden = self.take(1)?[0] != 0;
        let tip = self.str()?;
        let exe = self.str()?;
        let (w, h) = (self.u32()?, self.u32()?);
        let px = self.take((w as usize).checked_mul(h as usize)?.checked_mul(4)?)?;
        let image = if w == 0 || h == 0 {
            slint::Image::default()
        } else {
            slint::Image::from_rgba8(slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(px, w, h))
        };
        Some(TrayIcon { hwnd, uid, guid, callback, version, hidden, tip, image, exe })
    }
}

// Brings back the remembered icons whose owner window still exists and still belongs to the same app.
pub(super) fn restore_cache() {
    let Some(data) = cache_path().and_then(|p| std::fs::read(p).ok()) else { return };
    let mut r = Reader(&data);
    let mut icons = Vec::new();
    while !r.0.is_empty() {
        let Some(icon) = r.icon() else { break };
        let alive = unsafe { IsWindow(Some(HWND(icon.hwnd as *mut c_void))).as_bool() };
        if alive && owner_exe(icon.hwnd) == icon.exe {
            icons.push(icon);
        }
    }
    TRAY.with(|t| {
        let mut t = t.borrow_mut();
        for icon in icons {
            if !t.iter().any(|i| i.hwnd == icon.hwnd && i.uid == icon.uid) {
                t.push(icon);
            }
        }
    });
}
