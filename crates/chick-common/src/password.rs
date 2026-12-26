//! Memory for the password.

use zeroize::Zeroize;

/// PAM takes at most 512 bytes, with a zero at the end.
const CAPACITY: usize = 511;

/// A password being typed. It is cleared when dropped.
///
/// It has a fixed place in memory, because growing or moving it would leave
/// copies behind. Do not add `Debug` or `Clone`.
pub struct Password {
    bytes: Box<[u8; CAPACITY]>,
    length: usize,
}

impl Password {
    pub fn new() -> Self {
        Self {
            bytes: Box::new([0; CAPACITY]),
            length: 0,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.length == 0
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }

    /// Adds all of the text. Returns `false` if it does not fit.
    pub fn push(&mut self, text: &str) -> bool {
        let end = self.length + text.len();
        let Some(free) = self.bytes.get_mut(self.length..end) else {
            return false;
        };
        free.copy_from_slice(text.as_bytes());
        self.length = end;
        true
    }

    /// Removes the last character.
    pub fn pop(&mut self) {
        let is_start = |byte: &u8| (byte & 0b1100_0000) != 0b1000_0000;
        let start = self.as_bytes().iter().rposition(is_start).unwrap_or(0);
        self.bytes[start..self.length].zeroize();
        self.length = start;
    }

    pub fn clear(&mut self) {
        self.bytes.zeroize();
        self.length = 0;
    }

    /// Hands over the password and starts with an empty one.
    pub fn take(&mut self) -> Self {
        std::mem::take(self)
    }
}

impl Default for Password {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Password {
    fn drop(&mut self) {
        self.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_whole_characters_and_clears_them() {
        let mut password = Password::new();
        assert!(password.push("aå€🐤"));
        for left in ["aå€", "aå", "a", "", ""] {
            password.pop();
            assert_eq!(password.as_bytes(), left.as_bytes());
            assert!(password.bytes[password.length..].iter().all(|&b| b == 0));
        }
    }

    #[test]
    fn does_not_take_half_a_character() {
        let mut password = Password::new();
        for _ in 0..CAPACITY - 1 {
            assert!(password.push("x"));
        }
        assert!(!password.push("å"));
        assert!(password.push("x"));
        assert!(!password.push("x"));
        assert_eq!(password.as_bytes().len(), CAPACITY);
    }

    #[test]
    fn clearing_and_taking_leave_nothing() {
        let mut password = Password::new();
        password.push("secret");
        let taken = password.take();
        assert_eq!(taken.as_bytes(), b"secret");
        assert!(password.is_empty());
        password.push("other");
        password.clear();
        assert!(password.is_empty() && password.bytes.iter().all(|&b| b == 0));
    }
}
