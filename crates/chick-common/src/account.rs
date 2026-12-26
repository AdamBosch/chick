//! User accounts of the system.

use std::ffi::{CStr, CString, OsStr, c_char, c_int};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::ptr;

/// An entry of the user database, which is more than `/etc/passwd`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub name: CString,
    pub uid: u32,
    pub gid: u32,
    pub home: PathBuf,
    pub shell: PathBuf,
}

/// `None` if there is no such user.
#[allow(unsafe_code)]
pub fn by_id(uid: u32) -> io::Result<Option<Account>> {
    look_up(|entry, buffer, length, found| {
        // SAFETY: `look_up` gives valid pointers, and the length of the buffer.
        unsafe { libc::getpwuid_r(uid, entry, buffer, length, found) }
    })
}

/// `None` if there is no such user.
#[allow(unsafe_code)]
pub fn by_name(name: &CStr) -> io::Result<Option<Account>> {
    look_up(|entry, buffer, length, found| {
        // SAFETY: as above, and the name ends with a zero.
        unsafe { libc::getpwnam_r(name.as_ptr(), entry, buffer, length, found) }
    })
}

type Entry = libc::passwd;

#[allow(unsafe_code)]
fn look_up(
    call: impl FnOnce(*mut Entry, *mut c_char, usize, *mut *mut Entry) -> c_int,
) -> io::Result<Option<Account>> {
    let mut buffer = vec![0; 16 * 1024];
    let mut found = ptr::null_mut();
    // SAFETY: all zeros is valid for this struct of numbers and pointers.
    let mut entry: Entry = unsafe { std::mem::zeroed() };
    let error = call(&mut entry, buffer.as_mut_ptr(), buffer.len(), &mut found);
    if found.is_null() {
        // Some of these also mean that the user does not exist.
        return match error {
            0 | libc::ENOENT | libc::ESRCH => Ok(None),
            error => Err(io::Error::from_raw_os_error(error)),
        };
    }
    let text = |pointer: *const c_char| {
        if pointer.is_null() {
            return c"";
        }
        // SAFETY: on success these are texts in `buffer`, which still exists.
        unsafe { CStr::from_ptr(pointer) }
    };
    let path = |pointer| PathBuf::from(OsStr::from_bytes(text(pointer).to_bytes()));
    Ok(Some(Account {
        name: text(entry.pw_name).to_owned(),
        uid: entry.pw_uid,
        gid: entry.pw_gid,
        home: path(entry.pw_dir),
        shell: path(entry.pw_shell),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_users() {
        let root = by_id(0).unwrap().unwrap();
        assert_eq!((root.name.as_c_str(), root.gid), (c"root", 0));
        assert_eq!(by_name(c"root").unwrap(), Some(root));
        assert_eq!(by_name(c"no such user").unwrap(), None);
    }
}
