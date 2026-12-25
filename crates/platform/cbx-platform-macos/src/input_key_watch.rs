//! On-demand hotkey key-up and modifier-flag-change observer through `NSEvent` global and local
//! monitors. Installed only while a hold-to-peek/hybrid session or physical key hold is active
//! and removed immediately on release so no monitor lingers during standby.

use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use cbx_platform_shared::{
    HotkeyModifiers, HotkeyReleaseEvent, HotkeyReleaseSink, macos_virtual_keycode,
    parse_hotkey_spec,
};

use super::modifiers_match_cg_flags;
use crate::ffi::ax_cg;
use crate::ffi::objc::{self, AutoreleasePool, cls, msg_ptr2_usize_ptr, sel};

struct ActiveKeyWatch {
    modifiers: HotkeyModifiers,
    keycode: Option<u16>,
    sink: HotkeyReleaseSink,
}

static WATCH: Mutex<Option<ActiveKeyWatch>> = Mutex::new(None);
/// `(global, local)` monitor tokens returned by `NSEvent`, while installed.
static MONITORS: Mutex<Option<(usize, usize)>> = Mutex::new(None);
static BLOCKS: OnceLock<(usize, usize)> = OnceLock::new();

const NS_KEY_UP: usize = 11;
const NS_FLAGS_CHANGED: usize = 12;
const KEY_RELEASE_EVENT_MASK: usize = (1 << NS_KEY_UP) | (1 << NS_FLAGS_CHANGED);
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
    static _NSConcreteGlobalBlock: c_void;
}

fn report() {
    let snapshot = WATCH.lock().ok().and_then(|slot| {
        let active = slot.as_ref()?;
        Some((active.modifiers, active.keycode, active.sink.clone()))
    });
    let Some((modifiers, keycode, sink)) = snapshot else {
        return;
    };
    // SAFETY: Read-only CoreGraphics queries of combined session modifier and key state.
    let flags =
        unsafe { ax_cg::CGEventSourceFlagsState(ax_cg::K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION) };
    let modifier_held = modifiers_match_cg_flags(modifiers, flags);
    let main_key_held = keycode.is_some_and(|kc| {
        // SAFETY: Read-only CoreGraphics query of key state for `kc`.
        unsafe {
            ax_cg::cg_event_source_key_state(ax_cg::K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION, kc)
        }
    });
    sink(HotkeyReleaseEvent {
        occurred_at: Instant::now(),
        main_key_held,
        modifier_held,
    });
}

extern "C" fn global_handler(_block: *mut c_void, _event: *mut c_void) {
    report();
}

extern "C" fn local_handler(_block: *mut c_void, event: *mut c_void) -> *mut c_void {
    report();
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

/// Arms (`Some((spec, sink))`) or disarms (`None`) macOS key-up/flagsChanged monitoring.
pub(super) fn watch(spec_and_sink: Option<(&str, HotkeyReleaseSink)>) -> bool {
    let next = match spec_and_sink {
        None => None,
        Some((spec, sink)) => {
            if !ax_cg::is_accessibility_trusted() {
                return false;
            }
            let Some(parsed) = parse_hotkey_spec(spec) else {
                return false;
            };
            Some(ActiveKeyWatch {
                modifiers: parsed.modifiers,
                keycode: macos_virtual_keycode(parsed.key),
                sink,
            })
        }
    };
    let start = next.is_some();
    if let Ok(mut slot) = WATCH.lock() {
        *slot = next;
    }
    let Ok(mut monitors) = MONITORS.lock() else {
        return false;
    };
    let _pool = AutoreleasePool::new();
    if !start {
        if let Some((global, local)) = monitors.take() {
            // SAFETY: Both tokens were returned by `addGlobal/LocalMonitorForEventsMatchingMask:handler:`
            // and retained at installation.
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
                KEY_RELEASE_EVENT_MASK,
                global_block as *mut c_void,
            ),
            msg_ptr2_usize_ptr(
                cls(c"NSEvent"),
                sel(c"addLocalMonitorForEventsMatchingMask:handler:"),
                KEY_RELEASE_EVENT_MASK,
                local_block as *mut c_void,
            ),
        )
    };
    if global.is_null() && local.is_null() {
        return false;
    }
    // SAFETY: Retain monitor tokens for the lifetime of the registration.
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
