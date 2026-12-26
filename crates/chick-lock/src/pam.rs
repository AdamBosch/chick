//! Checking passwords with PAM.
//!
//! This calls libpam directly. The crates for it keep copies of the password
//! in memory that they do not clear. All `unsafe` code of the program is here.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::{io, ptr, slice};

use crate::password::Password;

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

// From `security/_pam_types.h` of Linux-PAM.
const PAM_SUCCESS: c_int = 0;
const PAM_BUF_ERR: c_int = 5;
const PAM_AUTH_ERR: c_int = 7;
const PAM_CONV_ERR: c_int = 19;
const PAM_PROMPT_ECHO_OFF: c_int = 1;
const PAM_ERROR_MSG: c_int = 3;
const PAM_TEXT_INFO: c_int = 4;
const PAM_MAX_NUM_MSG: usize = 32;

/// `pam_handle_t`, which only libpam looks into.
#[repr(C)]
struct Handle {
    _private: [u8; 0],
}

/// `struct pam_message`.
#[repr(C)]
struct Message {
    style: c_int,
    text: *const c_char,
}

/// `struct pam_response`.
#[repr(C)]
struct Response {
    text: *mut c_char,
    /// Always zero.
    code: c_int,
}

type Converse =
    unsafe extern "C" fn(c_int, *mut *const Message, *mut *mut Response, *mut c_void) -> c_int;

/// `struct pam_conv`.
#[repr(C)]
struct Conversation {
    converse: Converse,
    data: *mut c_void,
}

// SAFETY: these match the declarations in `security/pam_appl.h`.
#[allow(unsafe_code)]
#[link(name = "pam")]
unsafe extern "C" {
    fn pam_start(
        service: *const c_char,
        user: *const c_char,
        conversation: *const Conversation,
        handle: *mut *mut Handle,
    ) -> c_int;
    fn pam_authenticate(handle: *mut Handle, flags: c_int) -> c_int;
    fn pam_end(handle: *mut Handle, status: c_int) -> c_int;
    fn pam_strerror(handle: *mut Handle, status: c_int) -> *const c_char;
}

/// What the conversation needs.
struct Talk {
    password: Password,
    /// Text the modules want to show, such as how long an account is locked.
    messages: Vec<String>,
}

/// Checks a password. This can take seconds, because PAM waits after a wrong
/// one. The password is cleared before this returns.
#[allow(unsafe_code)]
pub fn check(user: &CStr, password: Password) -> Verdict {
    let mut talk = Talk {
        password,
        messages: Vec::new(),
    };
    let conversation = Conversation {
        converse,
        data: (&raw mut talk).cast(),
    };
    let mut handle = ptr::null_mut();

    // SAFETY: the strings end with a zero, and libpam copies them and the
    // conversation. `talk` lives, and is not used here, until after `pam_end`.
    let started = unsafe {
        pam_start(
            SERVICE_C.as_ptr(),
            user.as_ptr(),
            &conversation,
            &mut handle,
        )
    };
    if started != PAM_SUCCESS || handle.is_null() {
        return Verdict::Rejected(format!("PAM does not start (error {started})"));
    }
    // SAFETY: the handle is from a successful `pam_start`.
    let status = unsafe { pam_authenticate(handle, 0) };
    // SAFETY: as above. The result is a text that libpam never frees, or null.
    let reason = unsafe {
        let text = pam_strerror(handle, status);
        if text.is_null() {
            String::new()
        } else {
            CStr::from_ptr(text).to_string_lossy().into_owned()
        }
    };
    // SAFETY: as above, and the handle is not used after this.
    unsafe { pam_end(handle, status) };

    verdict(status, &talk.messages, reason)
}

/// Only `PAM_SUCCESS` ever accepts.
fn verdict(status: c_int, messages: &[String], reason: String) -> Verdict {
    if status == PAM_SUCCESS {
        return Verdict::Accepted;
    }
    Verdict::Rejected(if !messages.is_empty() {
        messages.join(" ")
    } else if status == PAM_AUTH_ERR || reason.is_empty() {
        "Wrong password".into()
    } else {
        reason
    })
}

