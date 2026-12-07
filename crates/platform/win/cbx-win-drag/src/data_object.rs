//! Self-contained COM `IDataObject` vtable implementation supporting `GetData`, `GetDataHere`,
//! `QueryGetData`, `GetCanonicalFormatEtc`, `SetData`, and `EnumFormatEtc`.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering, fence};

use windows::Win32::Foundation::{GlobalFree, HGLOBAL};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};

use crate::com_types::{
    DATA_S_SAMEFORMATETC, DATADIR_GET, DV_E_DVASPECT, DV_E_FORMATETC, DV_E_LINDEX, DV_E_TYMED,
    DVASPECT_CONTENT, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FormatEtc,
    FormatEtcEnumerator, Guid, Hresult, IID_IDATAOBJECT, IID_IUNKNOWN, OLE_E_ADVISENOTSUPPORTED,
    ReleaseStgMedium, S_OK, STG_E_MEDIUMFULL, StgMedium, TYMED_HGLOBAL,
};

#[repr(C)]
pub(crate) struct DataObjectVTable {
    pub(crate) query_interface:
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> Hresult,
    pub(crate) add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    pub(crate) release: unsafe extern "system" fn(*mut c_void) -> u32,
    pub(crate) get_data:
        unsafe extern "system" fn(*mut c_void, *const FormatEtc, *mut StgMedium) -> Hresult,
    pub(crate) get_data_here:
        unsafe extern "system" fn(*mut c_void, *const FormatEtc, *mut StgMedium) -> Hresult,
    pub(crate) query_get_data: unsafe extern "system" fn(*mut c_void, *const FormatEtc) -> Hresult,
    pub(crate) get_canonical_format_etc:
        unsafe extern "system" fn(*mut c_void, *const FormatEtc, *mut FormatEtc) -> Hresult,
    pub(crate) set_data:
        unsafe extern "system" fn(*mut c_void, *const FormatEtc, *const StgMedium, i32) -> Hresult,
    pub(crate) enum_format_etc:
        unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> Hresult,
    pub(crate) d_advise: unsafe extern "system" fn(
        *mut c_void,
        *const FormatEtc,
        u32,
        *mut c_void,
        *mut u32,
    ) -> Hresult,
    pub(crate) d_unadvise: unsafe extern "system" fn(*mut c_void, u32) -> Hresult,
    pub(crate) enum_d_advise: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult,
}

