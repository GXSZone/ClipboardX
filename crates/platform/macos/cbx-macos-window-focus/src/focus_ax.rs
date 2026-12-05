//! macOS `NSWorkspace` frontmost application tracking (PID + bundle identifier),
//! focus restoration with bundle-id fallback, running desktop app enumeration, and
//! Accessibility (`AXUIElement`) focused window title & text-caret screen bounds.

use std::collections::{BTreeSet, HashMap};
use std::ffi::{CStr, c_char, c_void};
use std::ptr::null_mut;
use std::sync::Mutex;

use cbx_model::{ForegroundWindowToken, PhysicalRect, PlatformError};
use cbx_plat_window_focus::ActiveWindowInfo;

use crate::objc::{
    AXIsProcessTrusted, AXUIElementCopyAttributeValue, AXUIElementCopyParameterizedAttributeValue,
    AXUIElementCreateApplication, AXUIElementCreateSystemWide, AXValueGetValue, AutoreleasePool,
    CFGetTypeID, CFStringGetCString, CFStringGetLength, CFStringGetTypeID, CfGuard, CgRect,
    K_AX_VALUE_TYPE_CGRECT, K_CF_STRING_ENCODING_UTF8, NS_APPLICATION_ACTIVATE_IGNORING_OTHER_APPS,
    NS_APPLICATION_ACTIVATION_POLICY_REGULAR, cf_str, cls, msg_bool1_usize, msg_f64_0, msg_i32_0,
    msg_isize0, msg_ptr0, msg_ptr1_i32, msg_ptr1_ptr, msg_ptr1_usize, msg_rect0, msg_usize0,
    nsstring_from_str, nsstring_to_rust, sel, shared_workspace,
};

/// Captures frontmost application PID and bundle identifier from `NSWorkspace`.
pub(crate) fn frontmost_app_identity() -> Option<(i32, Option<String>)> {
    let _pool = AutoreleasePool::new();
    // SAFETY: Queries `[NSWorkspace sharedWorkspace].frontmostApplication` metadata.
    let (pid, bundle_id) = unsafe {
        let ws = shared_workspace();
        let app = msg_ptr0(ws, sel(c"frontmostApplication"));
        if app.is_null() {
            return None;
        }
        let pid = msg_i32_0(app, sel(c"processIdentifier"));
        let bundle_id = nsstring_to_rust(msg_ptr0(app, sel(c"bundleIdentifier")));
        (pid, bundle_id)
    };
    if pid > 0 {
        Some((pid, bundle_id))
    } else {
        None
    }
}

fn copy_focused_ax_window(pid: i32) -> Option<CfGuard> {
    // SAFETY: `AXIsProcessTrusted` is a lock-free macOS Accessibility trust check.
    if pid <= 0 || !unsafe { AXIsProcessTrusted() } {
        return None;
    }
    let attr_focused_window = cf_str("AXFocusedWindow")?;
    // SAFETY: Creates owned `AXUIElementRef` and wraps both handles in `CfGuard`.
    unsafe {
        let app_ax = AXUIElementCreateApplication(pid);
        let app_guard = CfGuard::from_owned(app_ax.cast())?;
        let mut win_raw: *mut c_void = null_mut();
        if AXUIElementCopyAttributeValue(
            app_guard.as_ptr().cast_mut(),
            attr_focused_window.as_ptr(),
            &mut win_raw,
        ) != 0
        {
            return None;
        }
        CfGuard::from_owned(win_raw.cast())
    }
}

fn cfstring_to_rust(cf: *const c_void) -> Option<String> {
    if cf.is_null() {
        return None;
    }
    // SAFETY: Verifies `cf` is a `CFString` before copying UTF-8 into a stack buffer.
    unsafe {
        if CFGetTypeID(cf) != CFStringGetTypeID() || CFStringGetLength(cf) <= 0 {
            return None;
        }
        const BUF_LEN: usize = 1024;
        let mut buf = [0u8; BUF_LEN];
        if !CFStringGetCString(
            cf,
            buf.as_mut_ptr().cast::<c_char>(),
            BUF_LEN as isize,
            K_CF_STRING_ENCODING_UTF8,
        ) {
            return None;
        }
        let s = CStr::from_ptr(buf.as_ptr().cast::<c_char>())
            .to_string_lossy()
            .trim()
            .to_owned();
        if s.is_empty() { None } else { Some(s) }
    }
}

