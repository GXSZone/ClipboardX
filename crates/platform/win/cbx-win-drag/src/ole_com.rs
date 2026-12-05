//! Zero-dependency COM vtables (`IDataObject`, `IEnumFORMATETC`, `IDropSource`) and `DoDragDrop`
//! orchestration for Windows cross-application drag-out.

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::ptr::null_mut;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering, fence};

    use cbx_plat_drag::{NativeDragData, NativeDragOutcome};
    use windows::Win32::Foundation::{GlobalFree, HGLOBAL};
    use windows::Win32::System::Memory::{
        GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, ReleaseCapture, VK_LBUTTON,
    };

    use crate::ole_payload::win_entries::{OleDragPayload, build_ole_entries};

    type Hresult = i32;

    const S_OK: Hresult = 0;
    const S_FALSE: Hresult = 1;
    const E_NOTIMPL: Hresult = 0x8000_4001u32 as i32;
    const E_NOINTERFACE: Hresult = 0x8000_4002u32 as i32;
    const E_POINTER: Hresult = 0x8000_4003u32 as i32;
    const E_INVALIDARG: Hresult = 0x8007_0057u32 as i32;
    const E_OUTOFMEMORY: Hresult = 0x8007_000Eu32 as i32;
    const STG_E_MEDIUMFULL: Hresult = 0x8003_0070u32 as i32;
    const DV_E_FORMATETC: Hresult = 0x8004_0064u32 as i32;
    const DV_E_LINDEX: Hresult = 0x8004_0068u32 as i32;
    const DV_E_TYMED: Hresult = 0x8004_0069u32 as i32;
    const DV_E_DVASPECT: Hresult = 0x8004_006Bu32 as i32;
    const OLE_E_ADVISENOTSUPPORTED: Hresult = 0x8004_0003u32 as i32;
    const DATA_S_SAMEFORMATETC: Hresult = 0x0004_0130;
    const DRAGDROP_S_DROP: Hresult = 0x0004_0100;
    const DRAGDROP_S_CANCEL: Hresult = 0x0004_0101;
    const DRAGDROP_S_USEDEFAULTCURSORS: Hresult = 0x0004_0102;

    const DVASPECT_CONTENT: u32 = 1;
    const TYMED_HGLOBAL: u32 = 1;
    const DATADIR_GET: u32 = 1;
    const MK_LBUTTON: u32 = 0x0001;
    const MK_RBUTTON: u32 = 0x0002;

    static ACTIVE_DRAG: AtomicBool = AtomicBool::new(false);

    struct ActiveDragGuard;
    impl ActiveDragGuard {
        fn enter() -> Self {
            ACTIVE_DRAG.store(true, Ordering::Release);
            Self
        }
    }
    impl Drop for ActiveDragGuard {
        fn drop(&mut self) {
            ACTIVE_DRAG.store(false, Ordering::Release);
        }
    }

    pub fn is_native_drag_active() -> bool {
        ACTIVE_DRAG.load(Ordering::Acquire)
    }

    #[repr(C)]
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    const IID_IUNKNOWN: Guid = Guid {
        data1: 0x0000_0000,
        data2: 0x0000,
        data3: 0x0000,
        data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
    };
    const IID_IDATAOBJECT: Guid = Guid {
        data1: 0x0000_010E,
        data2: 0x0000,
        data3: 0x0000,
        data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
    };
    const IID_IDROPSOURCE: Guid = Guid {
        data1: 0x0000_0121,
        data2: 0x0000,
        data3: 0x0000,
        data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
    };
    const IID_IENUMFORMATETC: Guid = Guid {
        data1: 0x0000_0103,
        data2: 0x0000,
        data3: 0x0000,
        data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
    };

    #[repr(C)]
    #[derive(Debug, Clone, Copy)]
    struct FormatEtc {
        cf_format: u16,
        ptd: *mut c_void,
        dw_aspect: u32,
        lindex: i32,
        tymed: u32,
    }

    #[repr(C)]
    #[derive(Debug, Clone, Copy)]
    struct StgMedium {
        tymed: u32,
        hglobal: *mut c_void,
        punk_for_release: *mut c_void,
    }

    impl StgMedium {
        const fn empty() -> Self {
            Self {
                tymed: 0,
                hglobal: null_mut(),
                punk_for_release: null_mut(),
            }
        }
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn OleInitialize(pv_reserved: *mut c_void) -> Hresult;
        fn OleUninitialize();
        fn ReleaseStgMedium(pmedium: *mut StgMedium);
        fn DoDragDrop(
            p_data_obj: *mut c_void,
            p_drop_source: *mut c_void,
            dw_ok_effects: u32,
            pdw_effect: *mut u32,
        ) -> Hresult;
    }

    struct OleInitGuard {
        active: bool,
    }

    impl OleInitGuard {
        fn enter() -> Option<Self> {
            // SAFETY: Initializes or increments the OLE apartment refcount on the current UI thread.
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
                // SAFETY: Paired strictly with a successful `OleInitialize` on the same thread.
                unsafe {
                    OleUninitialize();
                }
            }
        }
    }

    struct ComHandle {
        ptr: *mut c_void,
        release_fn: unsafe extern "system" fn(*mut c_void) -> u32,
    }

    impl Drop for ComHandle {
        fn drop(&mut self) {
            if !self.ptr.is_null() {
                // SAFETY: Releases the caller's initial COM reference.
                unsafe {
                    (self.release_fn)(self.ptr);
                }
                self.ptr = null_mut();
            }
        }
    }

    #[repr(C)]
    struct DropSourceVTable {
        query_interface:
            unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> Hresult,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        query_continue_drag: unsafe extern "system" fn(*mut c_void, i32, u32) -> Hresult,
        give_feedback: unsafe extern "system" fn(*mut c_void, u32) -> Hresult,
    }

    #[repr(C)]
    struct SimpleDropSource {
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
        fn new_raw() -> *mut Self {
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
        // SAFETY: `ppv` was verified non-null.
        unsafe {
            *ppv = null_mut();
        }
        if this.is_null() || riid.is_null() {
            return E_INVALIDARG;
        }
        // SAFETY: `riid` is a valid non-null GUID pointer.
        let iid = unsafe { *riid };
        if iid == IID_IUNKNOWN || iid == IID_IDROPSOURCE {
            // SAFETY: `this` points to a live `SimpleDropSource`.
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
        // SAFETY: `this` points to a live `SimpleDropSource`.
        let obj = unsafe { &*(this as *const SimpleDropSource) };
        obj.ref_count.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "system" fn drop_source_release(this: *mut c_void) -> u32 {
        if this.is_null() {
            return 0;
        }
        // SAFETY: `this` points to a live `SimpleDropSource`.
        let remaining = unsafe {
            let obj = &*(this as *const SimpleDropSource);
            obj.ref_count.fetch_sub(1, Ordering::AcqRel) - 1
        };
        if remaining == 0 {
            fence(Ordering::Acquire);
            // SAFETY: Refcount reached zero; reclaim heap allocation.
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

    unsafe extern "system" fn drop_source_give_feedback(
        _this: *mut c_void,
        _effect: u32,
    ) -> Hresult {
        DRAGDROP_S_USEDEFAULTCURSORS
    }

    #[repr(C)]
    struct EnumFormatEtcVTable {
        query_interface:
            unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> Hresult,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        next: unsafe extern "system" fn(*mut c_void, u32, *mut FormatEtc, *mut u32) -> Hresult,
        skip: unsafe extern "system" fn(*mut c_void, u32) -> Hresult,
        reset: unsafe extern "system" fn(*mut c_void) -> Hresult,
        clone: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult,
    }

    #[repr(C)]
    struct FormatEtcEnumerator {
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
        fn new_raw(cf_formats: &[u16], start_index: u32) -> *mut Self {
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
        // SAFETY: `ppv` was verified non-null.
        unsafe {
            *ppv = null_mut();
        }
        if this.is_null() || riid.is_null() {
            return E_INVALIDARG;
        }
        // SAFETY: `riid` is a valid non-null GUID pointer.
        let iid = unsafe { *riid };
        if iid == IID_IUNKNOWN || iid == IID_IENUMFORMATETC {
            // SAFETY: `this` points to a live `FormatEtcEnumerator`.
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
            // SAFETY: Refcount reached zero; reclaim heap allocation.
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
            // SAFETY: `pcelt_fetched` was verified non-null.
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

    unsafe extern "system" fn enum_fmt_clone(
        this: *mut c_void,
        ppenum: *mut *mut c_void,
    ) -> Hresult {
        if ppenum.is_null() {
            return E_POINTER;
        }
        // SAFETY: `ppenum` was verified non-null.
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
        // SAFETY: `ppenum` receives a newly refcounted `IEnumFORMATETC`.
        unsafe {
            *ppenum = cloned.cast();
        }
        S_OK
    }

    #[repr(C)]
    struct DataObjectVTable {
        query_interface:
            unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> Hresult,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        get_data:
            unsafe extern "system" fn(*mut c_void, *const FormatEtc, *mut StgMedium) -> Hresult,
        get_data_here:
            unsafe extern "system" fn(*mut c_void, *const FormatEtc, *mut StgMedium) -> Hresult,
        query_get_data: unsafe extern "system" fn(*mut c_void, *const FormatEtc) -> Hresult,
        get_canonical_format_etc:
            unsafe extern "system" fn(*mut c_void, *const FormatEtc, *mut FormatEtc) -> Hresult,
        set_data: unsafe extern "system" fn(
            *mut c_void,
            *const FormatEtc,
            *const StgMedium,
            i32,
        ) -> Hresult,
        enum_format_etc: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> Hresult,
        d_advise: unsafe extern "system" fn(
            *mut c_void,
            *const FormatEtc,
            u32,
            *mut c_void,
            *mut u32,
        ) -> Hresult,
        d_unadvise: unsafe extern "system" fn(*mut c_void, u32) -> Hresult,
        enum_d_advise: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult,
    }

    #[repr(C)]
    struct DragDataObject {
        vtable: &'static DataObjectVTable,
        ref_count: AtomicU32,
        entries: Mutex<Vec<(u16, Vec<u8>)>>,
    }

    static DATA_OBJECT_VTABLE: DataObjectVTable = DataObjectVTable {
        query_interface: data_obj_query_interface,
        add_ref: data_obj_add_ref,
        release: data_obj_release,
        get_data: data_obj_get_data,
        get_data_here: data_obj_get_data_here,
        query_get_data: data_obj_query_get_data,
        get_canonical_format_etc: data_obj_get_canonical_format_etc,
        set_data: data_obj_set_data,
        enum_format_etc: data_obj_enum_format_etc,
        d_advise: data_obj_d_advise,
        d_unadvise: data_obj_d_unadvise,
        enum_d_advise: data_obj_enum_d_advise,
    };

    impl DragDataObject {
        fn new_raw(entries: Vec<(u16, Vec<u8>)>) -> *mut Self {
            Box::into_raw(Box::new(Self {
                vtable: &DATA_OBJECT_VTABLE,
                ref_count: AtomicU32::new(1),
                entries: Mutex::new(entries),
            }))
        }

        fn validate_format_meta(fmt: &FormatEtc) -> Result<(), Hresult> {
            if fmt.dw_aspect != DVASPECT_CONTENT && fmt.dw_aspect != 0 {
                return Err(DV_E_DVASPECT);
            }
            if fmt.lindex != -1 && fmt.lindex != 0 {
                return Err(DV_E_LINDEX);
            }
            if (fmt.tymed & TYMED_HGLOBAL) == 0 {
                return Err(DV_E_TYMED);
            }
            Ok(())
        }

        fn clone_payload(&self, fmt: &FormatEtc) -> Result<Vec<u8>, Hresult> {
            let guard = self.entries.lock().map_err(|_| E_OUTOFMEMORY)?;
            let Some((_, payload)) = guard.iter().find(|(cf, _)| *cf == fmt.cf_format) else {
                return Err(DV_E_FORMATETC);
            };
            Self::validate_format_meta(fmt)?;
            Ok(payload.clone())
        }

        fn has_payload(&self, fmt: &FormatEtc) -> Result<(), Hresult> {
            let guard = self.entries.lock().map_err(|_| E_OUTOFMEMORY)?;
            if !guard.iter().any(|(cf, _)| *cf == fmt.cf_format) {
                return Err(DV_E_FORMATETC);
            }
            Self::validate_format_meta(fmt)
        }

        fn upsert_payload(&self, cf_format: u16, bytes: Vec<u8>) -> Result<(), Hresult> {
            let mut guard = self.entries.lock().map_err(|_| E_OUTOFMEMORY)?;
            if let Some((_, existing)) = guard.iter_mut().find(|(cf, _)| *cf == cf_format) {
                *existing = bytes;
            } else {
                guard.push((cf_format, bytes));
            }
            Ok(())
        }

        fn list_formats(&self) -> Vec<u16> {
            self.entries
                .lock()
                .map(|g| g.iter().map(|(cf, _)| *cf).collect())
                .unwrap_or_default()
        }
    }

    fn alloc_hglobal_copy(bytes: &[u8]) -> Result<*mut c_void, Hresult> {
        let alloc_size = bytes.len().max(1);
        // SAFETY: Allocates movable zeroed global memory suitable for `STGMEDIUM::hGlobal`.
        let hglobal = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, alloc_size) }
            .map_err(|_| E_OUTOFMEMORY)?;
        // SAFETY: `hglobal` is a valid newly allocated handle.
        let locked = unsafe { GlobalLock(hglobal) };
        if locked.is_null() {
            // SAFETY: Reclaims `hglobal` on lock failure so no memory leaks.
            unsafe {
                let _ = GlobalFree(Some(hglobal));
            }
            return Err(E_OUTOFMEMORY);
        }
        if !bytes.is_empty() {
            // SAFETY: `locked` points to `alloc_size >= bytes.len()` writable bytes.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), locked.cast::<u8>(), bytes.len());
            }
        }
        // SAFETY: Balances `GlobalLock(hglobal)`.
        unsafe {
            let _ = GlobalUnlock(hglobal);
        }
        Ok(hglobal.0)
    }

    unsafe extern "system" fn data_obj_query_interface(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> Hresult {
        if ppv.is_null() {
            return E_POINTER;
        }
        // SAFETY: `ppv` was verified non-null.
        unsafe {
            *ppv = null_mut();
        }
        if this.is_null() || riid.is_null() {
            return E_INVALIDARG;
        }
        // SAFETY: `riid` is a valid non-null GUID pointer.
        let iid = unsafe { *riid };
        if iid == IID_IUNKNOWN || iid == IID_IDATAOBJECT {
            // SAFETY: `this` points to a live `DragDataObject`.
            unsafe {
                data_obj_add_ref(this);
                *ppv = this;
            }
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "system" fn data_obj_add_ref(this: *mut c_void) -> u32 {
        if this.is_null() {
            return 0;
        }
        // SAFETY: `this` points to a live `DragDataObject`.
        let obj = unsafe { &*(this as *const DragDataObject) };
        obj.ref_count.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "system" fn data_obj_release(this: *mut c_void) -> u32 {
        if this.is_null() {
            return 0;
        }
        // SAFETY: `this` points to a live `DragDataObject`.
        let remaining = unsafe {
            let obj = &*(this as *const DragDataObject);
            obj.ref_count.fetch_sub(1, Ordering::AcqRel) - 1
        };
        if remaining == 0 {
            fence(Ordering::Acquire);
            // SAFETY: Refcount reached zero; reclaim heap allocation.
            unsafe {
                drop(Box::from_raw(this as *mut DragDataObject));
            }
        }
        remaining
    }

    unsafe extern "system" fn data_obj_get_data(
        this: *mut c_void,
        pformatetc: *const FormatEtc,
        pmedium: *mut StgMedium,
    ) -> Hresult {
        if this.is_null() || pformatetc.is_null() || pmedium.is_null() {
            return E_INVALIDARG;
        }
        // SAFETY: `pmedium` was verified non-null.
        unsafe {
            *pmedium = StgMedium::empty();
        }
        // SAFETY: `this` and `pformatetc` were verified non-null.
        let (obj, fmt) = unsafe { (&*(this as *const DragDataObject), &*pformatetc) };
        let payload = match obj.clone_payload(fmt) {
            Ok(bytes) => bytes,
            Err(status) => return status,
        };
        match alloc_hglobal_copy(&payload) {
            Ok(hglobal) => {
                // SAFETY: `pmedium` receives ownership of `hglobal`.
                unsafe {
                    *pmedium = StgMedium {
                        tymed: TYMED_HGLOBAL,
                        hglobal,
                        punk_for_release: null_mut(),
                    };
                }
                S_OK
            }
            Err(hr) => hr,
        }
    }

    unsafe extern "system" fn data_obj_get_data_here(
        this: *mut c_void,
        pformatetc: *const FormatEtc,
        pmedium: *mut StgMedium,
    ) -> Hresult {
        if this.is_null() || pformatetc.is_null() || pmedium.is_null() {
            return E_INVALIDARG;
        }
        // SAFETY: All pointers were verified non-null.
        let (obj, fmt, medium) =
            unsafe { (&*(this as *const DragDataObject), &*pformatetc, &*pmedium) };
        if medium.tymed != TYMED_HGLOBAL || medium.hglobal.is_null() {
            return DV_E_TYMED;
        }
        let payload = match obj.clone_payload(fmt) {
            Ok(bytes) => bytes,
            Err(status) => return status,
        };
        let hglobal = HGLOBAL(medium.hglobal);
        // SAFETY: Caller-supplied non-null `TYMED_HGLOBAL` block.
        let cap = unsafe { GlobalSize(hglobal) };
        if cap < payload.len() {
            return STG_E_MEDIUMFULL;
        }
        // SAFETY: Locks caller `hglobal` to copy `payload.len() <= cap` bytes.
        let locked = unsafe { GlobalLock(hglobal) };
        if locked.is_null() {
            return E_OUTOFMEMORY;
        }
        if !payload.is_empty() {
            // SAFETY: `locked` has at least `payload.len()` writable bytes.
            unsafe {
                std::ptr::copy_nonoverlapping(payload.as_ptr(), locked.cast::<u8>(), payload.len());
            }
        }
        // SAFETY: Balances `GlobalLock(hglobal)`.
        unsafe {
            let _ = GlobalUnlock(hglobal);
        }
        S_OK
    }

    unsafe extern "system" fn data_obj_query_get_data(
        this: *mut c_void,
        pformatetc: *const FormatEtc,
    ) -> Hresult {
        if this.is_null() || pformatetc.is_null() {
            return E_INVALIDARG;
        }
        // SAFETY: `this` and `pformatetc` were verified non-null.
        let (obj, fmt) = unsafe { (&*(this as *const DragDataObject), &*pformatetc) };
        match obj.has_payload(fmt) {
            Ok(()) => S_OK,
            Err(status) => status,
        }
    }

    unsafe extern "system" fn data_obj_get_canonical_format_etc(
        _this: *mut c_void,
        pformatetc_in: *const FormatEtc,
        pformatetc_out: *mut FormatEtc,
    ) -> Hresult {
        if pformatetc_out.is_null() {
            return E_POINTER;
        }
        if pformatetc_in.is_null() {
            return E_INVALIDARG;
        }
        // SAFETY: Both descriptors were verified non-null.
        unsafe {
            *pformatetc_out = *pformatetc_in;
            (*pformatetc_out).ptd = null_mut();
        }
        DATA_S_SAMEFORMATETC
    }

    unsafe extern "system" fn data_obj_set_data(
        this: *mut c_void,
        pformatetc: *const FormatEtc,
        pmedium: *const StgMedium,
        frelease: i32,
    ) -> Hresult {
        if this.is_null() || pformatetc.is_null() || pmedium.is_null() {
            return E_INVALIDARG;
        }
        // SAFETY: All pointers were verified non-null.
        let (obj, fmt, medium) =
            unsafe { (&*(this as *const DragDataObject), &*pformatetc, &*pmedium) };
        if medium.tymed != TYMED_HGLOBAL || medium.hglobal.is_null() {
            return DV_E_TYMED;
        }
        let hglobal = HGLOBAL(medium.hglobal);
        // SAFETY: Queries size of caller-supplied `hglobal`.
        let size = unsafe { GlobalSize(hglobal) };
        let mut copied = Vec::with_capacity(size);
        if size > 0 {
            // SAFETY: Locks `hglobal` to snapshot its bytes.
            let locked = unsafe { GlobalLock(hglobal) };
            if locked.is_null() {
                return E_OUTOFMEMORY;
            }
            // SAFETY: `locked` exposes `size` readable bytes while locked.
            let slice = unsafe { std::slice::from_raw_parts(locked.cast::<u8>(), size) };
            copied.extend_from_slice(slice);
            // SAFETY: Balances `GlobalLock(hglobal)`.
            unsafe {
                let _ = GlobalUnlock(hglobal);
            }
        }
        if let Err(hr) = obj.upsert_payload(fmt.cf_format, copied) {
            return hr;
        }
        if frelease != 0 {
            let mut owned = *medium;
            // SAFETY: `fRelease != 0` transfers ownership of `medium`.
            unsafe {
                ReleaseStgMedium(&mut owned);
            }
        }
        S_OK
    }

    unsafe extern "system" fn data_obj_enum_format_etc(
        this: *mut c_void,
        dw_direction: u32,
        ppenum: *mut *mut c_void,
    ) -> Hresult {
        if ppenum.is_null() {
            return E_POINTER;
        }
        // SAFETY: `ppenum` was verified non-null.
        unsafe {
            *ppenum = null_mut();
        }
        if this.is_null() {
            return E_INVALIDARG;
        }
        if dw_direction != DATADIR_GET {
            return E_NOTIMPL;
        }
        // SAFETY: `this` points to a live `DragDataObject`.
        let obj = unsafe { &*(this as *const DragDataObject) };
        let cfs = obj.list_formats();
        let enumerator = FormatEtcEnumerator::new_raw(&cfs, 0);
        // SAFETY: `ppenum` receives a newly refcounted `IEnumFORMATETC`.
        unsafe {
            *ppenum = enumerator.cast();
        }
        S_OK
    }

    unsafe extern "system" fn data_obj_d_advise(
        _this: *mut c_void,
        _pformatetc: *const FormatEtc,
        _advf: u32,
        _p_adv_sink: *mut c_void,
        _pdw_connection: *mut u32,
    ) -> Hresult {
        OLE_E_ADVISENOTSUPPORTED
    }

    unsafe extern "system" fn data_obj_d_unadvise(
        _this: *mut c_void,
        _dw_connection: u32,
    ) -> Hresult {
        OLE_E_ADVISENOTSUPPORTED
    }

    unsafe extern "system" fn data_obj_enum_d_advise(
        _this: *mut c_void,
        ppenum: *mut *mut c_void,
    ) -> Hresult {
        if !ppenum.is_null() {
            // SAFETY: `ppenum` was verified non-null.
            unsafe {
                *ppenum = null_mut();
            }
        }
        OLE_E_ADVISENOTSUPPORTED
    }

    pub fn start_ole_drag(data: &NativeDragData) -> NativeDragOutcome {
        let Some(OleDragPayload {
            primary_cf,
            entries,
            allowed_effects,
        }) = build_ole_entries(data)
        else {
            return NativeDragOutcome::Cancelled;
        };

        // Only enter the modal OLE drag loop if the physical left button is still held.
        // SAFETY: Read-only Win32 key state query.
        if unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON.0)) } >= 0 {
            return NativeDragOutcome::Cancelled;
        }

        let Some(_ole_guard) = OleInitGuard::enter() else {
            return NativeDragOutcome::Unsupported;
        };
        let _drag_guard = ActiveDragGuard::enter();

        // Release mouse capture from the host window so OLE acquires clean drag capture immediately.
        // SAFETY: Releases capture on the calling UI thread if held.
        unsafe {
            let _ = ReleaseCapture();
        }

        let data_obj = ComHandle {
            ptr: DragDataObject::new_raw(entries).cast(),
            release_fn: data_obj_release,
        };
        let drop_source = ComHandle {
            ptr: SimpleDropSource::new_raw().cast(),
            release_fn: drop_source_release,
        };

        let mut effect = 0u32;
        // SAFETY: Both COM interfaces stay alive across `DoDragDrop` while OLE is initialized.
        let hr = unsafe { DoDragDrop(data_obj.ptr, drop_source.ptr, allowed_effects, &mut effect) };
        let outcome = if hr == DRAGDROP_S_DROP && effect != 0 {
            NativeDragOutcome::Accepted
        } else if hr == DRAGDROP_S_CANCEL || hr == DRAGDROP_S_DROP {
            NativeDragOutcome::Cancelled
        } else {
            NativeDragOutcome::Unsupported
        };
        tracing::debug!(
            cf_format = primary_cf,
            allowed_effects,
            hr,
            effect,
            ?outcome,
            "OLE native drag finished"
        );
        outcome
    }

    #[cfg(test)]
    mod tests {
        use std::path::PathBuf;

        use super::*;
        use crate::ole_payload::{
            CF_HDROP, CF_OEMTEXT, CF_TEXT, CF_UNICODETEXT, DROPEFFECT_COPY, DROPEFFECT_LINK,
            DROPEFFECT_MOVE, OLE_ANSI_TEXT_MAX_BYTES, encode_unicode_text,
            should_include_legacy_ansi_formats, win_entries::encode_cf_text,
        };

        #[test]
        fn build_ole_entries_files_and_large_text_rules() {
            let built = build_ole_entries(&NativeDragData::Files(vec![PathBuf::from(
                r"C:\Temp\sample.png",
            )]));
            assert!(built.is_some());
            if let Some(payload) = built {
                assert_eq!(payload.primary_cf, CF_HDROP);
                assert_eq!(payload.allowed_effects, DROPEFFECT_COPY);
            }

            assert!(should_include_legacy_ansi_formats(OLE_ANSI_TEXT_MAX_BYTES));
            assert!(!should_include_legacy_ansi_formats(
                OLE_ANSI_TEXT_MAX_BYTES + 1
            ));
            let large = build_ole_entries(&NativeDragData::Text(
                "x".repeat(OLE_ANSI_TEXT_MAX_BYTES + 1),
            ));
            assert!(large.is_some());
            if let Some(payload) = large {
                assert!(payload.entries.iter().any(|(cf, _)| *cf == CF_UNICODETEXT));
                assert!(!payload.entries.iter().any(|(cf, _)| *cf == CF_TEXT));
                assert!(!payload.entries.iter().any(|(cf, _)| *cf == CF_OEMTEXT));
            }
        }

        #[test]
        fn com_data_object_and_drop_source_satisfy_ole_contract() {
            let encoded = encode_unicode_text("ClipboardX drag");
            let encoded_cf_text = encode_cf_text("ClipboardX drag");
            let data_ptr = DragDataObject::new_raw(vec![
                (CF_UNICODETEXT, encoded.clone()),
                (CF_TEXT, encoded_cf_text),
            ])
            .cast::<c_void>();
            let drop_ptr = SimpleDropSource::new_raw().cast::<c_void>();

            // SAFETY: Exercises our own COM vtables and releases every allocation before returning.
            unsafe {
                let data_vtbl = &*(*(data_ptr as *const *const DataObjectVTable));
                let mut qi_out: *mut c_void = null_mut();
                assert_eq!(
                    (data_vtbl.query_interface)(data_ptr, &IID_IDATAOBJECT, &mut qi_out),
                    S_OK
                );
                assert_eq!(qi_out, data_ptr);
                assert_eq!((data_vtbl.release)(qi_out), 1);

                let text_fmt = FormatEtc {
                    cf_format: CF_UNICODETEXT,
                    ptd: null_mut(),
                    dw_aspect: DVASPECT_CONTENT,
                    lindex: -1,
                    tymed: TYMED_HGLOBAL,
                };
                assert_eq!((data_vtbl.query_get_data)(data_ptr, &text_fmt), S_OK);

                let mut medium = StgMedium::empty();
                assert_eq!((data_vtbl.get_data)(data_ptr, &text_fmt, &mut medium), S_OK);
                let hg = HGLOBAL(medium.hglobal);
                let locked = GlobalLock(hg);
                assert!(!locked.is_null());
                let slice = std::slice::from_raw_parts(locked.cast::<u8>(), encoded.len());
                assert_eq!(slice, encoded.as_slice());
                let _ = GlobalUnlock(hg);
                let _ = GlobalFree(Some(hg));

                let url_built = build_ole_entries(&NativeDragData::Text(
                    "https://github.com/GXSZone/ClipboardX".to_owned(),
                ));
                assert!(url_built.is_some());
                if let Some(payload) = url_built {
                    assert_eq!(
                        payload.allowed_effects,
                        DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK
                    );
                }

                let drop_vtbl = &*(*(drop_ptr as *const *const DropSourceVTable));
                assert_eq!(
                    (drop_vtbl.query_continue_drag)(drop_ptr, 1, MK_LBUTTON),
                    DRAGDROP_S_CANCEL
                );
                assert_eq!(
                    (drop_vtbl.query_continue_drag)(drop_ptr, 0, 0),
                    DRAGDROP_S_DROP
                );
                assert_eq!(
                    (drop_vtbl.query_continue_drag)(drop_ptr, 0, MK_LBUTTON),
                    S_OK
                );
                assert_eq!((drop_vtbl.release)(drop_ptr), 0);
                assert_eq!((data_vtbl.release)(data_ptr), 0);
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use cbx_plat_drag::{NativeDragData, NativeDragOutcome};

    pub fn is_native_drag_active() -> bool {
        false
    }

    pub fn start_ole_drag(_data: &NativeDragData) -> NativeDragOutcome {
        NativeDragOutcome::Unsupported
    }
}

pub use imp::{is_native_drag_active, start_ole_drag};
