//! Zero-Metal AppKit `NSVisualEffectView` translucent glass backdrop installed directly beneath
//! the GPUI content view of the main panel window.
//!
//! Uses WindowServer-composited `CABackdropLayer` (`NSVisualEffectBlendingModeBehindWindow`)
//! without an outer clipping host `NSView` or GPU refraction shaders so physical memory overhead
//! stays minimal alongside ClipboardX's 2D software renderer.

use std::ffi::c_void;

use cbx_domain::GlassStyle;

use super::objc::{
    CgPoint, CgRect, CgSize, cls, msg_bool1_ptr, msg_init_with_frame, msg_ptr0, msg_ptr1_ptr,
    msg_ptr1_usize, msg_rect0, msg_usize0, msg_void0, msg_void1_bool, msg_void1_f64,
    msg_void1_isize, msg_void1_ptr, msg_void1_rect, msg_void3_ptr_isize_ptr, rust_to_nsstring, sel,
};

const GLASS_BACKDROP_IDENTIFIER: &str = "cbx.glass-backdrop";
const NS_WINDOW_BELOW: isize = -1;
const NS_VISUAL_EFFECT_BLENDING_BEHIND_WINDOW: isize = 0;
const NS_VISUAL_EFFECT_STATE_ACTIVE: isize = 1;
const NS_VISUAL_EFFECT_MATERIAL_POPOVER: isize = 6;
const NS_VISUAL_EFFECT_MATERIAL_UNDER_WINDOW_BACKGROUND: isize = 21;

pub(crate) const fn visual_effect_material_raw(style: GlassStyle) -> isize {
    match style {
        GlassStyle::Regular => NS_VISUAL_EFFECT_MATERIAL_POPOVER,
        GlassStyle::Clear => NS_VISUAL_EFFECT_MATERIAL_UNDER_WINDOW_BACKGROUND,
    }
}

/// Finds ClipboardX's previously installed `NSVisualEffectView` among `content_view`'s subviews.
///
/// # Safety
/// `content_view` must be a live `NSView` inside an active
/// [`AutoreleasePool`](super::objc::AutoreleasePool) on the main thread.
unsafe fn find_glass_backdrop(content_view: *mut c_void) -> Option<*mut c_void> {
    // SAFETY: Iterates `content_view.subviews` and compares `NSView.identifier` via `isEqualToString:`.
    unsafe {
        let wanted = rust_to_nsstring(GLASS_BACKDROP_IDENTIFIER)?;
        let subviews = msg_ptr0(content_view, sel(c"subviews"));
        if subviews.is_null() {
            return None;
        }
        let count = msg_usize0(subviews, sel(c"count"));
        let obj_at = sel(c"objectAtIndex:");
        let ident_sel = sel(c"identifier");
        let eq_sel = sel(c"isEqualToString:");
        for i in 0..count {
            let sub = msg_ptr1_usize(subviews, obj_at, i);
            let ident = msg_ptr0(sub, ident_sel);
            if !ident.is_null() && msg_bool1_ptr(ident, eq_sel, wanted) {
                return Some(sub);
            }
        }
        None
    }
}

/// Allocates and installs a single `NSVisualEffectView` directly beneath GPUI's rendering view
/// without an intermediate clipping host view.
///
/// # Safety
/// `content_view` must be a live `NSView` and `effect_class` a valid `NSVisualEffectView` class,
/// called on the AppKit main thread inside an active
/// [`AutoreleasePool`](super::objc::AutoreleasePool).
unsafe fn install_glass_backdrop(
    content_view: *mut c_void,
    effect_class: *mut c_void,
    frame: CgRect,
) -> Option<*mut c_void> {
    // SAFETY: Allocates and initializes one `NSVisualEffectView`, configures behind-window active
    // vibrancy with direct layer corner rounding, inserts it below GPUI's view, and balances the
    // owning `alloc` reference with `release`.
    unsafe {
        let glass = msg_init_with_frame(msg_ptr0(effect_class, sel(c"alloc")), frame);
        if glass.is_null() {
            return None;
        }
        if let Some(ident) = rust_to_nsstring(GLASS_BACKDROP_IDENTIFIER) {
            msg_void1_ptr(glass, sel(c"setIdentifier:"), ident);
        }
        msg_void1_isize(
            glass,
            sel(c"setBlendingMode:"),
            NS_VISUAL_EFFECT_BLENDING_BEHIND_WINDOW,
        );
        msg_void1_isize(glass, sel(c"setState:"), NS_VISUAL_EFFECT_STATE_ACTIVE);
        msg_void1_bool(glass, sel(c"setWantsLayer:"), true);
        let layer = msg_ptr0(glass, sel(c"layer"));
        if !layer.is_null() {
            msg_void1_bool(layer, sel(c"setMasksToBounds:"), true);
            let curve_sel = sel(c"setCornerCurve:");
            if msg_bool1_ptr(layer, sel(c"respondsToSelector:"), curve_sel)
                && let Some(continuous) = rust_to_nsstring("continuous")
            {
                msg_void1_ptr(layer, curve_sel, continuous);
            }
        }
        msg_void3_ptr_isize_ptr(
            content_view,
            sel(c"addSubview:positioned:relativeTo:"),
            glass,
            NS_WINDOW_BELOW,
            std::ptr::null_mut(),
        );
        msg_void0(glass, sel(c"release"));
        Some(glass)
    }
}

