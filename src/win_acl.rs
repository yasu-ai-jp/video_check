//! Windows only: fetch the owner and access list of a folder as SDDL text, and your own SID as text. The reading of the text is in `sddl`.
//!
//! Map: sddl_of (folder -> text) / my_sid (the user of this process) / wide_to_string / LocalMem (frees what Windows allocated)

use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, ERROR_SUCCESS, HANDLE};
use windows_sys::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW, GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, TOKEN_QUERY, TOKEN_USER};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// memory that Windows allocated and that must be given back with LocalFree
struct LocalMem(*mut core::ffi::c_void);

impl Drop for LocalMem {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer came from a Windows call that documents LocalFree for it, and it is freed once, here
            unsafe {
                LocalFree(self.0);
            }
        }
    }
}

/// text of a zero-terminated UTF-16 string
///
/// # Safety
/// `p` points to a valid, zero-terminated UTF-16 string
unsafe fn wide_to_string(p: *const u16) -> String {
    let mut n = 0usize;
    while *p.add(n) != 0 {
        n += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
}

/// the owner and the access list of a folder or file, as SDDL text
pub fn sddl_of(path: &Path) -> Result<String, String> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let both = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    let mut sd: *mut core::ffi::c_void = std::ptr::null_mut();
    // SAFETY: `wide` is zero-terminated; the owner / group / list out-pointers may be null when only the descriptor is wanted; `sd` is freed by LocalMem
    let rc = unsafe { GetNamedSecurityInfoW(wide.as_ptr(), SE_FILE_OBJECT, both, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), &mut sd) };
    let _sd_guard = LocalMem(sd);
    if rc != ERROR_SUCCESS {
        return Err(format!("the access list of {} cannot be read (Windows error {rc})", path.display()));
    }
    let mut text: *mut u16 = std::ptr::null_mut();
    let mut len = 0u32;
    // SAFETY: `sd` is the descriptor just returned; `text` is freed by LocalMem
    let ok = unsafe { ConvertSecurityDescriptorToStringSecurityDescriptorW(sd, SDDL_REVISION_1, both, &mut text, &mut len) };
    let _text_guard = LocalMem(text.cast());
    if ok == 0 || text.is_null() {
        return Err(format!("the access list of {} cannot be turned into text", path.display()));
    }
    // SAFETY: Windows returned a zero-terminated string
    Ok(unsafe { wide_to_string(text) })
}

/// your own SID (the user this process runs as) in text form, `S-1-5-21-...`
pub fn my_sid() -> Result<String, String> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the current-process pseudo handle needs no closing; `token` is closed below
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err("cannot read who you are (OpenProcessToken failed)".to_string());
    }
    let mut need = 0u32;
    // SAFETY: the first call only asks for the size
    unsafe {
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut need);
    }
    let mut buf = vec![0u64; (need as usize).div_ceil(8).max(1)]; // 8-byte aligned memory for TOKEN_USER
    // SAFETY: `buf` is at least `need` bytes
    let got = unsafe { GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32, &mut need) };
    // SAFETY: closing the handle opened above, once
    unsafe {
        CloseHandle(token);
    }
    if got == 0 {
        return Err("cannot read who you are (GetTokenInformation failed)".to_string());
    }
    // SAFETY: on success `buf` holds a TOKEN_USER whose SID points inside `buf`
    let sid = unsafe { (*(buf.as_ptr().cast::<TOKEN_USER>())).User.Sid };
    let mut s: *mut u16 = std::ptr::null_mut();
    // SAFETY: `sid` is valid while `buf` lives; `s` is freed by LocalMem
    let ok = unsafe { ConvertSidToStringSidW(sid, &mut s) };
    let _g = LocalMem(s.cast());
    if ok == 0 || s.is_null() {
        return Err("cannot turn your SID into text".to_string());
    }
    // SAFETY: Windows returned a zero-terminated string
    Ok(unsafe { wide_to_string(s) })
}