#[repr(C)]
pub(crate) struct DragDataObject {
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
    pub(crate) fn new_raw(entries: Vec<(u16, Vec<u8>)>) -> *mut Self {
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

pub(crate) fn alloc_hglobal_copy(bytes: &[u8]) -> Result<*mut c_void, Hresult> {
    let alloc_size = bytes.len().max(1);
    // SAFETY: `GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, alloc_size)` allocates a zeroed Win32
    // movable global block suitable for transferring ownership inside `STGMEDIUM::hGlobal`.
    let hglobal = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, alloc_size) }
        .map_err(|_| E_OUTOFMEMORY)?;
    // SAFETY: `hglobal` is a valid newly allocated handle from `GlobalAlloc`.
    let locked = unsafe { GlobalLock(hglobal) };
    if locked.is_null() {
        // SAFETY: Reclaim `hglobal` on lock failure so no global memory leaks.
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
    // SAFETY: Balances `GlobalLock(hglobal)` before transferring `hglobal` to the caller.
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
    // SAFETY: `ppv` was checked non-null.
    unsafe {
        *ppv = null_mut();
    }
    if this.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: `riid` is a valid non-null GUID pointer.
    let iid = unsafe { *riid };
    if iid == IID_IUNKNOWN || iid == IID_IDATAOBJECT {
        // SAFETY: `this` is a valid `DragDataObject`.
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

pub(crate) unsafe extern "system" fn data_obj_release(this: *mut c_void) -> u32 {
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
        // SAFETY: Refcount reached 0; reclaim `Box` allocation cleanly.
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
    // SAFETY: `pmedium` was checked non-null; initialize out-struct before writing.
    unsafe {
        *pmedium = StgMedium::empty();
    }
    // SAFETY: `this` and `pformatetc` were checked non-null.
    let (obj, fmt) = unsafe { (&*(this as *const DragDataObject), &*pformatetc) };
    let payload = match obj.clone_payload(fmt) {
        Ok(bytes) => bytes,
        Err(status) => return status,
    };
    match alloc_hglobal_copy(&payload) {
        Ok(hglobal) => {
            // SAFETY: `pmedium` is valid; transfers ownership of `hglobal` with `pUnkForRelease = NULL`.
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
    // SAFETY: All three pointers were checked non-null.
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
    // SAFETY: `hglobal` is a caller-supplied non-null `TYMED_HGLOBAL` block.
    let cap = unsafe { GlobalSize(hglobal) };
    if cap < payload.len() {
        return STG_E_MEDIUMFULL;
    }
    // SAFETY: Locks `hglobal` to copy `payload.len() <= cap` bytes into caller storage.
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
    // SAFETY: Pairs `GlobalLock(hglobal)` without freeing caller-owned handle.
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
    // SAFETY: `this` and `pformatetc` were checked non-null.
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
    // SAFETY: Both descriptors were checked non-null; copies input and clears `ptd` per COM spec.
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
    // SAFETY: All pointers were checked non-null.
    let (obj, fmt, medium) =
        unsafe { (&*(this as *const DragDataObject), &*pformatetc, &*pmedium) };
    if medium.tymed != TYMED_HGLOBAL || medium.hglobal.is_null() {
        return DV_E_TYMED;
    }
    let hglobal = HGLOBAL(medium.hglobal);
    // SAFETY: `hglobal` is a non-null `TYMED_HGLOBAL` provided by the caller.
    let size = unsafe { GlobalSize(hglobal) };
    let mut copied = Vec::with_capacity(size);
    if size > 0 {
        // SAFETY: Lock `hglobal` to snapshot its bytes before releasing or returning.
        let locked = unsafe { GlobalLock(hglobal) };
        if locked.is_null() {
            return E_OUTOFMEMORY;
        }
        // SAFETY: `locked` exposes `size` readable bytes while locked.
        let slice = unsafe { std::slice::from_raw_parts(locked.cast::<u8>(), size) };
        copied.extend_from_slice(slice);
        // SAFETY: Pairs `GlobalLock(hglobal)`.
        unsafe {
            let _ = GlobalUnlock(hglobal);
        }
    }
    if let Err(hr) = obj.upsert_payload(fmt.cf_format, copied) {
        return hr;
    }
    if frelease != 0 {
        let mut owned = *medium;
        // SAFETY: `fRelease != 0` transfers ownership of `medium` to `SetData`; release cleanly.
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
    // SAFETY: `ppenum` was checked non-null.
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
    // SAFETY: `ppenum` is valid and receives a newly refcounted `IEnumFORMATETC`.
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

unsafe extern "system" fn data_obj_d_unadvise(_this: *mut c_void, _dw_connection: u32) -> Hresult {
    OLE_E_ADVISENOTSUPPORTED
}

unsafe extern "system" fn data_obj_enum_d_advise(
    _this: *mut c_void,
    ppenum: *mut *mut c_void,
) -> Hresult {
    if !ppenum.is_null() {
        // SAFETY: `ppenum` was checked non-null.
        unsafe {
            *ppenum = null_mut();
        }
    }
    OLE_E_ADVISENOTSUPPORTED
}

#[cfg(test)]
mod tests {
    use cbx_plat_drag::encode_unicode_text;

    use super::*;
    use crate::com_types::{
        CF_HDROP, CF_TEXT, CF_UNICODETEXT, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP,
        DRAGDROP_S_USEDEFAULTCURSORS, DROPEFFECT_COPY, DropSourceVTable, EnumFormatEtcVTable,
        MK_LBUTTON, MK_RBUTTON, S_FALSE, SimpleDropSource,
    };
    use crate::win_drag::encode_cf_text;

    #[test]
    fn windows_com_data_object_and_drop_source_satisfy_ole_contract() {
        let encoded = encode_unicode_text("ClipboardX 拖出");
        let encoded_cf_text = encode_cf_text("ClipboardX 拖出");
        let data_ptr = DragDataObject::new_raw(vec![
            (CF_UNICODETEXT, encoded.clone()),
            (CF_TEXT, encoded_cf_text),
        ])
        .cast::<c_void>();
        let drop_ptr = SimpleDropSource::new_raw().cast::<c_void>();

        // SAFETY: Exercises our own COM vtables (`IUnknown`, `IDataObject`, `IEnumFORMATETC`,
        // `IDropSource`) and releases every interface and `HGLOBAL` before returning.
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

            let lindex_zero_fmt = FormatEtc {
                lindex: 0,
                ..text_fmt
            };
            assert_eq!((data_vtbl.query_get_data)(data_ptr, &lindex_zero_fmt), S_OK);

            let bad_lindex_fmt = FormatEtc {
                lindex: 1,
                ..text_fmt
            };
            assert_eq!(
                (data_vtbl.query_get_data)(data_ptr, &bad_lindex_fmt),
                DV_E_LINDEX
            );

            let wrong_fmt = FormatEtc {
                cf_format: CF_HDROP,
                ..text_fmt
            };
            assert_eq!(
                (data_vtbl.query_get_data)(data_ptr, &wrong_fmt),
                DV_E_FORMATETC
            );

            let mut medium = StgMedium::empty();
            assert_eq!((data_vtbl.get_data)(data_ptr, &text_fmt, &mut medium), S_OK);
            assert_eq!(medium.tymed, TYMED_HGLOBAL);
            assert!(!medium.hglobal.is_null());

            let hglobal = HGLOBAL(medium.hglobal);
            let locked = GlobalLock(hglobal);
            assert!(!locked.is_null());
            let slice = std::slice::from_raw_parts(locked.cast::<u8>(), encoded.len());
            assert_eq!(slice, encoded.as_slice());
            let _ = GlobalUnlock(hglobal);
            let _ = GlobalFree(Some(hglobal));

            let mut enum_ptr: *mut c_void = null_mut();
            assert_eq!(
                (data_vtbl.enum_format_etc)(data_ptr, DATADIR_GET, &mut enum_ptr),
                S_OK
            );
            assert!(!enum_ptr.is_null());
            let enum_vtbl = &*(*(enum_ptr as *const *const EnumFormatEtcVTable));
            let mut fetched_fmt = wrong_fmt;
            let mut fetched = 0u32;
            assert_eq!(
                (enum_vtbl.next)(enum_ptr, 1, &mut fetched_fmt, &mut fetched),
                S_OK
            );
            assert_eq!(fetched, 1);
            assert_eq!(fetched_fmt.cf_format, CF_UNICODETEXT);
            assert_eq!(
                (enum_vtbl.next)(enum_ptr, 1, &mut fetched_fmt, &mut fetched),
                S_OK
            );
            assert_eq!(fetched, 1);
            assert_eq!(fetched_fmt.cf_format, CF_TEXT);
            assert_eq!(
                (enum_vtbl.next)(enum_ptr, 1, &mut fetched_fmt, &mut fetched),
                S_FALSE
            );
            assert_eq!(fetched, 0);
            assert_eq!((enum_vtbl.reset)(enum_ptr), S_OK);
            assert_eq!(
                (enum_vtbl.next)(enum_ptr, 1, &mut fetched_fmt, &mut fetched),
                S_OK
            );
            assert_eq!(fetched, 1);
            assert_eq!((enum_vtbl.release)(enum_ptr), 0);

            let mut canonical = FormatEtc {
                cf_format: 0,
                ptd: data_ptr,
                dw_aspect: 0,
                lindex: 0,
                tymed: 0,
            };
            assert_eq!(
                (data_vtbl.get_canonical_format_etc)(data_ptr, std::ptr::null(), &mut canonical),
                E_INVALIDARG
            );
            assert_eq!(
                (data_vtbl.get_canonical_format_etc)(data_ptr, &text_fmt, &mut canonical),
                DATA_S_SAMEFORMATETC
            );
            assert_eq!(canonical.cf_format, CF_UNICODETEXT);
            assert!(canonical.ptd.is_null());

            let here_hglobal = alloc_hglobal_copy(&vec![0u8; encoded.len() + 8]);
            assert!(here_hglobal.is_ok());
            if let Ok(raw_here) = here_hglobal {
                let mut here_medium = StgMedium {
                    tymed: TYMED_HGLOBAL,
                    hglobal: raw_here,
                    punk_for_release: null_mut(),
                };
                assert_eq!(
                    (data_vtbl.get_data_here)(data_ptr, &text_fmt, &mut here_medium),
                    S_OK
                );
                let hg = HGLOBAL(raw_here);
                let locked = GlobalLock(hg);
                assert!(!locked.is_null());
                let slice = std::slice::from_raw_parts(locked.cast::<u8>(), encoded.len());
                assert_eq!(slice, encoded.as_slice());
                let _ = GlobalUnlock(hg);
                let _ = GlobalFree(Some(hg));
            }

            let custom_cf: u16 = 0xC123;
            let custom_bytes = [1u8, 2, 3, 4];
            let set_hglobal = alloc_hglobal_copy(&custom_bytes);
            assert!(set_hglobal.is_ok());
            if let Ok(raw_set) = set_hglobal {
                let custom_fmt = FormatEtc {
                    cf_format: custom_cf,
                    ..text_fmt
                };
                let set_medium = StgMedium {
                    tymed: TYMED_HGLOBAL,
                    hglobal: raw_set,
                    punk_for_release: null_mut(),
                };
                assert_eq!(
                    (data_vtbl.set_data)(data_ptr, &custom_fmt, &set_medium, 1),
                    S_OK
                );
                assert_eq!((data_vtbl.query_get_data)(data_ptr, &custom_fmt), S_OK);
                let mut read_back = StgMedium::empty();
                assert_eq!(
                    (data_vtbl.get_data)(data_ptr, &custom_fmt, &mut read_back),
                    S_OK
                );
                let hg = HGLOBAL(read_back.hglobal);
                let locked = GlobalLock(hg);
                assert!(!locked.is_null());
                let slice = std::slice::from_raw_parts(locked.cast::<u8>(), custom_bytes.len());
                assert_eq!(slice, &custom_bytes);
                let _ = GlobalUnlock(hg);
                let _ = GlobalFree(Some(hg));
            }

            let drop_vtbl = &*(*(drop_ptr as *const *const DropSourceVTable));
            assert_eq!(
                (drop_vtbl.query_continue_drag)(drop_ptr, 1, MK_LBUTTON),
                DRAGDROP_S_CANCEL
            );
            assert_eq!(
                (drop_vtbl.query_continue_drag)(drop_ptr, 0, MK_LBUTTON | MK_RBUTTON),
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
            assert_eq!(
                (drop_vtbl.give_feedback)(drop_ptr, DROPEFFECT_COPY),
                DRAGDROP_S_USEDEFAULTCURSORS
            );

            assert_eq!((drop_vtbl.release)(drop_ptr), 0);
            assert_eq!((data_vtbl.release)(data_ptr), 0);
        }
    }
}
