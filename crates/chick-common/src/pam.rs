//! Logging in with PAM.
//!
//! This calls libpam directly. The crates for it either need `bindgen`, or keep copies
//! of the password in memory that they do not clear.

use std::ffi::{CStr, CString, OsString, c_char, c_int, c_void};
use std::marker::PhantomData;
use std::os::unix::ffi::OsStringExt;
use std::{fmt, ptr, slice};

use crate::password::Password;

// From `security/_pam_types.h` of Linux-PAM.
const PAM_SUCCESS: c_int = 0;
const PAM_BUF_ERR: c_int = 5;
const PAM_AUTH_ERR: c_int = 7;
const PAM_CONV_ERR: c_int = 19;
const PAM_USER: c_int = 2;
const PAM_TTY: c_int = 3;
const PAM_ESTABLISH_CRED: c_int = 2;
const PAM_DELETE_CRED: c_int = 4;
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
    fn pam_acct_mgmt(handle: *mut Handle, flags: c_int) -> c_int;
    fn pam_setcred(handle: *mut Handle, flags: c_int) -> c_int;
    fn pam_open_session(handle: *mut Handle, flags: c_int) -> c_int;
    fn pam_close_session(handle: *mut Handle, flags: c_int) -> c_int;
    fn pam_set_item(handle: *mut Handle, item: c_int, value: *const c_void) -> c_int;
    fn pam_get_item(handle: *const Handle, item: c_int, value: *mut *const c_void) -> c_int;
    fn pam_putenv(handle: *mut Handle, variable: *const c_char) -> c_int;
    fn pam_getenvlist(handle: *mut Handle) -> *mut *mut c_char;
    fn pam_end(handle: *mut Handle, status: c_int) -> c_int;
    fn pam_strerror(handle: *mut Handle, status: c_int) -> *const c_char;
}

/// What the conversation needs.
struct Talk {
    /// Only while checking it.
    password: Option<Password>,
    /// Text the modules want to show, such as how long an account is locked.
    messages: Vec<String>,
}

/// PAM did not agree. The text is for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure(String);

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Failure {}

/// Only `PAM_SUCCESS` is ever a success.
fn outcome(status: c_int, messages: &[String], reason: String) -> Result<(), Failure> {
    if status == PAM_SUCCESS {
        return Ok(());
    }
    Err(Failure(if !messages.is_empty() {
        messages.join(" ")
    } else if status == PAM_AUTH_ERR || reason.is_empty() {
        "Wrong password".into()
    } else {
        reason
    }))
}

/// One login, from checking the password to the end of the session.
///
/// Modules can block for seconds, and the ones for sessions change the process that
/// calls them. Dropping it does not close a session.
pub struct Pam {
    handle: *mut Handle,
    /// From a `Box`. Only libpam's callback and the methods here use it, never at the
    /// same time.
    talk: *mut Talk,
    status: c_int,
    /// libpam does not allow calls from two threads at once.
    _not_shared: PhantomData<*mut ()>,
}

#[allow(unsafe_code)]
impl Pam {
    /// `service` is the name of a file in `/etc/pam.d`.
    pub fn start(service: &CStr, user: &CStr) -> Result<Self, Failure> {
        let talk = Box::into_raw(Box::new(Talk {
            password: None,
            messages: Vec::new(),
        }));
        let conversation = Conversation {
            converse,
            data: talk.cast(),
        };
        let mut handle = ptr::null_mut();
        // SAFETY: the strings end with a zero, and libpam copies them and the
        // conversation. `talk` lives until after `pam_end`.
        let status =
            unsafe { pam_start(service.as_ptr(), user.as_ptr(), &conversation, &mut handle) };
        if status != PAM_SUCCESS || handle.is_null() {
            // SAFETY: from `Box::into_raw`, and libpam did not start.
            drop(unsafe { Box::from_raw(talk) });
            return Err(Failure(format!("PAM does not start (error {status})")));
        }
        Ok(Self {
            handle,
            talk,
            status,
            _not_shared: PhantomData,
        })
    }

    /// Runs one step, and turns its result into a text.
    fn step(&mut self, call: impl FnOnce(*mut Handle) -> c_int) -> Result<(), Failure> {
        // SAFETY: nothing else uses `talk` now, because libpam is not running.
        unsafe { (*self.talk).messages.clear() };
        self.status = call(self.handle);
        // SAFETY: the handle is valid until `drop`. The result is a text that libpam
        // never frees, or null. libpam is not running, so `talk` is free to use.
        unsafe {
            let text = pam_strerror(self.handle, self.status);
            let reason = if text.is_null() {
                String::new()
            } else {
                CStr::from_ptr(text).to_string_lossy().into_owned()
            };
            let talk = &*self.talk;
            outcome(self.status, &talk.messages, reason)
        }
    }

    /// Checks a password. This can take seconds, because PAM waits after a wrong one.
    /// The password is cleared before this returns.
    pub fn authenticate(&mut self, password: Password) -> Result<(), Failure> {
        // SAFETY: libpam is not running, so nothing else uses `talk`.
        unsafe { (*self.talk).password = Some(password) };
        // SAFETY: the handle is valid until `drop`.
        let result = self.step(|handle| unsafe { pam_authenticate(handle, 0) });
        // SAFETY: as above.
        unsafe { (*self.talk).password = None };
        result
    }

    /// Whether the account may be used now: it can be locked or expired.
    pub fn check_account(&mut self) -> Result<(), Failure> {
        // SAFETY: the handle is valid until `drop`.
        self.step(|handle| unsafe { pam_acct_mgmt(handle, 0) })
    }

