//! The line the user types in.

#[derive(Debug, Default)]
pub struct Input {
    text: String,
    /// In bytes, always between two characters.
    cursor: usize,
}

impl Input {
    pub fn text(&self) -> &str {
        &self.text
    }

    /// What is before and after the cursor.
    pub fn parts(&self) -> (&str, &str) {
        self.text.split_at(self.cursor)
    }

    pub fn insert(&mut self, text: &str) {
        self.text.insert_str(self.cursor, text);
        self.cursor += text.len();
    }

    pub fn left(&mut self) {
        self.cursor -= self.parts().0.chars().next_back().map_or(0, char::len_utf8);
    }

    pub fn right(&mut self) {
        self.cursor += self.parts().1.chars().next().map_or(0, char::len_utf8);
    }

    pub fn home(&mut self) {
        self.cursor = 0;
    }

    pub fn end(&mut self) {
        self.cursor = self.text.len();
    }

    pub fn backspace(&mut self) {
        let end = self.cursor;
        self.left();
        self.text.drain(self.cursor..end);
    }

    pub fn delete(&mut self) {
        let start = self.cursor;
        self.right();
        self.text.drain(start..self.cursor);
        self.cursor = start;
    }

    /// Removes the word before the cursor, with the space after it.
    pub fn delete_word(&mut self) {
        let before = self.parts().0.trim_end();
        let space = before.char_indices().rfind(|(_, c)| c.is_whitespace());
        let start = space.map_or(0, |(index, space)| index + space.len_utf8());
        self.text.drain(start..self.cursor);
        self.cursor = start;
    }

    /// Removes everything before the cursor.
    pub fn delete_to_start(&mut self) {
        self.text.drain(..self.cursor);
        self.cursor = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_at_the_cursor() {
        let mut input = Input::default();
        input.insert("aé");
        input.left();
        input.insert("b");
        assert_eq!(input.parts(), ("ab", "é"));
        input.delete();
        input.delete();
        assert_eq!(input.parts(), ("ab", ""));
        input.home();
        input.backspace();
        input.left();
        input.right();
        input.backspace();
        assert_eq!(input.parts(), ("", "b"));
        input.end();
        input.right();
        assert_eq!(input.parts(), ("b", ""));
    }

    #[test]
    fn deletes_words() {
        let mut input = Input::default();
        input.insert("one two  ");
        input.delete_word();
        assert_eq!(input.text(), "one ");
        input.delete_word();
        input.delete_word();
        assert_eq!(input.text(), "");
        input.insert("one two");
        input.left();
        input.delete_to_start();
        assert_eq!(input.parts(), ("", "o"));
    }
}