/// Installs or updates the `NSVisualEffectView` backdrop beneath the GPUI content of `win`.
///
/// `rect` is `(x, y, width, height)` in points measured from the content view's top-left corner.
///
/// # Safety
/// `win` must be a live `NSWindow`, called on the AppKit main thread inside an active
/// [`AutoreleasePool`](super::objc::AutoreleasePool).
pub(crate) unsafe fn apply_glass_backdrop(
    win: *mut c_void,
    style: GlassStyle,
    dark: bool,
    rect: (f64, f64, f64, f64),
    corner_radius: f64,
) -> bool {
    // SAFETY: Resolves the live content view, installs the `NSVisualEffectView` on first use, and
    // updates its frame, corner radius, appearance, and behind-window material; all receivers are
    // null-checked.
    unsafe {
        let effect_class = cls(c"NSVisualEffectView");
        let content_view = msg_ptr0(win, sel(c"contentView"));
        if effect_class.is_null() || content_view.is_null() {
            return false;
        }
        let bounds = msg_rect0(content_view, sel(c"bounds"));
        let (x, y, w, h) = rect;
        let frame = CgRect {
            origin: CgPoint {
                x,
                y: bounds.size.height - y - h,
            },
            size: CgSize {
                width: w.max(0.0),
                height: h.max(0.0),
            },
        };
        let Some(glass) = find_glass_backdrop(content_view)
            .or_else(|| install_glass_backdrop(content_view, effect_class, frame))
        else {
            return false;
        };
        let radius = corner_radius.max(0.0);
        msg_void1_rect(glass, sel(c"setFrame:"), frame);
        let layer = msg_ptr0(glass, sel(c"layer"));
        if !layer.is_null() {
            msg_void1_bool(layer, sel(c"setMasksToBounds:"), true);
            msg_void1_f64(layer, sel(c"setCornerRadius:"), radius);
        }
        let appearance_name = if dark {
            "NSAppearanceNameDarkAqua"
        } else {
            "NSAppearanceNameAqua"
        };
        if let Some(name) = rust_to_nsstring(appearance_name) {
            let appearance = msg_ptr1_ptr(cls(c"NSAppearance"), sel(c"appearanceNamed:"), name);
            msg_void1_ptr(glass, sel(c"setAppearance:"), appearance);
        }
        msg_void1_isize(
            glass,
            sel(c"setBlendingMode:"),
            NS_VISUAL_EFFECT_BLENDING_BEHIND_WINDOW,
        );
        msg_void1_isize(glass, sel(c"setState:"), NS_VISUAL_EFFECT_STATE_ACTIVE);
        msg_void1_isize(
            glass,
            sel(c"setMaterial:"),
            visual_effect_material_raw(style),
        );
        true
    }
}

/// Removes ClipboardX's `NSVisualEffectView` backdrop from `win`, if installed.
///
/// # Safety
/// Same contract as [`apply_glass_backdrop`].
pub(crate) unsafe fn remove_glass_backdrop(win: *mut c_void) {
    // SAFETY: Detaches the tagged backdrop view from the live content view so WindowServer
    // immediately reclaims its `CABackdropLayer` surface; its superview held the only strong ref.
    unsafe {
        let content_view = msg_ptr0(win, sel(c"contentView"));
        if content_view.is_null() {
            return;
        }
        if let Some(view) = find_glass_backdrop(content_view) {
            msg_void0(view, sel(c"removeFromSuperview"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glass_style_maps_to_ns_visual_effect_material_raw_values() {
        assert_eq!(
            visual_effect_material_raw(GlassStyle::Regular),
            NS_VISUAL_EFFECT_MATERIAL_POPOVER
        );
        assert_eq!(
            visual_effect_material_raw(GlassStyle::Clear),
            NS_VISUAL_EFFECT_MATERIAL_UNDER_WINDOW_BACKGROUND
        );
    }
}
