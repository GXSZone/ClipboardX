//! Low-level Win32 OLE FFI bindings, RAII apartment/COM handles, `IDropSource`, and
//! `IEnumFORMATETC` COM vtable implementations.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering, fence};

pub(crate) type Hresult = i32;

pub(crate) const S_OK: Hresult = 0;
pub(crate) const S_FALSE: Hresult = 1;
pub(crate) const E_NOTIMPL: Hresult = 0x8000_4001u32 as i32;
pub(crate) const E_NOINTERFACE: Hresult = 0x8000_4002u32 as i32;
pub(crate) const E_POINTER: Hresult = 0x8000_4003u32 as i32;
pub(crate) const E_INVALIDARG: Hresult = 0x8007_0057u32 as i32;
pub(crate) const E_OUTOFMEMORY: Hresult = 0x8007_000Eu32 as i32;
pub(crate) const STG_E_MEDIUMFULL: Hresult = 0x8003_0070u32 as i32;
pub(crate) const DV_E_FORMATETC: Hresult = 0x8004_0064u32 as i32;
pub(crate) const DV_E_LINDEX: Hresult = 0x8004_0068u32 as i32;
pub(crate) const DV_E_TYMED: Hresult = 0x8004_0069u32 as i32;
pub(crate) const DV_E_DVASPECT: Hresult = 0x8004_006Bu32 as i32;
pub(crate) const OLE_E_ADVISENOTSUPPORTED: Hresult = 0x8004_0003u32 as i32;
pub(crate) const DATA_S_SAMEFORMATETC: Hresult = 0x0004_0130;
pub(crate) const DRAGDROP_S_DROP: Hresult = 0x0004_0100;
pub(crate) const DRAGDROP_S_CANCEL: Hresult = 0x0004_0101;
pub(crate) const DRAGDROP_S_USEDEFAULTCURSORS: Hresult = 0x0004_0102;

pub(crate) const CP_ACP: u32 = 0;
pub(crate) const CP_OEMCP: u32 = 1;
pub(crate) const CF_TEXT: u16 = 1;
pub(crate) const CF_OEMTEXT: u16 = 7;
pub(crate) const CF_UNICODETEXT: u16 = 13;
pub(crate) const CF_HDROP: u16 = 15;
pub(crate) const OLE_ANSI_TEXT_MAX_BYTES: usize = 512 * 1024;
pub(crate) const DVASPECT_CONTENT: u32 = 1;
pub(crate) const TYMED_HGLOBAL: u32 = 1;
pub(crate) const DATADIR_GET: u32 = 1;
pub(crate) const DROPEFFECT_COPY: u32 = 1;
pub(crate) const DROPEFFECT_MOVE: u32 = 2;
pub(crate) const DROPEFFECT_LINK: u32 = 4;
pub(crate) const MK_LBUTTON: u32 = 0x0001;
pub(crate) const MK_RBUTTON: u32 = 0x0002;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Guid {
    pub(crate) data1: u32,
    pub(crate) data2: u16,
    pub(crate) data3: u16,
    pub(crate) data4: [u8; 8],
}

pub(crate) const IID_IUNKNOWN: Guid = Guid {
    data1: 0x0000_0000,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};
pub(crate) const IID_IDATAOBJECT: Guid = Guid {
    data1: 0x0000_010E,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};
pub(crate) const IID_IDROPSOURCE: Guid = Guid {
    data1: 0x0000_0121,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};
