//! Regression coverage for `IDataObject::SetData` honoring `fRelease` ownership transfer on
//! every exit path, so a rejected or failed call never leaks the caller's `STGMEDIUM`.

use cbx_platform_shared::encode_unicode_text;

use super::*;

fn alloc_medium(bytes: &[u8]) -> (HGLOBAL, StgMedium) {
    // SAFETY: Allocates a zeroed movable block sized to hold `bytes`.
    let allocated = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len().max(1)) };
    let Ok(hglobal) = allocated else {
        // Allocation failure surfaces through the live-size assertions below.
        return (HGLOBAL::default(), StgMedium::empty());
    };
    // SAFETY: `hglobal` is a live allocation owned by this test.
    let locked = unsafe { GlobalLock(hglobal) };
    assert!(!locked.is_null());
    // SAFETY: The block has at least `bytes.len()` bytes and stays locked for the copy.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), locked.cast::<u8>(), bytes.len());
        let _ = GlobalUnlock(hglobal);
    }
    (
        hglobal,
        StgMedium {
            tymed: TYMED_HGLOBAL,
            hglobal: hglobal.0,
            punk_for_release: null_mut(),
        },
    )
}

fn live_size(hglobal: HGLOBAL) -> usize {
    // SAFETY: Querying the size of a handle is always valid; a released handle reports 0.
    unsafe { GlobalSize(hglobal) }
}

#[test]
fn counterexample_set_data_releases_transferred_medium_on_failure_and_success() {
    let payload = encode_unicode_text("set-data-payload");
    let fmt = FormatEtc {
        cf_format: CF_UNICODETEXT,
        ptd: null_mut(),
        dw_aspect: DVASPECT_CONTENT,
        lindex: -1,
        tymed: TYMED_HGLOBAL,
    };

    // SAFETY: Exercises ClipboardX's own `IDataObject` vtable; every object is released below.
    unsafe {
        // 1. Failed SetData (poisoned payload store -> E_OUTOFMEMORY) with fRelease = 1 must
        //    still release the caller's medium instead of leaking the HGLOBAL.
        let poisoned_ptr = DragDataObject::new_raw(Vec::new());
        let poisoned = &*poisoned_ptr;
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = poisoned.entries.lock().unwrap_or_else(|p| p.into_inner());
            std::panic::resume_unwind(Box::new("poison entries"));
        }));
        assert!(
            poisoned.entries.lock().is_err(),
            "payload store must be poisoned"
        );
        let (leak_probe, medium) = alloc_medium(&payload);
        assert_eq!(live_size(leak_probe), payload.len().max(1));
        let vtbl = &*(*(poisoned_ptr as *const *const DataObjectVTable));
        assert_eq!(
            (vtbl.set_data)(poisoned_ptr.cast(), &fmt, &medium, 1),
            E_OUTOFMEMORY
        );
        assert_eq!(
            live_size(leak_probe),
            0,
            "failed SetData with fRelease = 1 must release the transferred medium"
        );
        let _ = (vtbl.release)(poisoned_ptr.cast());

        // 2. Successful SetData with fRelease = 1 stores the bytes and releases the medium once.
        let ok_ptr = DragDataObject::new_raw(Vec::new());
        let (owned, medium) = alloc_medium(&payload);
        let vtbl = &*(*(ok_ptr as *const *const DataObjectVTable));
        assert_eq!((vtbl.set_data)(ok_ptr.cast(), &fmt, &medium, 1), S_OK);
        assert_eq!(
            live_size(owned),
            0,
            "success path must release exactly once"
        );
        let stored = (*ok_ptr).list_formats();
        assert_eq!(stored, vec![CF_UNICODETEXT]);
        let mut out = StgMedium::empty();
        assert_eq!((vtbl.get_data)(ok_ptr.cast(), &fmt, &mut out), S_OK);
        assert!(!out.hglobal.is_null());
        let _ = GlobalFree(Some(HGLOBAL(out.hglobal)));
        let _ = (vtbl.release)(ok_ptr.cast());

        // 3. fRelease = 0 keeps ownership with the caller: the handle stays valid until the
        //    caller frees it.
        let keep_ptr = DragDataObject::new_raw(Vec::new());
        let (kept, medium) = alloc_medium(&payload);
        let vtbl = &*(*(keep_ptr as *const *const DataObjectVTable));
        assert_eq!((vtbl.set_data)(keep_ptr.cast(), &fmt, &medium, 0), S_OK);
        assert_eq!(
            live_size(kept),
            payload.len().max(1),
            "fRelease = 0 must not release the caller's medium"
        );
        let _ = GlobalFree(Some(kept));
        let _ = (vtbl.release)(keep_ptr.cast());

        // 4. A null format pointer with fRelease = 1 fails with E_INVALIDARG and still releases.
        let null_fmt_ptr = DragDataObject::new_raw(Vec::new());
        let (arg_probe, medium) = alloc_medium(&payload);
        let vtbl = &*(*(null_fmt_ptr as *const *const DataObjectVTable));
        assert_eq!(
            (vtbl.set_data)(null_fmt_ptr.cast(), null_mut::<FormatEtc>(), &medium, 1,),
            E_INVALIDARG
        );
        assert_eq!(live_size(arg_probe), 0, "rejected call must release");
        let _ = (vtbl.release)(null_fmt_ptr.cast());
    }
}
