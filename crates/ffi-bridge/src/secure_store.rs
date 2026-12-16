use std::path::Path;

const VAULT_FILE_NAME: &str = "cloud_tokens.vault";

#[cfg(windows)]
mod imp {
    use core::ffi::c_void;
    use std::ptr;

    #[repr(C)]
    struct CryptIntegerBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(
            p_data_in: *const CryptIntegerBlob,
            sz_data_descr: *const u16,
            p_optional_entropy: *const CryptIntegerBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut CryptIntegerBlob,
        ) -> i32;

        fn CryptUnprotectData(
            p_data_in: *const CryptIntegerBlob,
            ppsz_data_descr: *mut *mut u16,
            p_optional_entropy: *const CryptIntegerBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut CryptIntegerBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
        fn GetLastError() -> u32;
    }

    pub fn protect_bytes(plain: &[u8]) -> Result<Vec<u8>, String> {
        if plain.is_empty() {
            return Ok(Vec::new());
        }
        let len = u32::try_from(plain.len())
            .map_err(|_| "DPAPI input exceeds u32::MAX bytes".to_string())?;
        let in_blob = CryptIntegerBlob {
            cb_data: len,
            pb_data: plain.as_ptr() as *mut u8,
        };
        let mut out_blob = CryptIntegerBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };

        // SAFETY: `in_blob` points to valid `plain` bytes for the duration of the call,
        // `out_blob` is stack-allocated output storage, and any returned buffer is freed via `LocalFree`.
        let ok = unsafe {
            CryptProtectData(
                &in_blob,
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            return Err(format!("CryptProtectData failed with Win32 error {err}"));
        }

        if out_blob.pb_data.is_null() {
            return Ok(Vec::new());
        }

        let out = unsafe {
            let slice = std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize);
            let vec = slice.to_vec();
            LocalFree(out_blob.pb_data.cast());
            vec
        };
        Ok(out)
    }

    pub fn unprotect_bytes(cipher: &[u8]) -> Result<Vec<u8>, String> {
        if cipher.is_empty() {
            return Ok(Vec::new());
        }
        let len = u32::try_from(cipher.len())
            .map_err(|_| "DPAPI ciphertext exceeds u32::MAX bytes".to_string())?;
        let in_blob = CryptIntegerBlob {
            cb_data: len,
            pb_data: cipher.as_ptr() as *mut u8,
        };
        let mut out_blob = CryptIntegerBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };

        // SAFETY: `in_blob` points to valid `cipher` bytes for the duration of the call,
        // `out_blob` is stack-allocated output storage, and any returned buffer is freed via `LocalFree`.
        let ok = unsafe {
            CryptUnprotectData(
                &in_blob,
                ptr::null_mut(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            return Err(format!("CryptUnprotectData failed with Win32 error {err}"));
        }

        if out_blob.pb_data.is_null() {
            return Ok(Vec::new());
        }

        let out = unsafe {
            let slice = std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize);
            let vec = slice.to_vec();
            LocalFree(out_blob.pb_data.cast());
            vec
        };
        Ok(out)
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn protect_bytes(plain: &[u8]) -> Result<Vec<u8>, String> {
        Ok(plain.to_vec())
    }

    pub fn unprotect_bytes(cipher: &[u8]) -> Result<Vec<u8>, String> {
        Ok(cipher.to_vec())
    }
}

pub fn protect_bytes(plain: &[u8]) -> Result<Vec<u8>, String> {
    imp::protect_bytes(plain)
}

pub fn unprotect_bytes(cipher: &[u8]) -> Result<Vec<u8>, String> {
    imp::unprotect_bytes(cipher)
}

#[cfg(unix)]
fn write_restricted(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("failed to open token vault {}: {e}", path.display()))?;
    file.write_all(bytes)
        .map_err(|e| format!("failed to write token vault {}: {e}", path.display()))?;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("failed to set permissions on {}: {e}", path.display()))?;
    Ok(())
}

#[cfg(not(unix))]
fn write_restricted(path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes)
        .map_err(|e| format!("failed to write token vault {}: {e}", path.display()))
}

pub fn write_vault(data_dir: &Path, json: &str) -> Result<(), String> {
    std::fs::create_dir_all(data_dir).map_err(|e| {
        format!(
            "failed to create vault directory {}: {e}",
            data_dir.display()
        )
    })?;
    let protected = protect_bytes(json.as_bytes())?;
    let vault_path = data_dir.join(VAULT_FILE_NAME);
    let tmp_path = data_dir.join(format!("{VAULT_FILE_NAME}.tmp"));

    write_restricted(&tmp_path, &protected)?;
    std::fs::rename(&tmp_path, &vault_path).map_err(|e| {
        format!(
            "failed to finalize token vault {}: {e}",
            vault_path.display()
        )
    })?;
    Ok(())
}

pub fn read_vault(data_dir: &Path) -> Result<Option<String>, String> {
    let vault_path = data_dir.join(VAULT_FILE_NAME);
    let bytes = match std::fs::read(&vault_path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(format!(
                "failed to read token vault {}: {e}",
                vault_path.display()
            ))
        }
    };
    if bytes.is_empty() {
        return Ok(None);
    }
    let plain = unprotect_bytes(&bytes)?;
    if plain.is_empty() {
        return Ok(None);
    }
    let text =
        String::from_utf8(plain).map_err(|e| format!("token vault contains invalid UTF-8: {e}"))?;
    Ok(Some(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_protect_unprotect_round_trip() {
        let plain = br#"[{"source_id":"s1","token_json":"{\"access_token\":\"secret\"}"}]"#;
        let cipher = protect_bytes(plain).expect("protect_bytes should succeed");
        #[cfg(windows)]
        assert_ne!(cipher.as_slice(), plain.as_slice());
        let recovered = unprotect_bytes(&cipher).expect("unprotect_bytes should succeed");
        assert_eq!(recovered, plain);
    }

    #[test]
    fn test_vault_missing_and_empty_returns_none() {
        let dir = tempdir().unwrap();
        assert_eq!(read_vault(dir.path()).unwrap(), None);

        std::fs::write(dir.path().join(VAULT_FILE_NAME), b"").unwrap();
        assert_eq!(read_vault(dir.path()).unwrap(), None);
    }

    #[test]
    fn test_vault_write_and_read_round_trip() {
        let dir = tempdir().unwrap();
        let payload = r#"[{"source_id":"drive-1","token_json":"{\"access_token\":\"tok\"}"}]"#;
        write_vault(dir.path(), payload).unwrap();

        let vault_path = dir.path().join(VAULT_FILE_NAME);
        assert!(vault_path.exists());
        #[cfg(windows)]
        {
            let on_disk = std::fs::read(&vault_path).unwrap();
            assert_ne!(on_disk, payload.as_bytes());
        }

        let loaded = read_vault(dir.path()).unwrap();
        assert_eq!(loaded.as_deref(), Some(payload));

        // Overwrite with empty string -> read_vault returns None
        write_vault(dir.path(), "").unwrap();
        assert_eq!(read_vault(dir.path()).unwrap(), None);
    }
}
