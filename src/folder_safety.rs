//! Where `normalize` may work: the folder of the output must not be one that another user can change, and (Windows) the work files are kept out of it.
//!
//! Map: shared_folder_problem (Unix: owners, group / other write bits, macOS access lists) / work_dir_problem (the work folder just made) /
//!      work_base (the folder that holds the private work folder) / win_problem (Windows access list, read through `win_acl` and `sddl`)
//!
//! Why: ffmpeg opens its output file by name. If someone else could rename things in the folder that holds the work folder, they could swap the
//! work folder for another one between its creation and ffmpeg opening the file. So on Unix the output folder and every folder above it must be
//! changeable by nobody but you and root. On Windows the output folder is not read; there the work files live in a folder of your own under
//! %LOCALAPPDATA% instead (see `work_base`), that folder and the work folder in it are read (owner and access list: nobody but you, SYSTEM and Administrators
//! may be allowed in; otherwise the run is refused), and only the finished file is put into the output folder (with a hard link, never replacing a file).

use std::path::{Path, PathBuf};

/// A sentence when `normalize` must not work in `dir`, else None (always None where `work_base` keeps the work files out of `dir`).
/// Unix: `dir`, or a folder above it, belongs to a user other than you or root (its owner can rename what is in it); or lets the group or anyone
/// write in it without the sticky bit (members of the group are not told apart from other users); or (macOS) has an access-list entry that
/// allows adding, deleting or changing ownership. A folder with the sticky bit owned by you or root (like /tmp) is fine: only the owner of an
/// entry can rename it. Other kinds of access list (for example NFSv4 on a network file system) are not read.
pub fn shared_folder_problem(dir: &Path) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid takes no argument and cannot fail
        let me = unsafe { libc::geteuid() };
        let mut cur: Option<&Path> = Some(dir);
        while let Some(p) = cur {
            if let Ok(m) = std::fs::metadata(p) {
                // the owner of a folder can rename what is in it (also with the sticky bit): only you and root are trusted with that
                if m.uid() != me && m.uid() != 0 {
                    return Some(format!("{} belongs to another user (use a folder of your own)", p.display()));
                }
                let mode = m.mode();
                if mode & 0o1000 == 0 {
                    if mode & 0o002 != 0 {
                        return Some(format!("{} can be written to by any user (no sticky bit; `chmod go-w` it)", p.display()));
                    }
                    if mode & 0o020 != 0 {
                        return Some(format!("{} can be written to by its group (no sticky bit; `chmod g-w` it)", p.display()));
                    }
                }
                #[cfg(target_os = "macos")]
                if acl::allows_changes(p) {
                    return Some(format!("{} has an access-list entry that lets others add, delete or change things in it (`chmod -N` removes the list)", p.display()));
                }
            }
            cur = p.parent();
        }
        None
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        None
    }
}

/// After the work folder is made: is it really yours alone? A sentence when not, else None. Unix: it belongs to you and no group or other bit is set
/// (this also shows a Linux default ACL, whose mask is in the group bits); macOS: it has no access-list ALLOW entry (an inheritable entry of the
/// output folder is copied into a new folder). Windows: its owner and access list must allow nobody but you, SYSTEM and Administrators (also what is only
/// inherited by the files inside), as they are right after the folder was made from the rights of %LOCALAPPDATA%.
pub fn work_dir_problem(work_dir: &Path) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid takes no argument and cannot fail
        let me = unsafe { libc::geteuid() };
        let Ok(m) = std::fs::metadata(work_dir) else { return Some(format!("{} cannot be read", work_dir.display())) };
        if m.uid() != me {
            return Some(format!("{} does not belong to you", work_dir.display()));
        }
        if m.mode() & 0o077 != 0 {
            return Some(format!("{} can be entered or changed by others (mode {:o})", work_dir.display(), m.mode() & 0o7777));
        }
        #[cfg(target_os = "macos")]
        if acl::has_allow_entry(work_dir) {
            return Some(format!("{} has an access-list entry that lets others in (inherited from the output folder)", work_dir.display()));
        }
        None
    }
    #[cfg(windows)]
    {
        win_problem(work_dir, true)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = work_dir;
        None
    }
}

/// The folder in which the private work folder is made. Unix: the output folder itself (same file system as the output, which has been
/// checked by `shared_folder_problem`). Windows: `%LOCALAPPDATA%` itself (your own folder, whatever the rights of the output folder are; the tool creates no
/// folder of its own above the work folder, whose rights could be set apart from Windows' default for %LOCALAPPDATA%), and only when nobody but you, SYSTEM and
/// Administrators owns it or may list, read, add to, delete from or change the rights of it (another user could read the half-made video, or swap the
/// work folder); the output folder must then be on the same drive, which the hard-link test before the encoding shows.
pub fn work_base(out_dir: &Path) -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        let _ = out_dir;
        let Some(root) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) else {
            return Err("%LOCALAPPDATA% is not set, so there is no folder of your own for the work files".to_string());
        };
        let base = PathBuf::from(root);
        if !base.is_dir() {
            return Err(format!("{} (from %LOCALAPPDATA%) is not a folder", base.display()));
        }
        if let Some(why) = win_problem(&base, false) {
            return Err(format!(
                "{} (from %LOCALAPPDATA%) is not yours alone: {why}. Nothing was written. Take the rights of other users off that folder, or run `normalize` as the user who owns it.",
                base.display()
            ));
        }
        Ok(base)
    }
    #[cfg(not(windows))]
    {
        Ok(out_dir.to_path_buf())
    }
}

