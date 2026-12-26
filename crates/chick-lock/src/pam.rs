//! Checking passwords with PAM.

use std::ffi::{CStr, CString};
use std::io;
use std::path::Path;

use chick_common::account;
use chick_common::pam::Pam;
use chick_common::password::Password;

/// The name of the file in `/etc/pam.d`.
pub const SERVICE: &str = "chick-lock";
const SERVICE_C: &CStr = c"chick-lock";

#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Accepted,
    /// With a message for the user.
    Rejected(String),
}

/// Whether PAM knows this program. Without its file, PAM uses the rules in
/// `other`, which usually reject everything.
pub fn is_configured() -> bool {
    let directories = ["/etc/pam.d", "/usr/lib/pam.d"];
    let mut directories = directories.iter();
    directories.any(|directory| Path::new(directory).join(SERVICE).is_file())
}

/// Checks a password. This can take seconds, because PAM waits after a wrong
/// one. The password is cleared before this returns.
pub fn check(user: &CStr, password: Password) -> Verdict {
    let checked = Pam::start(SERVICE_C, user).and_then(|mut pam| pam.authenticate(password));
    match checked {
        Ok(()) => Verdict::Accepted,
        Err(failure) => Verdict::Rejected(failure.to_string()),
    }
}

/// The name of the user running this program. `$USER` can be wrong, and then no
/// password would unlock.
pub fn user_name() -> io::Result<CString> {
    let id = rustix::process::getuid().as_raw();
    let account = account::by_id(id)?;
    let account = account.filter(|account| !account.name.is_empty());
    let missing = || io::Error::other(format!("user {id} does not exist"));
    Ok(account.ok_or_else(missing)?.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_user() {
        assert!(!user_name().unwrap().is_empty());
    }
}
