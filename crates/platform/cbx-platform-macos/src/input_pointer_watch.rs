//! Desktop-wide pointer button presses and releases through `NSEvent` monitors: a global monitor
//! for events sent to other applications (no Accessibility permission needed for mouse events)
//! and a local monitor for events sent to this application's own windows. Both run on the main
//! thread and exist only while a sink is set.

use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use cbx_platform_shared::{
    PointerButton, PointerButtonEvent, PointerButtonSink, PointerMotionSink,
};

use crate::ffi::appkit;
use crate::ffi::objc::{
    self, AutoreleasePool, cls, msg_isize0, msg_ptr2_usize_ptr, msg_usize0, sel,
};

static SINK: Mutex<Option<PointerButtonSink>> = Mutex::new(None);
/// `(global, local)` monitor tokens returned by `NSEvent`, while installed.
static MONITORS: Mutex<Option<(usize, usize)>> = Mutex::new(None);
/// Leaked block literals: `(global handler, local handler)`.
static BLOCKS: OnceLock<(usize, usize)> = OnceLock::new();

static MOTION_SINK: Mutex<Option<PointerMotionSink>> = Mutex::new(None);
static MOTION_MONITORS: Mutex<Option<(usize, usize)>> = Mutex::new(None);
static MOTION_BLOCKS: OnceLock<(usize, usize)> = OnceLock::new();

const NS_LEFT_MOUSE_DOWN: usize = 1;
const NS_LEFT_MOUSE_UP: usize = 2;
const NS_RIGHT_MOUSE_DOWN: usize = 3;
const NS_RIGHT_MOUSE_UP: usize = 4;
const NS_MOUSE_MOVED: usize = 5;
const NS_LEFT_MOUSE_DRAGGED: usize = 6;
const NS_RIGHT_MOUSE_DRAGGED: usize = 7;
const NS_OTHER_MOUSE_DOWN: usize = 25;
const NS_OTHER_MOUSE_UP: usize = 26;
const NS_OTHER_MOUSE_DRAGGED: usize = 27;
const BUTTON_EVENT_MASK: usize = (1 << NS_LEFT_MOUSE_DOWN)
    | (1 << NS_LEFT_MOUSE_UP)
    | (1 << NS_RIGHT_MOUSE_DOWN)
    | (1 << NS_RIGHT_MOUSE_UP)
    | (1 << NS_OTHER_MOUSE_DOWN)
    | (1 << NS_OTHER_MOUSE_UP);
const MOTION_EVENT_MASK: usize = (1 << NS_MOUSE_MOVED)
    | (1 << NS_LEFT_MOUSE_DRAGGED)
    | (1 << NS_RIGHT_MOUSE_DRAGGED)
    | (1 << NS_OTHER_MOUSE_DRAGGED);
/// `BLOCK_IS_GLOBAL`: the literal is static data, so `Block_copy` returns it unchanged.
const BLOCK_IS_GLOBAL: i32 = 1 << 28;

#[repr(C)]
struct BlockDescriptor {
    reserved: usize,
    size: usize,
}

#[repr(C)]
struct BlockLiteral {
    isa: *const c_void,
    flags: i32,
    reserved: i32,
    invoke: *const c_void,
    descriptor: *const BlockDescriptor,
}

static DESCRIPTOR: BlockDescriptor = BlockDescriptor {
    reserved: 0,
    size: size_of::<BlockLiteral>(),
};

unsafe extern "C" {
    /// libclosure's class for static (global) blocks, always linked through libSystem.
    static _NSConcreteGlobalBlock: c_void;
}

/// Button and press state for an `NSEvent` type and button number; `None` for other events.
pub(super) const fn classify_event(
    event_type: usize,
    button_number: isize,
) -> Option<(PointerButton, bool)> {
    let pressed = matches!(
        event_type,
        NS_LEFT_MOUSE_DOWN | NS_RIGHT_MOUSE_DOWN | NS_OTHER_MOUSE_DOWN
    );
    match event_type {
        NS_LEFT_MOUSE_DOWN | NS_LEFT_MOUSE_UP => Some((PointerButton::Left, pressed)),
        NS_RIGHT_MOUSE_DOWN | NS_RIGHT_MOUSE_UP => Some((PointerButton::Right, pressed)),
        NS_OTHER_MOUSE_DOWN | NS_OTHER_MOUSE_UP => match button_number {
            2 => Some((PointerButton::Middle, pressed)),
            3 => Some((PointerButton::Back, pressed)),
            4 => Some((PointerButton::Forward, pressed)),
            _ => None,
        },
        _ => None,
    }
}