/// Answers questions from PAM modules: the password for hidden input, nothing
/// for messages, and an error for anything else.
///
/// It must not panic, which would end the program.
#[allow(unsafe_code)]
unsafe extern "C" fn converse(
    count: c_int,
    messages: *mut *const Message,
    responses: *mut *mut Response,
    data: *mut c_void,
) -> c_int {
    let count = match usize::try_from(count) {
        Ok(count @ 1..=PAM_MAX_NUM_MSG) => count,
        _ => return PAM_CONV_ERR,
    };
    if messages.is_null() || responses.is_null() || data.is_null() {
        return PAM_CONV_ERR;
    }
    // SAFETY: `data` is the `Talk` given to `pam_start`, and nothing else uses
    // it while PAM runs. Linux-PAM passes an array of `count` pointers.
    let (talk, messages) = unsafe {
        (
            &mut *data.cast::<Talk>(),
            slice::from_raw_parts(messages, count),
        )
    };

    // Before anything is allocated, so that there is nothing to free.
    for &message in messages {
        // SAFETY: PAM passes valid messages. Null is checked for all the same.
        let known = unsafe { message.as_ref() }.is_some_and(|message| {
            matches!(
                message.style,
                PAM_PROMPT_ECHO_OFF | PAM_ERROR_MSG | PAM_TEXT_INFO
            )
        });
        if !known {
            return PAM_CONV_ERR;
        }
    }

    // SAFETY: PAM frees the array and the texts in it with `free`, so they have
    // to come from the C library. All zeros is a valid `Response`. Its fields
    // are within the array, and the texts have room for the final zero.
    unsafe {
        let answers = libc::calloc(count, size_of::<Response>()).cast::<Response>();
        if answers.is_null() {
            return PAM_BUF_ERR;
        }
        for (index, &message) in messages.iter().enumerate() {
            let message = &*message;
            if message.style == PAM_PROMPT_ECHO_OFF {
                let password = talk.password.as_bytes();
                let text = libc::calloc(password.len() + 1, 1).cast::<u8>();
                if text.is_null() {
                    free_answers(answers, index);
                    return PAM_BUF_ERR;
                }
                ptr::copy_nonoverlapping(password.as_ptr(), text, password.len());
                (*answers.add(index)).text = text.cast();
            } else if !message.text.is_null() {
                let text = CStr::from_ptr(message.text).to_string_lossy();
                let text = text.trim();
                if !text.is_empty() {
                    talk.messages.push(text.chars().take(200).collect());
                }
            }
        }
        *responses = answers;
    }
    PAM_SUCCESS
}

/// Clears and frees the first `count` answers, and the array.
///
/// # Safety
/// `answers` must be an array made by [`converse`] that PAM does not have.
#[allow(unsafe_code)]
unsafe fn free_answers(answers: *mut Response, count: usize) {
    // SAFETY: the caller promises that these are ours. The texts end with a
    // zero, and are not used after this.
    unsafe {
        for index in 0..count {
            let text = (*answers.add(index)).text;
            if !text.is_null() {
                let length = libc::strlen(text);
                zeroize::Zeroize::zeroize(slice::from_raw_parts_mut(text.cast::<u8>(), length));
                libc::free(text.cast());
            }
        }
        libc::free(answers.cast());
    }
}