    /// The user, whom modules can change.
    pub fn user(&mut self) -> Result<CString, Failure> {
        let mut value = ptr::null();
        // SAFETY: the handle is valid until `drop`, and `value` is a place for a pointer.
        self.step(|handle| unsafe { pam_get_item(handle, PAM_USER, &mut value) })?;
        if value.is_null() {
            return Err(Failure("PAM has no user".into()));
        }
        // SAFETY: this item is a text, which stays until the item changes.
        Ok(unsafe { CStr::from_ptr(value.cast()) }.to_owned())
    }

    /// The terminal, such as `tty1`.
    pub fn set_tty(&mut self, name: &CStr) -> Result<(), Failure> {
        // SAFETY: the handle is valid until `drop`, and libpam copies the text.
        self.step(|handle| unsafe { pam_set_item(handle, PAM_TTY, name.as_ptr().cast()) })
    }

    /// Sets a variable for the modules and the session, as `NAME=value`.
    pub fn set_variable(&mut self, variable: &CStr) -> Result<(), Failure> {
        // SAFETY: as above.
        self.step(|handle| unsafe { pam_putenv(handle, variable.as_ptr()) })
    }

    /// The environment for the session.
    pub fn variables(&mut self) -> Vec<(OsString, OsString)> {
        let mut variables = Vec::new();
        // SAFETY: the handle is valid until `drop`. The result is null, or a list of texts
        // that ends with null. The list and the texts are for the caller to free.
        unsafe {
            let list = pam_getenvlist(self.handle);
            if list.is_null() {
                return variables;
            }
            let mut next = list;
            while !(*next).is_null() {
                let text = CStr::from_ptr(*next).to_bytes();
                if let Some(at) = text.iter().position(|&byte| byte == b'=')
                    && at > 0
                {
                    let part = |bytes: &[u8]| OsString::from_vec(bytes.to_vec());
                    variables.push((part(&text[..at]), part(&text[at + 1..])));
                }
                libc::free((*next).cast());
                next = next.add(1);
            }
            libc::free(list.cast());
        }
        variables
    }

    /// Gives this process what belongs to the login, and opens a session. The process
    /// must have the groups of the user already.
    pub fn open_session(&mut self) -> Result<(), Failure> {
        // SAFETY: the handle is valid until `drop`.
        self.step(|handle| unsafe { pam_setcred(handle, PAM_ESTABLISH_CRED) })?;
        // SAFETY: as above.
        let opened = self.step(|handle| unsafe { pam_open_session(handle, 0) });
        if opened.is_err() {
            // The first failure is the one to tell.
            let _ = self.delete_credentials();
        }
        opened
    }

    pub fn close_session(&mut self) -> Result<(), Failure> {
        // SAFETY: the handle is valid until `drop`.
        let closed = self.step(|handle| unsafe { pam_close_session(handle, 0) });
        closed.and(self.delete_credentials())
    }

    fn delete_credentials(&mut self) -> Result<(), Failure> {
        // SAFETY: the handle is valid until `drop`.
        self.step(|handle| unsafe { pam_setcred(handle, PAM_DELETE_CRED) })
    }
}

#[allow(unsafe_code)]
impl Drop for Pam {
    fn drop(&mut self) {
        // SAFETY: both are valid, and not used after this. `talk` is from
        // `Box::into_raw`, and libpam needs it until `pam_end` returns.
        unsafe {
            pam_end(self.handle, self.status);
            drop(Box::from_raw(self.talk));
        }
    }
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
        let known = unsafe { message.as_ref() }.is_some_and(|message| match message.style {
            PAM_PROMPT_ECHO_OFF => talk.password.is_some(),
            style => matches!(style, PAM_ERROR_MSG | PAM_TEXT_INFO),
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
                // It is there, as checked above.
                let password = talk.password.as_ref().map_or(&[][..], Password::as_bytes);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_success_is_a_success() {
        assert_eq!(outcome(0, &[], String::new()), Ok(()));
        for status in (-1..=40).filter(|&status| status != 0) {
            let outcome = outcome(status, &["hello".into()], "Success".into());
            assert_eq!(outcome, Err(Failure("hello".into())));
        }
    }

    #[test]
    fn explains_failures() {
        let failed = |text: &str| Err(Failure(text.into()));
        let reason = || "Module is unknown".to_owned();
        assert_eq!(
            outcome(PAM_AUTH_ERR, &[], reason()),
            failed("Wrong password")
        );
        assert_eq!(outcome(28, &[], reason()), failed("Module is unknown"));
        assert_eq!(outcome(28, &[], String::new()), failed("Wrong password"));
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
            password: Some(password),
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
    fn without_a_password_there_is_no_answer() {
        let mut talk = talk("secret");
        talk.password = None;
        let hidden = [(PAM_PROMPT_ECHO_OFF, c"Password: ")];
        assert_eq!(ask(&mut talk, &hidden), Err(PAM_CONV_ERR));
        assert_eq!(ask(&mut talk, &[(PAM_TEXT_INFO, c"x")]), Ok(vec![None]));
    }

    #[test]
    fn keeps_items_and_variables() {
        // The service does not matter, because no module runs.
        let mut pam = Pam::start(c"chick-test", c"somebody").unwrap();
        assert_eq!(pam.user().unwrap().as_c_str(), c"somebody");
        pam.set_tty(c"tty1").unwrap();
        pam.set_variable(c"A=b=c").unwrap();
        pam.set_variable(c"EMPTY=").unwrap();
        let expected = [("A", "b=c"), ("EMPTY", "")];
        let expected = expected.map(|(name, value)| (name.into(), value.into()));
        assert_eq!(pam.variables(), expected);
    }
}
