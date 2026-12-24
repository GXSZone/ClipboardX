//! X11 root-window pixel sampling for the screen color picker: a dedicated cached `Display*`
//! sampler, `XImage` RAII guard and the clipped pixel-grid read.
//!
//! Moved verbatim from `ffi/x11.rs`; behavior is unchanged.

use std::ffi::{c_int, c_uint, c_ulong, c_void};
use std::ptr::null_mut;
use std::sync::Mutex;

use cbx_domain::{RgbColor, ScreenPixelGrid};
use cbx_platform_shared::{compute_root_clipped_grid_region, extract_masked_pixel_rgb};

use super::{
    ALL_PLANES, X11Api, XImage, Z_PIXMAP, close_x11_display, has_display_env, load_x11_api,
    open_x11_display, ulong_to_u64,
};

struct XImageGuard {
    api: &'static X11Api,
    img: *mut XImage,
}

impl Drop for XImageGuard {
    fn drop(&mut self) {
        if !self.img.is_null() {
            // SAFETY: `self.img` is an owned `XImage*` returned by `XGetImage`; frees both the
            // pixel plane and header structure via `XDestroyImage` (or its vtable fallback).
            unsafe {
                if let Some(destroy_fn) = self.api.destroy_image {
                    let _ = destroy_fn(self.img);
                } else if let Some(vtable_destroy) = (*self.img).f.destroy_image {
                    let _ = vtable_destroy(self.img);
                }
            }
            self.img = null_mut();
        }
    }
}

struct X11PixelSampler {
    api: &'static X11Api,
    dpy: *mut c_void,
}

// SAFETY: `X11PixelSampler` is accessed exclusively under `X11_PIXEL_SAMPLER`'s `Mutex`.
unsafe impl Send for X11PixelSampler {}

impl Drop for X11PixelSampler {
    fn drop(&mut self) {
        if !self.dpy.is_null() {
            // SAFETY: Closes the dedicated X11 `Display*` connection opened by `open_x11_display`.
            unsafe {
                close_x11_display(self.api, self.dpy);
            }
            self.dpy = null_mut();
        }
    }
}

static X11_PIXEL_SAMPLER: Mutex<Option<X11PixelSampler>> = Mutex::new(None);

fn with_pixel_sampler<R>(f: impl FnOnce(&mut X11PixelSampler) -> R) -> Option<R> {
    if !has_display_env() {
        return None;
    }
    let api = load_x11_api()?;
    let mut guard = X11_PIXEL_SAMPLER.lock().ok()?;
    if guard.is_none() {
        let dpy = open_x11_display(api);
        if dpy.is_null() {
            return None;
        }
        *guard = Some(X11PixelSampler { api, dpy });
    }
    guard.as_mut().map(f)
}

impl X11PixelSampler {
    fn root_dimensions(&self, root: c_ulong) -> Option<(i32, i32)> {
        let mut geom_root: c_ulong = 0;
        let mut x: c_int = 0;
        let mut y: c_int = 0;
        let mut w: c_uint = 0;
        let mut h: c_uint = 0;
        let mut border: c_uint = 0;
        let mut depth: c_uint = 0;
        // SAFETY: Queries current geometry of `root` on `self.dpy`.
        let ok = unsafe {
            (self.api.get_geometry)(
                self.dpy,
                root,
                &mut geom_root,
                &mut x,
                &mut y,
                &mut w,
                &mut h,
                &mut border,
                &mut depth,
            )
        };
        if ok != 0
            && let (Ok(rw), Ok(rh)) = (i32::try_from(w), i32::try_from(h))
            && rw > 0
            && rh > 0
        {
            return Some((rw, rh));
        }
        // SAFETY: Falls back to default X11 screen dimensions when `XGetGeometry` fails.
        let (dw, dh) = unsafe {
            let scr = (self.api.default_screen)(self.dpy);
            (
                (self.api.display_width)(self.dpy, scr),
                (self.api.display_height)(self.dpy, scr),
            )
        };
        if dw > 0 && dh > 0 {
            Some((dw, dh))
        } else {
            None
        }
    }
}

/// Returns `true` when an X11 display connection and `XGetImage` are genuinely available
/// (returning `false` in pure-Wayland sessions without an X11 display connection).
pub(crate) fn supports_x11_screen_color_picker() -> bool {
    with_pixel_sampler(|sampler| sampler.api.get_image.is_some()).unwrap_or(false)
}

/// Samples a `(2 * radius + 1)^2` pixel grid around `(center_x, center_y)` from the X11 root
/// window, clipping against `(0, 0, root_w, root_h)` first to prevent `BadMatch` XErrors and
/// filling out-of-bounds edge pixels with black (`#000000`).
pub(crate) fn sample_x11_root_pixel_grid(
    center_x: i32,
    center_y: i32,
    radius: u32,
) -> Option<ScreenPixelGrid> {
    with_pixel_sampler(|sampler| {
        let get_image = sampler.api.get_image?;
        // SAFETY: Queries the default root window XID on `sampler.dpy`.
        let root = unsafe { (sampler.api.default_root_window)(sampler.dpy) };
        let (root_w, root_h) = sampler.root_dimensions(root)?;
        let region = compute_root_clipped_grid_region(center_x, center_y, radius, root_w, root_h)?;

        let side = region.side_len as usize;
        let mut pixels = vec![RgbColor::new(0, 0, 0); side.checked_mul(side)?];

        if let Some((src_x, src_y, sub_w, sub_h)) = region.root_subrect {
            // SAFETY: `(src_x, src_y, sub_w, sub_h)` has been clipped strictly within
            // `[0, root_w) x [0, root_h)`; `XImageGuard` frees the returned `XImage*` on exit.
            let raw_img = unsafe {
                get_image(
                    sampler.dpy,
                    root,
                    src_x,
                    src_y,
                    sub_w,
                    sub_h,
                    ALL_PLANES,
                    Z_PIXMAP,
                )
            };
            if raw_img.is_null() {
                return None;
            }
            let guard = XImageGuard {
                api: sampler.api,
                img: raw_img,
            };

            // SAFETY: `guard.img` is non-null and remains valid until `guard` drops at block end.
            let (actual_w, actual_h, rm, gm, bm, vtable_get_pixel) = unsafe {
                let img_ref = &*guard.img;
                let w = u32::try_from(img_ref.width).ok()?.min(sub_w);
                let h = u32::try_from(img_ref.height).ok()?.min(sub_h);
                (
                    w,
                    h,
                    ulong_to_u64(img_ref.red_mask),
                    ulong_to_u64(img_ref.green_mask),
                    ulong_to_u64(img_ref.blue_mask),
                    img_ref.f.get_pixel,
                )
            };
            let pixel_fn = sampler.api.get_pixel.or(vtable_get_pixel)?;

            for row in 0..actual_h {
                for col in 0..actual_w {
                    // SAFETY: `col < actual_w` and `row < actual_h` stay within `guard.img` dimensions.
                    let raw_px = unsafe { pixel_fn(guard.img, col as c_int, row as c_int) };
                    let color = extract_masked_pixel_rgb(ulong_to_u64(raw_px), rm, gm, bm);
                    let dst_row = (region.dst_offset.1 + row) as usize;
                    let dst_col = (region.dst_offset.0 + col) as usize;
                    if let Some(slot) = pixels.get_mut(dst_row * side + dst_col) {
                        *slot = color;
                    }
                }
            }
        }

        ScreenPixelGrid::new(center_x, center_y, region.radius, pixels)
    })
    .flatten()
}