fn query_focused_window_title(pid: i32) -> Option<String> {
    let win_guard = copy_focused_ax_window(pid)?;
    let attr_title = cf_str("AXTitle")?;
    // SAFETY: Queries owned `AXTitle` attribute and immediately releases it via `CfGuard`.
    unsafe {
        let mut title_raw: *mut c_void = null_mut();
        if AXUIElementCopyAttributeValue(
            win_guard.as_ptr().cast_mut(),
            attr_title.as_ptr(),
            &mut title_raw,
        ) != 0
        {
            return None;
        }
        let title_guard = CfGuard::from_owned(title_raw.cast())?;
        cfstring_to_rust(title_guard.as_ptr())
    }
}

pub(crate) fn query_active_window_info() -> ActiveWindowInfo {
    let _pool = AutoreleasePool::new();
    // SAFETY: Reads `frontmostApplication` metadata from `NSWorkspace`.
    let (app_name, pid) = unsafe {
        let ws = shared_workspace();
        let app = msg_ptr0(ws, sel(c"frontmostApplication"));
        if app.is_null() {
            return ActiveWindowInfo::default();
        }
        let app_name = nsstring_to_rust(msg_ptr0(app, sel(c"localizedName")));
        let pid = msg_i32_0(app, sel(c"processIdentifier"));
        (app_name, pid)
    };
    let window_title = query_focused_window_title(pid);
    ActiveWindowInfo {
        app_name,
        window_title,
        process_id: u32::try_from(pid).ok().filter(|&p| p > 0),
    }
}

pub(crate) fn capture_foreground_window(
    bundle_cache: &Mutex<HashMap<i32, String>>,
) -> Option<ForegroundWindowToken> {
    let self_pid = std::process::id() as i32;
    let (pid, bundle_id) = frontmost_app_identity()?;
    if pid == self_pid {
        return None;
    }
    if let Some(bid) = bundle_id
        && let Ok(mut map) = bundle_cache.lock()
    {
        if map.len() > 64 {
            map.clear();
        }
        map.insert(pid, bid);
    }
    Some(ForegroundWindowToken(pid as isize))
}