fn report(event: *mut c_void, over_own_window: bool) {
    if event.is_null() {
        return;
    }
    let Some(sink) = SINK.lock().ok().and_then(|slot| slot.clone()) else {
        return;
    };
    let _pool = AutoreleasePool::new();
    // SAFETY: `event` is the live `NSEvent*` passed to the monitor handler.
    let (event_type, button_number) = unsafe {
        (
            msg_usize0(event, sel(c"type")),
            msg_isize0(event, sel(c"buttonNumber")),
        )
    };
    let Some((button, pressed)) = classify_event(event_type, button_number) else {
        return;
    };
    let (primary_h, space) = appkit::snapshot_display_space();
    // SAFETY: Read-only class property in global bottom-left Cocoa coordinates.
    let loc = unsafe { objc::msg_point0(cls(c"NSEvent"), sel(c"mouseLocation")) };
    let (pt_x, pt_y) = (loc.x, primary_h - loc.y);
    let position = space
        .point_pts_to_phys(pt_x, pt_y)
        .unwrap_or((pt_x.round() as i32, pt_y.round() as i32));
    sink(PointerButtonEvent {
        occurred_at: Instant::now(),
        button,
        pressed,
        position,
        over_own_window,
    });
}

extern "C" fn global_handler(_block: *mut c_void, event: *mut c_void) {
    report(event, false);
}

extern "C" fn local_handler(_block: *mut c_void, event: *mut c_void) -> *mut c_void {
    report(event, true);
    // A local monitor must hand the event back for normal delivery.
    event
}

fn leak_block(invoke: *const c_void) -> usize {
    let literal = Box::new(BlockLiteral {
        isa: &raw const _NSConcreteGlobalBlock,
        flags: BLOCK_IS_GLOBAL,
        reserved: 0,
        invoke,
        descriptor: &raw const DESCRIPTOR,
    });
    Box::into_raw(literal) as usize
}

/// Installs, replaces or removes the pointer-button sink; the monitors live exactly as long.
/// Must be called on the main thread.
pub(super) fn watch(sink: Option<PointerButtonSink>) -> bool {
    let start = sink.is_some();
    if let Ok(mut slot) = SINK.lock() {
        *slot = sink;
    }
    let Ok(mut monitors) = MONITORS.lock() else {
        return false;
    };
    let _pool = AutoreleasePool::new();
    if !start {
        if let Some((global, local)) = monitors.take() {
            // SAFETY: Both tokens came from `addGlobal/LocalMonitorForEventsMatchingMask:handler:`
            // and were retained at installation.
            unsafe {
                for token in [global, local] {
                    let token = token as *mut c_void;
                    objc::msg_void1_ptr(cls(c"NSEvent"), sel(c"removeMonitor:"), token);
                    objc::msg_void0(token, sel(c"release"));
                }
            }
        }
        return true;
    }
    if monitors.is_some() {
        return true;
    }
    let &(global_block, local_block) = BLOCKS.get_or_init(|| {
        (
            leak_block(global_handler as *const c_void),
            leak_block(local_handler as *const c_void),
        )
    });
    // SAFETY: Registers both monitors with static global blocks that outlive them.
    let (global, local) = unsafe {
        (
            msg_ptr2_usize_ptr(
                cls(c"NSEvent"),
                sel(c"addGlobalMonitorForEventsMatchingMask:handler:"),
                BUTTON_EVENT_MASK,
                global_block as *mut c_void,
            ),
            msg_ptr2_usize_ptr(
                cls(c"NSEvent"),
                sel(c"addLocalMonitorForEventsMatchingMask:handler:"),
                BUTTON_EVENT_MASK,
                local_block as *mut c_void,
            ),
        )
    };
    if global.is_null() || local.is_null() {
        // SAFETY: Remove whichever monitor succeeded so partial installation never leaks a live
        // global/local event monitor.
        unsafe {
            if !global.is_null() {
                objc::msg_void1_ptr(cls(c"NSEvent"), sel(c"removeMonitor:"), global);
            }
            if !local.is_null() {
                objc::msg_void1_ptr(cls(c"NSEvent"), sel(c"removeMonitor:"), local);
            }
        }
        if let Ok(mut slot) = SINK.lock() {
            *slot = None;
        }
        return false;
    }
    // Monitor tokens are autoreleased; keep them until removal.
    // SAFETY: Retains the two live monitor objects.
    unsafe {
        let _ = objc::msg_ptr0(global, sel(c"retain"));
        let _ = objc::msg_ptr0(local, sel(c"retain"));
    }
    *monitors = Some((global as usize, local as usize));
    true
}

