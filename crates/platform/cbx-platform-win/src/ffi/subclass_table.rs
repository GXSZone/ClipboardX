//! Per-window Win32 `WNDPROC` subclass chain table retired exclusively on `WM_NCDESTROY`.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, OnceLock};

#[derive(Default)]
struct SubclassState {
    entries: HashMap<usize, isize>,
    wrapper_procs: BTreeSet<isize>,
}

/// Per-window `WNDPROC` subclass forwarding table retired exclusively on `WM_NCDESTROY`.
///
/// Tracks all wrapper procedure addresses registered by Windows FFI modules so
/// `SetWindowLongPtrW(GWLP_WNDPROC)` never double-wraps a window or drops `WM_DESTROY` during
/// asynchronous GPUI window teardown.
#[derive(Default)]
pub struct SubclassChainTable {
    inner: Mutex<SubclassState>,
}

impl SubclassChainTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a wrapper `WNDPROC` address owned by ClipboardX so it is never mistaken for an
    /// external toolkit `WNDPROC`.
    pub fn register_wrapper_proc(&self, wrapper_proc: isize) {
        if wrapper_proc == 0 {
            return;
        }
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.wrapper_procs.insert(wrapper_proc);
    }

    /// Pre-registers `orig_wndproc` for `hwnd_raw` if `hwnd_raw` is not yet subclassed and
    /// `orig_wndproc` is not one of ClipboardX's own wrapper procedures.
    pub fn try_begin_install(
        &self,
        hwnd_raw: usize,
        orig_wndproc: isize,
        wrapper_proc: isize,
    ) -> bool {
        if hwnd_raw == 0 || orig_wndproc == 0 || wrapper_proc == 0 {
            return false;
        }
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.wrapper_procs.insert(wrapper_proc);
        if guard.entries.contains_key(&hwnd_raw) || guard.wrapper_procs.contains(&orig_wndproc) {
            return false;
        }
        guard.entries.insert(hwnd_raw, orig_wndproc);
        true
    }

    /// Reconciles the previous `WNDPROC` returned by `SetWindowLongPtrW` after installation.
    pub fn finalize_install(&self, hwnd_raw: usize, prev_proc: isize, expected_orig: isize) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if prev_proc == 0 || guard.wrapper_procs.contains(&prev_proc) {
            guard.entries.remove(&hwnd_raw);
        } else if prev_proc != expected_orig
            && let Some(slot) = guard.entries.get_mut(&hwnd_raw)
        {
            *slot = prev_proc;
        }
    }

    /// Looks up the original toolkit `WNDPROC` for `hwnd_raw`.
    pub fn lookup(&self, hwnd_raw: usize) -> Option<isize> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.entries.get(&hwnd_raw).copied()
    }

    /// Removes the subclass forwarding entry once `WM_NCDESTROY` has finished propagating.
    pub fn take_on_ncdestroy(&self, hwnd_raw: usize) -> Option<isize> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.entries.remove(&hwnd_raw)
    }
}

/// Process-wide singleton [`SubclassChainTable`] shared across Windows FFI modules.
pub fn global_subclass_chain_table() -> &'static SubclassChainTable {
    static TABLE: OnceLock<SubclassChainTable> = OnceLock::new();
    TABLE.get_or_init(SubclassChainTable::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subclass_chain_table_blocks_wrapper_cycles_and_retains_until_ncdestroy() {
        let table = SubclassChainTable::new();
        table.register_wrapper_proc(0xAAAA);
        table.register_wrapper_proc(0xBBBB);

        assert!(table.try_begin_install(1001, 0x1234, 0xAAAA));
        table.finalize_install(1001, 0x1234, 0x1234);
        assert_eq!(table.lookup(1001), Some(0x1234));

        assert!(!table.try_begin_install(1001, 0x1234, 0xAAAA));
        assert!(!table.try_begin_install(1002, 0xBBBB, 0xAAAA));

        assert_eq!(table.take_on_ncdestroy(1001), Some(0x1234));
        assert_eq!(table.lookup(1001), None);
    }

    #[test]
    fn counterexample_subclass_chain_table_isolates_hwnds_until_ncdestroy() {
        let table = SubclassChainTable::new();
        let hwnd_main = 0x1001usize;
        let hwnd_popup = 0x2002usize;

        assert!(table.try_begin_install(hwnd_main, 0x1111, 0xAAAA));
        table.finalize_install(hwnd_main, 0x1111, 0x1111);
        assert!(table.try_begin_install(hwnd_popup, 0x2222, 0xBBBB));
        table.finalize_install(hwnd_popup, 0x2222, 0x2222);

        assert_eq!(table.lookup(hwnd_main), Some(0x1111));
        assert_eq!(table.lookup(hwnd_popup), Some(0x2222));

        assert_eq!(table.take_on_ncdestroy(hwnd_popup), Some(0x2222));
        assert_eq!(table.lookup(hwnd_popup), None);
        assert_eq!(table.lookup(hwnd_main), Some(0x1111));
        assert_eq!(table.take_on_ncdestroy(hwnd_main), Some(0x1111));
        assert_eq!(table.lookup(hwnd_main), None);
    }

    #[test]
    fn property_subclass_chain_table_preserves_hwnd_isolation() {
        let mut seed = 0x243F_6A88_85A3_08D3u64;
        for _ in 0..64 {
            let table = SubclassChainTable::new();
            let mut expected = HashMap::<usize, isize>::new();
            for _ in 0..20 {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                let hwnd = 1 + ((seed >> 8) as usize % 500);
                let orig = 1 + ((seed >> 24) as isize & 0xFFFF);
                if expected.contains_key(&hwnd) {
                    continue;
                }
                let wrapper = orig.saturating_add(1_000_000);
                assert!(table.try_begin_install(hwnd, orig, wrapper));
                table.finalize_install(hwnd, orig, orig);
                expected.insert(hwnd, orig);
            }
            for (&hwnd, &orig) in &expected {
                assert_eq!(table.lookup(hwnd), Some(orig));
            }
            for (hwnd, orig) in expected {
                assert_eq!(table.take_on_ncdestroy(hwnd), Some(orig));
                assert_eq!(table.lookup(hwnd), None);
            }
        }
    }
}