pub(crate) const IID_IENUMFORMATETC: Guid = Guid {
    data1: 0x0000_0103,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct FormatEtc {
    pub(crate) cf_format: u16,
    pub(crate) ptd: *mut c_void,
    pub(crate) dw_aspect: u32,
    pub(crate) lindex: i32,
    pub(crate) tymed: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct StgMedium {
    pub(crate) tymed: u32,
    pub(crate) hglobal: *mut c_void,
    pub(crate) punk_for_release: *mut c_void,
}

impl StgMedium {
    pub(crate) const fn empty() -> Self {
        Self {
            tymed: 0,
            hglobal: null_mut(),
            punk_for_release: null_mut(),
        }
    }
}

#[link(name = "ole32")]
unsafe extern "system" {
    pub(crate) fn OleInitialize(pv_reserved: *mut c_void) -> Hresult;
    pub(crate) fn OleUninitialize();
    pub(crate) fn ReleaseStgMedium(pmedium: *mut StgMedium);
    pub(crate) fn DoDragDrop(
        p_data_obj: *mut c_void,
        p_drop_source: *mut c_void,
        dw_ok_effects: u32,
        pdw_effect: *mut u32,
    ) -> Hresult;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    pub(crate) fn WideCharToMultiByte(
        code_page: u32,
        dw_flags: u32,
        lp_wide_char_str: *const u16,
        cch_wide_char: i32,
        lp_multi_byte_str: *mut u8,
        cb_multi_byte: i32,
        lp_default_char: *const u8,
        lp_used_default_char: *mut i32,
    ) -> i32;
}

pub(crate) struct OleInitGuard {
    active: bool,
}

impl OleInitGuard {
    pub(crate) fn enter() -> Option<Self> {
        // SAFETY: `OleInitialize(NULL)` initializes or increments the OLE apartment refcount
        // on the current UI thread; `S_OK` and `S_FALSE` both require a paired `OleUninitialize`.
        let hr = unsafe { OleInitialize(null_mut()) };
        if hr == S_OK || hr == S_FALSE {
            Some(Self { active: true })
        } else {
            None
        }
    }
}

impl Drop for OleInitGuard {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            // SAFETY: Paired strictly with a successful `OleInitialize` call on the same thread.
            unsafe {
                OleUninitialize();
            }
        }
    }
}

pub(crate) struct ComHandle {
    pub(crate) ptr: *mut c_void,
    pub(crate) release_fn: unsafe extern "system" fn(*mut c_void) -> u32,
}

impl Drop for ComHandle {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            // SAFETY: Releases the caller's initial reference on our heap-allocated COM object.
            unsafe {
                (self.release_fn)(self.ptr);
            }
            self.ptr = null_mut();
        }
    }
}

#[repr(C)]
pub(crate) struct DropSourceVTable {
    pub(crate) query_interface:
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> Hresult,
    pub(crate) add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    pub(crate) release: unsafe extern "system" fn(*mut c_void) -> u32,
    pub(crate) query_continue_drag: unsafe extern "system" fn(*mut c_void, i32, u32) -> Hresult,
    pub(crate) give_feedback: unsafe extern "system" fn(*mut c_void, u32) -> Hresult,
}

#[repr(C)]
pub(crate) struct SimpleDropSource {
    vtable: &'static DropSourceVTable,
    ref_count: AtomicU32,
}

static DROP_SOURCE_VTABLE: DropSourceVTable = DropSourceVTable {
    query_interface: drop_source_query_interface,
    add_ref: drop_source_add_ref,
    release: drop_source_release,
    query_continue_drag: drop_source_query_continue_drag,
    give_feedback: drop_source_give_feedback,
};

impl SimpleDropSource {
    pub(crate) fn new_raw() -> *mut Self {
        Box::into_raw(Box::new(Self {
            vtable: &DROP_SOURCE_VTABLE,
            ref_count: AtomicU32::new(1),
        }))
    }
}

