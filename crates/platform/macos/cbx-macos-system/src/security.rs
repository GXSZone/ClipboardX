//! macOS code-signing `TeamIdentifier` detection, `SecretStorePolicy` classification,
//! Accessibility trust probe, and Fail-Closed Keychain secret storage.

use cbx_model::SecretStorePolicy;

/// Classifies the macOS secret store policy from the binary's Apple Developer `TeamIdentifier`.
///
/// Signed builds with a stable `TeamIdentifier` survive upgrades without repeated Keychain ACL
/// prompts; ad-hoc or unsigned builds change `cdhash` on every rebuild and use local `0o600`
/// storage with Keychain migration fallback.
pub fn classify_macos_secret_store_policy(team_identifier: Option<&str>) -> SecretStorePolicy {
    match team_identifier.map(str::trim) {
        Some(id) if !id.is_empty() => SecretStorePolicy::OsKeyring,
        _ => SecretStorePolicy::LocalProtectedFileWithKeyringMigration,
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::{CStr, c_char, c_void};
    use std::ptr::null;
    use std::sync::OnceLock;

    use cbx_model::{PlatformCapabilities, PlatformError, SecretStorePolicy};
    use keyring::Entry;
    use zeroize::Zeroizing;

    use super::classify_macos_secret_store_policy;

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_SEC_CS_DEFAULT_FLAGS: u32 = 0;
    const K_SEC_CS_SIGNING_INFORMATION: u32 = 1 << 1;
    const ERR_SEC_SUCCESS: i32 = 0;

    #[cfg_attr(
        target_vendor = "apple",
        link(name = "ApplicationServices", kind = "framework")
    )]
    unsafe extern "C" {
        fn AXIsProcessTrusted() -> bool;
    }

    #[cfg_attr(
        target_vendor = "apple",
        link(name = "CoreFoundation", kind = "framework")
    )]
    unsafe extern "C" {
        fn CFRelease(cf: *const c_void);
        fn CFGetTypeID(cf: *const c_void) -> usize;
        fn CFStringGetTypeID() -> usize;
        fn CFStringGetLength(the_string: *const c_void) -> isize;
        fn CFStringGetCString(
            the_string: *const c_void,
            buffer: *mut c_char,
            buffer_size: isize,
            encoding: u32,
        ) -> bool;
        fn CFDictionaryGetValue(the_dict: *const c_void, key: *const c_void) -> *const c_void;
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

    struct CfGuard(*const c_void);

    impl CfGuard {
        unsafe fn from_owned(ptr: *const c_void) -> Option<Self> {
            if ptr.is_null() { None } else { Some(Self(ptr)) }
        }

        fn as_ptr(&self) -> *const c_void {
            self.0
        }
    }

    impl Drop for CfGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: Releases the uniquely owned CoreFoundation reference.
                unsafe {
                    CFRelease(self.0);
                }
                self.0 = null();
            }
        }
    }

    fn query_process_team_identifier() -> Option<String> {
        let mut code_raw: *const c_void = null();
        // SAFETY: `SecCodeCopySelf` writes an owned `SecCodeRef` on `errSecSuccess`.
        let status = unsafe { SecCodeCopySelf(K_SEC_CS_DEFAULT_FLAGS, &mut code_raw) };
        if status != ERR_SEC_SUCCESS {
            return None;
        }
        // SAFETY: `code_raw` is owned under the CoreFoundation Copy Rule.
        let code = unsafe { CfGuard::from_owned(code_raw) }?;

        let mut static_raw: *const c_void = null();
        // SAFETY: `code` is a valid live `SecCodeRef`.
        let static_status = unsafe {
            SecCodeCopyStaticCode(code.as_ptr(), K_SEC_CS_DEFAULT_FLAGS, &mut static_raw)
        };
        if static_status != ERR_SEC_SUCCESS {
            return None;
        }
        // SAFETY: `static_raw` is owned under the CoreFoundation Copy Rule.
        let static_code = unsafe { CfGuard::from_owned(static_raw) }?;

        let mut info_raw: *const c_void = null();
        // SAFETY: `static_code` is a valid live `SecStaticCodeRef`.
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
        // SAFETY: `info_raw` is owned under the CoreFoundation Copy Rule.
        let info = unsafe { CfGuard::from_owned(info_raw) }?;

        // SAFETY: `kSecCodeInfoTeamIdentifier` is an immutable exported `CFStringRef` symbol;
        // `CFDictionaryGetValue` returns a borrowed pointer valid for the lifetime of `info`.
        let team_val = unsafe {
            let key = kSecCodeInfoTeamIdentifier;
            if key.is_null() {
                return None;
            }
            CFDictionaryGetValue(info.as_ptr(), key)
        };
        if team_val.is_null() {
            return None;
        }

        // SAFETY: Verifies `team_val` is a `CFString` before copying UTF-8 into a stack buffer.
        unsafe {
            if CFGetTypeID(team_val) != CFStringGetTypeID() || CFStringGetLength(team_val) <= 0 {
                return None;
            }
            const BUF_LEN: usize = 128;
            let mut buf = [0u8; BUF_LEN];
            if !CFStringGetCString(
                team_val,
                buf.as_mut_ptr().cast::<c_char>(),
                BUF_LEN as isize,
                K_CF_STRING_ENCODING_UTF8,
            ) {
                return None;
            }
            let cstr = CStr::from_ptr(buf.as_ptr().cast::<c_char>());
            let trimmed = cstr.to_str().ok()?.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
    }

    pub fn probe_secret_policy() -> SecretStorePolicy {
        static POLICY: OnceLock<SecretStorePolicy> = OnceLock::new();
        *POLICY.get_or_init(|| {
            let team_id = query_process_team_identifier();
            let policy = classify_macos_secret_store_policy(team_id.as_deref());
            tracing::debug!(
                has_team_identifier = team_id.is_some(),
                ?policy,
                "resolved macOS secret store policy from code signing identity"
            );
            policy
        })
    }

    pub fn detect_capabilities() -> PlatformCapabilities {
        // SAFETY: `AXIsProcessTrusted` is a lock-free macOS Accessibility query.
        let ax_trusted = unsafe { AXIsProcessTrusted() };
        PlatformCapabilities::macos_cocoa(ax_trusted)
            .with_secret_store_policy(probe_secret_policy())
    }

    pub fn read_keyring_secret(
        service: &str,
        account: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, PlatformError> {
        let entry = Entry::new(service, account)
            .map_err(|e| PlatformError::KeyringUnavailable(e.to_string()))?;
        match entry.get_secret() {
            Ok(bytes) => Ok(Some(Zeroizing::new(bytes))),
            Err(keyring::Error::NoEntry) => Ok(None),
            // Fail-Closed: any Keychain I/O, denial, or lock error must return Err.
            Err(err) => Err(PlatformError::KeyringUnavailable(err.to_string())),
        }
    }

    pub fn write_keyring_secret(
        service: &str,
        account: &str,
        secret: &[u8],
    ) -> Result<(), PlatformError> {
        let entry = Entry::new(service, account)
            .map_err(|e| PlatformError::KeyringUnavailable(e.to_string()))?;
        entry
            .set_secret(secret)
            .map_err(|e| PlatformError::KeyringUnavailable(e.to_string()))
    }

    pub fn delete_keyring_secret(service: &str, account: &str) -> Result<(), PlatformError> {
        let entry = Entry::new(service, account)
            .map_err(|e| PlatformError::KeyringUnavailable(e.to_string()))?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(PlatformError::KeyringUnavailable(err.to_string())),
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use cbx_model::{PlatformCapabilities, PlatformError, SecretStorePolicy};
    use zeroize::Zeroizing;

    pub fn probe_secret_policy() -> SecretStorePolicy {
        SecretStorePolicy::LocalProtectedFileWithKeyringMigration
    }

    pub fn detect_capabilities() -> PlatformCapabilities {
        PlatformCapabilities::macos_cocoa(false)
    }

    pub fn read_keyring_secret(
        _service: &str,
        _account: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, PlatformError> {
        Err(PlatformError::KeyringUnavailable(
            "macOS Keychain requires macOS host".to_owned(),
        ))
    }

    pub fn write_keyring_secret(
        _service: &str,
        _account: &str,
        _secret: &[u8],
    ) -> Result<(), PlatformError> {
        Err(PlatformError::KeyringUnavailable(
            "macOS Keychain requires macOS host".to_owned(),
        ))
    }

    pub fn delete_keyring_secret(_service: &str, _account: &str) -> Result<(), PlatformError> {
        Ok(())
    }
}

pub(crate) use imp::{
    delete_keyring_secret, detect_capabilities, probe_secret_policy, read_keyring_secret,
    write_keyring_secret,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn team_identifier_selects_keyring_and_adhoc_selects_local_protected_file() {
        assert_eq!(
            classify_macos_secret_store_policy(Some("ABCDE12345")),
            SecretStorePolicy::OsKeyring
        );
        assert_eq!(
            classify_macos_secret_store_policy(Some("  TEAM99  ")),
            SecretStorePolicy::OsKeyring
        );
        assert_eq!(
            classify_macos_secret_store_policy(Some("")),
            SecretStorePolicy::LocalProtectedFileWithKeyringMigration
        );
        assert_eq!(
            classify_macos_secret_store_policy(None),
            SecretStorePolicy::LocalProtectedFileWithKeyringMigration
        );
    }
}
