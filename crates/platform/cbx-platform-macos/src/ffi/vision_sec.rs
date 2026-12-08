//! Carbon Secure Event Input detection, Security code-signing `TeamIdentifier` probe,
//! CoreFoundation / `osascript` confirmation alerts, and Darwin `renamex_np` directory swaps.

use std::ffi::{CString, c_char, c_void};
use std::io;
use std::path::Path;
use std::process::Command;
use std::ptr::null;

use super::ax_cg::{CFDictionaryGetValue, CfGuard, cf_str, cfstring_to_rust};

const K_SEC_CS_DEFAULT_FLAGS: u32 = 0;
const K_SEC_CS_SIGNING_INFORMATION: u32 = 1 << 1;
const ERR_SEC_SUCCESS: i32 = 0;

const OSASCRIPT_ALERT_SOURCE: &str = r#"on run argv
    set dlgTitle to item 1 of argv
    set dlgMsg to item 2 of argv
    set confirmBtn to item 3 of argv
    set res to display alert dlgTitle message dlgMsg as warning buttons {"OK", confirmBtn} default button 1
    if button returned of res is confirmBtn then
        return "confirm"
    end if
    return "dismiss"
end run"#;

#[cfg_attr(target_vendor = "apple", link(name = "Carbon", kind = "framework"))]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

#[cfg_attr(
    target_vendor = "apple",
    link(name = "CoreFoundation", kind = "framework")
)]
unsafe extern "C" {
    fn CFUserNotificationDisplayAlert(
        timeout: f64,
        flags: usize,
        icon_url: *const c_void,
        sound_url: *const c_void,
        localization_url: *const c_void,
        title: *const c_void,
        message: *const c_void,
        default_button: *const c_void,
        alternate_button: *const c_void,
        other_button: *const c_void,
        response: *mut usize,
    ) -> i32;
}

#[cfg_attr(target_vendor = "apple", link(name = "Security", kind = "framework"))]
unsafe extern "C" {
    static kSecCodeInfoTeamIdentifier: *const c_void;
    fn SecCodeCopySelf(flags: u32, self_code: *mut *const c_void) -> i32;
    fn SecCodeCopyStaticCode(
        code: *const c_void,
        flags: u32,
        static_code: *mut *const c_void,
    ) -> i32;
    fn SecCodeCopySigningInformation(
        code: *const c_void,
        flags: u32,
        information: *mut *const c_void,
    ) -> i32;
}

unsafe extern "C" {
    fn renamex_np(from: *const c_char, to: *const c_char, flags: u32) -> i32;
}

pub(crate) fn is_secure_event_input_active() -> bool {
    // SAFETY: `IsSecureEventInputEnabled` is a thread-safe, read-only Carbon query.
    unsafe { IsSecureEventInputEnabled() != 0 }
}

/// Probes the running binary's code-signing dictionary for a stable developer `TeamIdentifier`.
///
/// Fail-closed: returns `None` on ad-hoc signatures, unsigned binaries, or any Security framework
/// error so ad-hoc upgrades never trigger repeated macOS Keychain password prompts.
pub(crate) fn query_process_team_identifier() -> Option<String> {
    let mut code_raw: *const c_void = null();
    // SAFETY: `SecCodeCopySelf` writes an owned `SecCodeRef` into `code_raw` on `errSecSuccess`.
    let status = unsafe { SecCodeCopySelf(K_SEC_CS_DEFAULT_FLAGS, &mut code_raw) };
    if status != ERR_SEC_SUCCESS {
        return None;
    }
    // SAFETY: `code_raw` was created by `SecCodeCopySelf` under the CoreFoundation Copy Rule.
    let code = unsafe { CfGuard::from_owned(code_raw) }?;

    let mut static_code_raw: *const c_void = null();
    // SAFETY: `code` is a valid live `SecCodeRef`; `static_code_raw` follows the Copy Rule.
    let static_status = unsafe {
        SecCodeCopyStaticCode(code.as_ptr(), K_SEC_CS_DEFAULT_FLAGS, &mut static_code_raw)
    };
    if static_status != ERR_SEC_SUCCESS {
        return None;
    }
    // SAFETY: `static_code_raw` was created by `SecCodeCopyStaticCode` under the Copy Rule.
    let static_code = unsafe { CfGuard::from_owned(static_code_raw) }?;

    let mut info_raw: *const c_void = null();
    // SAFETY: `static_code` is a valid live `SecStaticCodeRef`; `K_SEC_CS_SIGNING_INFORMATION`
    // populates `kSecCodeInfoTeamIdentifier` into an owned `CFDictionaryRef`.
    let info_status = unsafe {
        SecCodeCopySigningInformation(
            static_code.as_ptr(),
            K_SEC_CS_SIGNING_INFORMATION,
            &mut info_raw,
        )
    };
    if info_status != ERR_SEC_SUCCESS {
        return None;
    }
    // SAFETY: `info_raw` was created by `SecCodeCopySigningInformation` under the Copy Rule.
    let info = unsafe { CfGuard::from_owned(info_raw) }?;

    // SAFETY: `kSecCodeInfoTeamIdentifier` is an immutable `CFStringRef` symbol exported by
    // `Security.framework`; `CFDictionaryGetValue` follows the Get Rule (borrowed while `info` lives).
    let team_val = unsafe {
        let key = kSecCodeInfoTeamIdentifier;
        if key.is_null() {
            return None;
        }
        CFDictionaryGetValue(info.as_ptr(), key)
    };
    cfstring_to_rust(team_val).filter(|id| !id.contains('\u{FFFD}'))
}

pub(crate) fn try_darwin_renamex_swap(a: &Path, b: &Path, swap_flag: u32) -> io::Result<()> {
    let from = CString::new(a.as_os_str().as_encoded_bytes())?;
    let to = CString::new(b.as_os_str().as_encoded_bytes())?;
    // SAFETY: Both `from` and `to` are NUL-terminated C strings valid across `renamex_np`.
    if unsafe { renamex_np(from.as_ptr(), to.as_ptr(), swap_flag) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn run_osascript_confirm_fallback(
    title: &str,
    message: &str,
    confirm_label: &str,
) -> io::Result<bool> {
    let output = Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(OSASCRIPT_ALERT_SOURCE)
        .arg(title)
        .arg(message)
        .arg(confirm_label)
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "osascript alert failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim() == "confirm")
}

pub(crate) fn show_confirm_dialog(
    title: &str,
    message: &str,
    confirm_label: &str,
) -> io::Result<bool> {
    const CAUTION_ALERT_LEVEL: usize = 2;
    const RESPONSE_MASK: usize = 3;
    const ALTERNATE_RESPONSE: usize = 1;

    if let (Some(cf_title), Some(cf_msg), Some(cf_confirm)) =
        (cf_str(title), cf_str(message), cf_str(confirm_label))
    {
        let mut response: usize = 0;
        // SAFETY: The three owned `CFStringRef`s and writable `response` out-parameter remain
        // valid throughout the synchronous `CFUserNotificationDisplayAlert` call.
        let status = unsafe {
            CFUserNotificationDisplayAlert(
                0.0,
                CAUTION_ALERT_LEVEL,
                null(),
                null(),
                null(),
                cf_title.as_ptr(),
                cf_msg.as_ptr(),
                null(),
                cf_confirm.as_ptr(),
                null(),
                &mut response,
            )
        };
        if status == 0 {
            return Ok((response & RESPONSE_MASK) == ALTERNATE_RESPONSE);
        }
    }

    run_osascript_confirm_fallback(title, message, confirm_label)
}