/// The name of the user running this program. `$USER` can be wrong, and then no
/// password would unlock.
#[allow(unsafe_code)]
pub fn user_name() -> io::Result<CString> {
    let id = rustix::process::getuid().as_raw();
    let mut buffer = vec![0; 16 * 1024];
    let mut found = ptr::null_mut();
    // SAFETY: all zeros is valid for this struct of numbers and pointers.
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    // SAFETY: all pointers are valid, and the length is that of the buffer.
    let error = unsafe {
        libc::getpwuid_r(
            id,
            &mut entry,
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut found,
        )
    };
    if error != 0 {
        return Err(io::Error::from_raw_os_error(error));
    }
    if found.is_null() || entry.pw_name.is_null() {
        return Err(io::Error::other(format!("user {id} does not exist")));
    }
    // SAFETY: on success this is a text in `buffer`, which still exists.
    Ok(unsafe { CStr::from_ptr(entry.pw_name) }.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_success_is_accepted() {
        assert_eq!(verdict(0, &[], String::new()), Verdict::Accepted);
        for status in (-1..=40).filter(|&status| status != 0) {
            let verdict = verdict(status, &["hello".into()], "Success".into());
            assert_eq!(verdict, Verdict::Rejected("hello".into()));
        }
    }

    #[test]
    fn explains_rejections() {
        let rejected = |text: &str| Verdict::Rejected(text.into());
        let reason = || "Module is unknown".to_owned();
        assert_eq!(
            verdict(PAM_AUTH_ERR, &[], reason()),
            rejected("Wrong password")
        );
        assert_eq!(verdict(28, &[], reason()), rejected("Module is unknown"));
        assert_eq!(verdict(28, &[], String::new()), rejected("Wrong password"));
    }

    /// Calls the conversation the way libpam does.
    #[allow(unsafe_code)]
    fn ask(talk: &mut Talk, questions: &[(c_int, &CStr)]) -> Result<Vec<Option<CString>>, c_int> {
        let messages: Vec<_> = questions
            .iter()
            .map(|&(style, text)| Message {
                style,
                text: text.as_ptr(),
            })
            .collect();
        let mut pointers: Vec<_> = messages.iter().map(ptr::from_ref).collect();
        let mut answers = ptr::null_mut();
        // SAFETY: the pointers are valid, and the answers are read before they
        // are freed.
        unsafe {
            let status = converse(
                pointers.len() as c_int,
                pointers.as_mut_ptr(),
                &mut answers,
                ptr::from_mut(talk).cast(),
            );
            if status != PAM_SUCCESS {
                assert!(answers.is_null());
                return Err(status);
            }
            let texts = (0..pointers.len()).map(|index| {
                let text = (*answers.add(index)).text;
                (!text.is_null()).then(|| CStr::from_ptr(text).to_owned())
            });
            let texts = texts.collect();
            free_answers(answers, pointers.len());
            Ok(texts)
        }
    }

    fn talk(text: &str) -> Talk {
        let mut password = Password::new();
        password.push(text);
        Talk {
            password,
            messages: Vec::new(),
        }
    }

    #[test]
    fn gives_the_password_only_to_hidden_prompts() {
        let mut talk = talk("sécret");
        let answers = ask(
            &mut talk,
            &[
                (PAM_TEXT_INFO, c" 3 tries left\n"),
                (PAM_PROMPT_ECHO_OFF, c"Password: "),
                (PAM_ERROR_MSG, c""),
            ],
        );
        assert_eq!(answers, Ok(vec![None, Some(c"sécret".into()), None]));
        assert_eq!(talk.messages, ["3 tries left"]);
    }

    #[test]
    fn refuses_other_questions() {
        let echo_on = 2;
        let mut talk = talk("secret");
        for questions in [
            &[(echo_on, c"login: ")][..],
            &[(PAM_PROMPT_ECHO_OFF, c"Password: "), (7, c"")],
            &[],
            &[(PAM_TEXT_INFO, c"x"); PAM_MAX_NUM_MSG + 1],
        ] {
            assert_eq!(ask(&mut talk, questions), Err(PAM_CONV_ERR));
        }
    }

    #[test]
    fn an_empty_password_is_an_answer() {
        let answers = ask(&mut talk(""), &[(PAM_PROMPT_ECHO_OFF, c"")]);
        assert_eq!(answers, Ok(vec![Some(c"".into())]));
    }

    #[test]
    fn finds_the_user() {
        assert!(!user_name().unwrap().is_empty());
    }
}
