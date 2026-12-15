use super::*;

// Settings pages searchable from the launcher: (title, ms-settings URI).
const SETTINGS_PAGES: &[(&str, &str)] = &[
    ("Add or remove programs", "ms-settings:appsfeatures"),
    ("Installed apps", "ms-settings:appsfeatures"),
    ("Default apps", "ms-settings:defaultapps"),
    ("Startup apps", "ms-settings:startupapps"),
    ("Optional features", "ms-settings:optionalfeatures"),
    ("Wi-Fi settings", "ms-settings:network-wifi"),
    ("Network and internet", "ms-settings:network"),
    ("Bluetooth and devices", "ms-settings:bluetooth"),
    ("Display settings", "ms-settings:display"),
    ("Sound settings", "ms-settings:sound"),
    ("Notifications settings", "ms-settings:notifications"),
    ("Power and battery", "ms-settings:powersleep"),
    ("Storage settings", "ms-settings:storagesense"),
    ("Personalization", "ms-settings:personalization"),
    ("Background and wallpaper", "ms-settings:personalization-background"),
    ("Colors and dark mode", "ms-settings:colors"),
    ("Taskbar settings", "ms-settings:taskbar"),
    ("Date and time", "ms-settings:dateandtime"),
    ("Language and region", "ms-settings:regionlanguage"),
    ("Keyboard settings", "ms-settings:typing"),
    ("Mouse settings", "ms-settings:mousetouchpad"),
    ("Privacy and security", "ms-settings:privacy"),
    ("Windows Update", "ms-settings:windowsupdate"),
    ("Accounts", "ms-settings:yourinfo"),
    ("Sign-in options", "ms-settings:signinoptions"),
    ("About this PC", "ms-settings:about"),
    ("Printers and scanners", "ms-settings:printers"),
    ("Accessibility", "ms-settings:easeofaccess"),
    ("Windows Security", "windowsdefender:"),
];

// Enumerates every app Windows lists in the Start menu (the AppsFolder).
pub(crate) fn build_index() {
    let mut apps: Vec<App> = Vec::new();
    unsafe {
        let Ok(folder) = SHGetKnownFolderItem::<IShellItem>(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None) else {
            return;
        };
        let Ok(list) = folder.BindToHandler::<_, IEnumShellItems>(None::<&IBindCtx>, &BHID_EnumItems) else {
            return;
        };
        loop {
            let mut batch: [Option<IShellItem>; 16] = Default::default();
            let mut got = 0u32;
            let _ = list.Next(&mut batch, Some(&mut got));
            if got == 0 {
                break;
            }
            for item in batch.into_iter().flatten() {
                let Ok(name) = item.GetDisplayName(SIGDN_NORMALDISPLAY).map(take_string) else { continue };
                let Ok(id) = item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING).map(take_string) else { continue };
                if name.is_empty() || id.is_empty() {
                    continue;
                }
                apps.push(App { name_lc: name.to_lowercase(), name, id, item });
            }
        }
    }
    // Settings pages borrow the Settings app's icon.
    if let Some(icon_src) = apps.iter().find(|a| a.name_lc == "settings").map(|a| a.item.clone()) {
        for (name, uri) in SETTINGS_PAGES {
            apps.push(App { name_lc: name.to_lowercase(), name: name.to_string(), id: uri.to_string(), item: icon_src.clone() });
        }
    }
    // Apps pinned by exe path that Windows doesn't list in the Start menu.
    for pin in load_start_pins() {
        if !apps.iter().any(|a| a.id == pin)
            && let Some(app) = path_app(&pin)
        {
            apps.push(app);
        }
    }
    apps.sort_by(|a, b| a.name_lc.cmp(&b.name_lc));
    apps.dedup_by(|a, b| a.id == b.id);
    INDEX.with(|i| {
        let mut i = i.borrow_mut();
        i.apps = apps;
        i.built = Some(Instant::now());
    });
}

pub(super) fn index_stale() -> bool {
    INDEX.with(|i| i.borrow().built.is_none_or(|t| t.elapsed() > REINDEX_AFTER))
}

pub(super) fn path_app(path: &str) -> Option<App> {
    if !std::path::Path::new(path).is_file() {
        return None;
    }
    let wide = to_wide(path);
    let item: IShellItem = unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None::<&IBindCtx>) }.ok()?;
    let name = file_stem(path);
    Some(App { name_lc: name.to_lowercase(), name, id: path.to_string(), item })
}

pub(super) fn ensure_index() {
    if index_stale() {
        build_index();
    }
}

// Loads the app's icon from the shell as straight-alpha RGBA. Some packaged apps return a blank
// tile for icon-only requests, so retry with a plain thumbnail request.
pub(super) unsafe fn shell_image(item: &IShellItem) -> Option<slint::Image> {
    unsafe {
        shell_image_with(item, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK)
            .or_else(|| shell_image_with(item, SIIGBF_BIGGERSIZEOK))
    }
}

pub(super) unsafe fn shell_image_with(item: &IShellItem, flags: SIIGBF) -> Option<slint::Image> {
    unsafe {
        let factory: IShellItemImageFactory = item.cast().ok()?;
        let bmp = factory.GetImage(SIZE { cx: ICON_PX, cy: ICON_PX }, flags).ok()?;
        let mut bm = BITMAP::default();
        if GetObjectW(bmp.into(), size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut c_void)) == 0 {
            let _ = DeleteObject(bmp.into());
            return None;
        }
        let (w, h) = (bm.bmWidth, bm.bmHeight);
        let px = bitmap_bgra(bmp, w, h);
        let _ = DeleteObject(bmp.into());
        if px.iter().all(|&b| b == 0) {
            return None;
        }
        let has_alpha = px.as_chunks::<4>().0.iter().any(|p| p[3] != 0);
        let mut buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(w as u32, h as u32);
        for (out, p) in buf.make_mut_slice().iter_mut().zip(px.as_chunks::<4>().0) {
            let a = if has_alpha { p[3] } else { 255 };
            // The shell hands back premultiplied alpha.
            let un = |c: u8| if a == 0 || a == 255 { c } else { ((c as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8 };
            *out = slint::Rgba8Pixel { r: un(p[2]), g: un(p[1]), b: un(p[0]), a };
        }
        Some(slint::Image::from_rgba8(buf))
    }
}

pub(super) fn icon_of(index: &mut Index, i: usize) -> slint::Image {
    let id = index.apps[i].id.clone();
    if let Some(img) = index.icons.get(&id) {
        return img.clone();
    }
    let img = unsafe { shell_image(&index.apps[i].item) }.unwrap_or_default();
    index.icons.insert(id, img.clone());
    img
}

pub(super) fn item_for(index: &mut Index, i: usize, pins: &[String]) -> StartItem {
    StartItem {
        name: index.apps[i].name.as_str().into(),
        icon: icon_of(index, i),
        id: index.apps[i].id.as_str().into(),
        pinned: pins.contains(&index.apps[i].id),
    }
}

// Higher is better; None means no match.
pub(super) fn score(name: &str, q: &str) -> Option<i32> {
    if name.starts_with(q) {
        return Some(1000 - name.len() as i32);
    }
    if name.contains(&format!(" {q}")) {
        return Some(800 - name.len() as i32);
    }
    if let Some(pos) = name.find(q) {
        return Some(600 - pos as i32);
    }
    let mut it = name.chars();
    let mut gaps = 0;
    for c in q.chars() {
        let mut skipped = 0;
        loop {
            match it.next() {
                Some(x) if x == c => break,
                Some(_) => skipped += 1,
                None => return None,
            }
        }
        gaps += skipped;
    }
    Some(300 - gaps)
}