fn report_motion() {
    let Some(sink) = MOTION_SINK.lock().ok().and_then(|slot| slot.clone()) else {
        return;
    };
    let _pool = AutoreleasePool::new();
    let (primary_h, space) = appkit::snapshot_display_space();
    // SAFETY: Read-only class property in global bottom-left Cocoa coordinates.
    let loc = unsafe { objc::msg_point0(cls(c"NSEvent"), sel(c"mouseLocation")) };
    let (pt_x, pt_y) = (loc.x, primary_h - loc.y);
    let position = space
        .point_pts_to_phys(pt_x, pt_y)
        .unwrap_or((pt_x.round() as i32, pt_y.round() as i32));
    sink(position);
}

extern "C" fn motion_global_handler(_block: *mut c_void, _event: *mut c_void) {
    report_motion();
}

extern "C" fn motion_local_handler(_block: *mut c_void, event: *mut c_void) -> *mut c_void {
    report_motion();
    event
}

/// Installs, replaces or removes the on-demand pointer-motion sink.
pub(super) fn watch_motion(sink: Option<PointerMotionSink>) -> bool {
    let start = sink.is_some();
    if let Ok(mut slot) = MOTION_SINK.lock() {
        *slot = sink;
    }
    let Ok(mut monitors) = MOTION_MONITORS.lock() else {
        return false;
    };
    let _pool = AutoreleasePool::new();
    if !start {
        if let Some((global, local)) = monitors.take() {
            // SAFETY: Both tokens were returned by `NSEvent` and retained below.
            unsafe {
                for token in [global, local] {
                    if token == 0 {
                        continue;
                    }
                    let token = token as *mut c_void;
                    objc::msg_void1_ptr(cls(c"NSEvent"), sel(c"removeMonitor:"), token);
                    objc::msg_void0(token, sel(c"release"));
                }
            }
        }
        return true;
    }
    if monitors.is_some() {
        return true;
    }
    let &(global_block, local_block) = MOTION_BLOCKS.get_or_init(|| {
        (
            leak_block(motion_global_handler as *const c_void),
            leak_block(motion_local_handler as *const c_void),
        )
    });
    // SAFETY: Registers motion monitors with static global blocks that outlive them.
    let (global, local) = unsafe {
        (
            msg_ptr2_usize_ptr(
                cls(c"NSEvent"),
                sel(c"addGlobalMonitorForEventsMatchingMask:handler:"),
                MOTION_EVENT_MASK,
                global_block as *mut c_void,
            ),
            msg_ptr2_usize_ptr(
                cls(c"NSEvent"),
                sel(c"addLocalMonitorForEventsMatchingMask:handler:"),
                MOTION_EVENT_MASK,
                local_block as *mut c_void,
            ),
        )
    };
    if global.is_null() && local.is_null() {
        if let Ok(mut slot) = MOTION_SINK.lock() {
            *slot = None;
        }
        return false;
    }
    // SAFETY: Retain live monitor objects until removal.
    unsafe {
        if !global.is_null() {
            let _ = objc::msg_ptr0(global, sel(c"retain"));
        }
        if !local.is_null() {
            let _ = objc::msg_ptr0(local, sel(c"retain"));
        }
    }
    *monitors = Some((global as usize, local as usize));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_types_and_button_numbers_map_to_buttons() {
        assert_eq!(
            classify_event(NS_LEFT_MOUSE_DOWN, 0),
            Some((PointerButton::Left, true))
        );
        assert_eq!(
            classify_event(NS_RIGHT_MOUSE_UP, 1),
            Some((PointerButton::Right, false))
        );
        assert_eq!(
            classify_event(NS_OTHER_MOUSE_DOWN, 2),
            Some((PointerButton::Middle, true))
        );
        assert_eq!(
            classify_event(NS_OTHER_MOUSE_DOWN, 3),
            Some((PointerButton::Back, true))
        );
        assert_eq!(
            classify_event(NS_OTHER_MOUSE_UP, 4),
            Some((PointerButton::Forward, false))
        );
        assert_eq!(classify_event(NS_OTHER_MOUSE_UP, 7), None);
        assert_eq!(classify_event(5, 0), None);
    }
}