pub(crate) fn restore_foreground_window(
    token: ForegroundWindowToken,
    bundle_cache: &Mutex<HashMap<i32, String>>,
) -> Result<(), PlatformError> {
    let Ok(pid) = i32::try_from(token.0) else {
        return Ok(());
    };
    if pid <= 0 {
        return Ok(());
    }
    let cached_bundle = bundle_cache
        .lock()
        .ok()
        .and_then(|map| map.get(&pid).cloned());
    let _pool = AutoreleasePool::new();
    // SAFETY: Restores focus by exact PID via `NSRunningApplication`, falling back to cached
    // `bundleIdentifier` when the original PID is no longer addressable.
    unsafe {
        let running_cls = cls(c"NSRunningApplication");
        let app = msg_ptr1_i32(
            running_cls,
            sel(c"runningApplicationWithProcessIdentifier:"),
            pid,
        );
        if !app.is_null()
            && msg_bool1_usize(
                app,
                sel(c"activateWithOptions:"),
                NS_APPLICATION_ACTIVATE_IGNORING_OTHER_APPS,
            )
        {
            return Ok(());
        }
        if let Some(bundle_id) = cached_bundle {
            let ns_bundle = nsstring_from_str(&bundle_id);
            let apps = msg_ptr1_ptr(
                running_cls,
                sel(c"runningApplicationsWithBundleIdentifier:"),
                ns_bundle,
            );
            let count = msg_usize0(apps, sel(c"count"));
            if count > 0 {
                let candidate = msg_ptr1_usize(apps, sel(c"objectAtIndex:"), 0);
                if !candidate.is_null() {
                    let _ = msg_bool1_usize(
                        candidate,
                        sel(c"activateWithOptions:"),
                        NS_APPLICATION_ACTIVATE_IGNORING_OTHER_APPS,
                    );
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn is_foreground_window(token: ForegroundWindowToken) -> bool {
    let Ok(target_pid) = i32::try_from(token.0) else {
        return false;
    };
    if target_pid <= 0 {
        return false;
    }
    frontmost_app_identity().is_some_and(|(pid, _)| pid == target_pid)
}

pub(crate) fn is_own_process_foreground() -> bool {
    let self_pid = std::process::id() as i32;
    frontmost_app_identity().is_some_and(|(pid, _)| pid == self_pid)
}

pub(crate) fn list_running_desktop_apps() -> Vec<String> {
    let _pool = AutoreleasePool::new();
    let mut names = BTreeSet::new();
    // SAFETY: Enumerates regular desktop apps from `[NSWorkspace sharedWorkspace].runningApplications`.
    unsafe {
        let ws = shared_workspace();
        let apps = msg_ptr0(ws, sel(c"runningApplications"));
        let count = msg_usize0(apps, sel(c"count"));
        let obj_at = sel(c"objectAtIndex:");
        let policy_sel = sel(c"activationPolicy");
        let name_sel = sel(c"localizedName");
        for i in 0..count {
            let app = msg_ptr1_usize(apps, obj_at, i);
            if app.is_null() {
                continue;
            }
            if msg_isize0(app, policy_sel) == NS_APPLICATION_ACTIVATION_POLICY_REGULAR
                && let Some(name) = nsstring_to_rust(msg_ptr0(app, name_sel))
                && !name.eq_ignore_ascii_case("ClipboardX")
            {
                names.insert(name);
            }
        }
    }
    names.into_iter().collect()
}

fn scale_for_top_left_point(pt_x: f64, pt_y: f64) -> f64 {
    let _pool = AutoreleasePool::new();
    // SAFETY: Queries `[NSScreen screens]` to find the `backingScaleFactor` hosting `(pt_x, pt_y)`.
    unsafe {
        let screens = msg_ptr0(cls(c"NSScreen"), sel(c"screens"));
        let count = msg_usize0(screens, sel(c"count"));
        if count == 0 {
            return 1.0;
        }
        let obj_at = sel(c"objectAtIndex:");
        let frame_sel = sel(c"frame");
        let scale_sel = sel(c"backingScaleFactor");
        let first = msg_ptr1_usize(screens, obj_at, 0);
        let primary_h = if !first.is_null() {
            let f = msg_rect0(first, frame_sel);
            if f.size.height > 1.0 {
                f.size.height
            } else {
                1080.0
            }
        } else {
            1080.0
        };
        for i in 0..count {
            let scr = msg_ptr1_usize(screens, obj_at, i);
            if scr.is_null() {
                continue;
            }
            let frame = msg_rect0(scr, frame_sel);
            let top = primary_h - (frame.origin.y + frame.size.height);
            let bottom = primary_h - frame.origin.y;
            let right = frame.origin.x + frame.size.width;
            if pt_x >= frame.origin.x && pt_x < right && pt_y >= top && pt_y < bottom {
                let raw = msg_f64_0(scr, scale_sel);
                return if raw.is_finite() && (0.5..=8.0).contains(&raw) {
                    raw
                } else {
                    1.0
                };
            }
        }
        1.0
    }
}

pub(crate) fn foreground_caret_screen_rect() -> Option<PhysicalRect> {
    // SAFETY: `AXIsProcessTrusted` is a lock-free macOS Accessibility trust check.
    if !unsafe { AXIsProcessTrusted() } {
        return None;
    }
    let attr_focused = cf_str("AXFocusedUIElement")?;
    let attr_range = cf_str("AXSelectedTextRange")?;
    let attr_bounds = cf_str("AXBoundsForRange")?;

    // SAFETY: Queries the focused AX element's caret rect; all CF objects are released by `CfGuard`.
    let rect = unsafe {
        let sys = AXUIElementCreateSystemWide();
        let sys_guard = CfGuard::from_owned(sys.cast())?;

        let mut focused: *mut c_void = null_mut();
        if AXUIElementCopyAttributeValue(
            sys_guard.as_ptr().cast_mut(),
            attr_focused.as_ptr(),
            &mut focused,
        ) != 0
        {
            return None;
        }
        let focused_guard = CfGuard::from_owned(focused.cast())?;

        let mut range_val: *mut c_void = null_mut();
        if AXUIElementCopyAttributeValue(
            focused_guard.as_ptr().cast_mut(),
            attr_range.as_ptr(),
            &mut range_val,
        ) != 0
        {
            return None;
        }
        let range_guard = CfGuard::from_owned(range_val.cast())?;

        let mut bounds_val: *mut c_void = null_mut();
        if AXUIElementCopyParameterizedAttributeValue(
            focused_guard.as_ptr().cast_mut(),
            attr_bounds.as_ptr(),
            range_guard.as_ptr(),
            &mut bounds_val,
        ) != 0
        {
            return None;
        }
        let bounds_guard = CfGuard::from_owned(bounds_val.cast())?;

        let mut rect = CgRect::default();
        if !AXValueGetValue(
            bounds_guard.as_ptr(),
            K_AX_VALUE_TYPE_CGRECT,
            (&mut rect as *mut CgRect).cast(),
        ) {
            return None;
        }
        rect
    };

    if rect.size.height <= 0.0 || rect.size.height > 400.0 || rect.size.width > 200.0 {
        return None;
    }
    let scale = scale_for_top_left_point(
        rect.origin.x + rect.size.width * 0.5,
        rect.origin.y + rect.size.height * 0.5,
    );
    Some(PhysicalRect::new(
        (rect.origin.x * scale).round() as i32,
        (rect.origin.y * scale).round() as i32,
        (rect.size.width.max(1.0) * scale).round().max(1.0) as i32,
        (rect.size.height * scale).round().max(1.0) as i32,
    ))
}