/// Windows: the owner and access list of `p` as `sddl::problem` reads them; a list that cannot be fetched counts as a problem (refused, not guessed).
/// `with_inherit_only`: also the rules that only apply to what is inside (the work folder, yes; the folder above it, no).
#[cfg(windows)]
fn win_problem(p: &Path, with_inherit_only: bool) -> Option<String> {
    let me = match crate::win_acl::my_sid() {
        Ok(m) => m,
        Err(e) => return Some(e),
    };
    match crate::win_acl::sddl_of(p) {
        Ok(text) => crate::sddl::problem(&text, &me, with_inherit_only),
        Err(e) => Some(e),
    }
}

#[cfg(target_os = "macos")]
mod acl {
    //! macOS access lists (the "+" in `ls -l`): any ALLOW entry that grants adding, deleting or changing ownership. DENY entries (the usual
    //! "everyone deny delete" on Desktop and Documents) only take rights away and are ignored.
    use std::ffi::{c_char, c_int, c_void, CString};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    extern "C" {
        fn acl_get_file(path: *const c_char, acl_type: c_int) -> *mut c_void;
        fn acl_get_entry(acl: *mut c_void, entry_id: c_int, entry: *mut *mut c_void) -> c_int;
        fn acl_get_tag_type(entry: *mut c_void, tag: *mut c_int) -> c_int;
        fn acl_get_permset(entry: *mut c_void, permset: *mut *mut c_void) -> c_int;
        fn acl_get_perm_np(permset: *mut c_void, perm: c_int) -> c_int;
        fn acl_free(obj: *mut c_void) -> c_int;
    }
    const ACL_TYPE_EXTENDED: c_int = 0x100;
    const ACL_FIRST_ENTRY: c_int = 0;
    const ACL_NEXT_ENTRY: c_int = -1;
    const ACL_EXTENDED_ALLOW: c_int = 1;
    /// WRITE_DATA (add file), DELETE, APPEND_DATA (add subdirectory), DELETE_CHILD, WRITE_SECURITY, CHANGE_OWNER
    const CHANGING: [c_int; 6] = [1 << 2, 1 << 4, 1 << 5, 1 << 6, 1 << 12, 1 << 13];

    /// an ALLOW entry that grants adding, deleting or changing ownership
    pub fn allows_changes(p: &Path) -> bool {
        scan(p, true)
    }

    /// any ALLOW entry at all (a folder that should be yours alone has none)
    pub fn has_allow_entry(p: &Path) -> bool {
        scan(p, false)
    }

    fn scan(p: &Path, only_changing: bool) -> bool {
        let Ok(c) = CString::new(p.as_os_str().as_bytes()) else { return false };
        // SAFETY: the calls below are the documented ones of <sys/acl.h>; every pointer comes from the previous call, and the list is freed once
        unsafe {
            let acl = acl_get_file(c.as_ptr(), ACL_TYPE_EXTENDED);
            if acl.is_null() {
                return false; // no access list
            }
            let mut found = false;
            let mut id = ACL_FIRST_ENTRY;
            loop {
                let mut entry: *mut c_void = std::ptr::null_mut();
                if acl_get_entry(acl, id, &mut entry) != 0 {
                    break;
                }
                id = ACL_NEXT_ENTRY;
                let mut tag: c_int = 0;
                let mut perms: *mut c_void = std::ptr::null_mut();
                if acl_get_tag_type(entry, &mut tag) == 0
                    && tag == ACL_EXTENDED_ALLOW
                    && acl_get_permset(entry, &mut perms) == 0
                    && (!only_changing || CHANGING.iter().any(|&q| acl_get_perm_np(perms, q) == 1))
                {
                    found = true;
                    break;
                }
            }
            acl_free(acl);
            found
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::process::Command;

    fn scratch(name: &str) -> PathBuf {
        use std::os::unix::fs::DirBuilderExt;
        let d = std::env::temp_dir().join(format!("vc_acl_{name}_{}", crate::proc::random_name()));
        // 0755 whatever the umask is: with a umask of 002 the folder would be group-writable and refused for that reason first
        std::fs::DirBuilder::new().recursive(true).mode(0o755).create(&d).unwrap();
        d
    }

    #[test]
    fn a_deny_entry_is_ignored_and_an_allow_entry_that_adds_files_is_found() {
        let d = scratch("t");
        assert!(!acl::allows_changes(&d));
        let run = |entry: &str| Command::new("/bin/chmod").args(["+a", entry]).arg(&d).status().map(|s| s.success()).unwrap_or(false);
        if !run("everyone deny delete") {
            let _ = std::fs::remove_dir_all(&d);
            return; // this file system takes no access lists: nothing to test
        }
        assert!(!acl::allows_changes(&d), "a deny entry must not count");
        assert!(run("everyone allow add_file"));
        assert!(acl::allows_changes(&d), "an allow add_file entry must count");
        assert!(shared_folder_problem(&d).is_some_and(|w| w.contains("access-list")));
        let _ = Command::new("/bin/chmod").args(["-N"]).arg(&d).status();
        let _ = std::fs::remove_dir_all(&d);
    }
}