unsafe extern "system" fn drop_source_query_interface(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> Hresult {
    if ppv.is_null() {
        return E_POINTER;
    }
    // SAFETY: `ppv` was checked non-null; initialize out-pointer per COM contract.
    unsafe {
        *ppv = null_mut();
    }
    if this.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: `riid` is a valid non-null GUID pointer supplied by the COM caller.
    let iid = unsafe { *riid };
    if iid == IID_IUNKNOWN || iid == IID_IDROPSOURCE {
        // SAFETY: `this` is a valid `SimpleDropSource` COM pointer.
        unsafe {
            drop_source_add_ref(this);
            *ppv = this;
        }
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "system" fn drop_source_add_ref(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    // SAFETY: `this` points to a live `SimpleDropSource` allocated by `Box::into_raw`.
    let obj = unsafe { &*(this as *const SimpleDropSource) };
    obj.ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

pub(crate) unsafe extern "system" fn drop_source_release(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    // SAFETY: `this` points to a live `SimpleDropSource`; reclaim only when refcount reaches 0.
    let remaining = unsafe {
        let obj = &*(this as *const SimpleDropSource);
        obj.ref_count.fetch_sub(1, Ordering::AcqRel) - 1
    };
    if remaining == 0 {
        fence(Ordering::Acquire);
        // SAFETY: Refcount is 0 so no aliases remain; reclaim the `Box` allocation cleanly.
        unsafe {
            drop(Box::from_raw(this as *mut SimpleDropSource));
        }
    }
    remaining
}

unsafe extern "system" fn drop_source_query_continue_drag(
    _this: *mut c_void,
    escape_pressed: i32,
    key_state: u32,
) -> Hresult {
    if escape_pressed != 0 || (key_state & MK_RBUTTON) != 0 {
        DRAGDROP_S_CANCEL
    } else if (key_state & MK_LBUTTON) == 0 {
        DRAGDROP_S_DROP
    } else {
        S_OK
    }
}

unsafe extern "system" fn drop_source_give_feedback(_this: *mut c_void, _effect: u32) -> Hresult {
    DRAGDROP_S_USEDEFAULTCURSORS
}

#[repr(C)]
pub(crate) struct EnumFormatEtcVTable {
    pub(crate) query_interface:
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> Hresult,
    pub(crate) add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    pub(crate) release: unsafe extern "system" fn(*mut c_void) -> u32,
    pub(crate) next:
        unsafe extern "system" fn(*mut c_void, u32, *mut FormatEtc, *mut u32) -> Hresult,
    pub(crate) skip: unsafe extern "system" fn(*mut c_void, u32) -> Hresult,
    pub(crate) reset: unsafe extern "system" fn(*mut c_void) -> Hresult,
    pub(crate) clone: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult,
}

#[repr(C)]
pub(crate) struct FormatEtcEnumerator {
    vtable: &'static EnumFormatEtcVTable,
    ref_count: AtomicU32,
    formats: Vec<FormatEtc>,
    index: AtomicU32,
}

static ENUM_FORMAT_ETC_VTABLE: EnumFormatEtcVTable = EnumFormatEtcVTable {
    query_interface: enum_fmt_query_interface,
    add_ref: enum_fmt_add_ref,
    release: enum_fmt_release,
    next: enum_fmt_next,
    skip: enum_fmt_skip,
    reset: enum_fmt_reset,
    clone: enum_fmt_clone,
};

impl FormatEtcEnumerator {
    pub(crate) fn new_raw(cf_formats: &[u16], start_index: u32) -> *mut Self {
        let formats = cf_formats
            .iter()
            .map(|&cf_format| FormatEtc {
                cf_format,
                ptd: null_mut(),
                dw_aspect: DVASPECT_CONTENT,
                lindex: -1,
                tymed: TYMED_HGLOBAL,
            })
            .collect();
        Box::into_raw(Box::new(Self {
            vtable: &ENUM_FORMAT_ETC_VTABLE,
            ref_count: AtomicU32::new(1),
            formats,
            index: AtomicU32::new(start_index),
        }))
    }
}

unsafe extern "system" fn enum_fmt_query_interface(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> Hresult {
    if ppv.is_null() {
        return E_POINTER;
    }
    // SAFETY: `ppv` was checked non-null.
    unsafe {
        *ppv = null_mut();
    }
    if this.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: `riid` is a valid non-null GUID pointer.
    let iid = unsafe { *riid };
    if iid == IID_IUNKNOWN || iid == IID_IENUMFORMATETC {
        // SAFETY: `this` is a valid `FormatEtcEnumerator`.
        unsafe {
            enum_fmt_add_ref(this);
            *ppv = this;
        }
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "system" fn enum_fmt_add_ref(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    // SAFETY: `this` points to a live `FormatEtcEnumerator`.
    let obj = unsafe { &*(this as *const FormatEtcEnumerator) };
    obj.ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn enum_fmt_release(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    // SAFETY: `this` points to a live `FormatEtcEnumerator`.
    let remaining = unsafe {
        let obj = &*(this as *const FormatEtcEnumerator);
        obj.ref_count.fetch_sub(1, Ordering::AcqRel) - 1
    };
    if remaining == 0 {
        fence(Ordering::Acquire);
        // SAFETY: Refcount is 0; reclaim `Box` allocation.
        unsafe {
            drop(Box::from_raw(this as *mut FormatEtcEnumerator));
        }
    }
    remaining
}

unsafe extern "system" fn enum_fmt_next(
    this: *mut c_void,
    celt: u32,
    rgelt: *mut FormatEtc,
    pcelt_fetched: *mut u32,
) -> Hresult {
    if this.is_null() || rgelt.is_null() || (celt > 1 && pcelt_fetched.is_null()) {
        return E_INVALIDARG;
    }
    // SAFETY: `this` points to a live `FormatEtcEnumerator`.
    let obj = unsafe { &*(this as *const FormatEtcEnumerator) };
    let total = obj.formats.len() as u32;
    let mut fetched = 0u32;
    while fetched < celt {
        let cur = obj.index.load(Ordering::Acquire);
        if cur >= total {
            break;
        }
        if obj
            .index
            .compare_exchange(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            // SAFETY: `rgelt` holds at least `celt` slots and `fetched < celt`.
            unsafe {
                *rgelt.add(fetched as usize) = obj.formats[cur as usize];
            }
            fetched += 1;
        }
    }
    if !pcelt_fetched.is_null() {
        // SAFETY: `pcelt_fetched` was checked non-null.
        unsafe {
            *pcelt_fetched = fetched;
        }
    }
    if fetched == celt { S_OK } else { S_FALSE }
}

unsafe extern "system" fn enum_fmt_skip(this: *mut c_void, celt: u32) -> Hresult {
    if this.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: `this` points to a live `FormatEtcEnumerator`.
    let obj = unsafe { &*(this as *const FormatEtcEnumerator) };
    let total = obj.formats.len() as u32;
    let prev = obj.index.load(Ordering::Acquire);
    let next = prev.saturating_add(celt).min(total);
    obj.index.store(next, Ordering::Release);
    if prev.saturating_add(celt) <= total {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "system" fn enum_fmt_reset(this: *mut c_void) -> Hresult {
    if this.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: `this` points to a live `FormatEtcEnumerator`.
    let obj = unsafe { &*(this as *const FormatEtcEnumerator) };
    obj.index.store(0, Ordering::Release);
    S_OK
}

unsafe extern "system" fn enum_fmt_clone(this: *mut c_void, ppenum: *mut *mut c_void) -> Hresult {
    if ppenum.is_null() {
        return E_POINTER;
    }
    // SAFETY: `ppenum` was checked non-null.
    unsafe {
        *ppenum = null_mut();
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: `this` points to a live `FormatEtcEnumerator`.
    let obj = unsafe { &*(this as *const FormatEtcEnumerator) };
    let cfs: Vec<u16> = obj.formats.iter().map(|f| f.cf_format).collect();
    let cloned = FormatEtcEnumerator::new_raw(&cfs, obj.index.load(Ordering::Acquire));
    // SAFETY: `ppenum` is valid and receives a newly refcounted `IEnumFORMATETC`.
    unsafe {
        *ppenum = cloned.cast();
    }
    S_OK
}
