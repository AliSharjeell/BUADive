#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DraftKey {
    Left,
    Right,
    Home,
    End,
    Backspace,
    Delete,
    SelectAll,
    Copy,
    Cut,
    Paste,
}

#[cfg(any(windows, test))]
#[derive(Debug, PartialEq, Eq)]
pub(super) enum DraftAction {
    Handled,
    Copy(String),
    Cut(String),
    Paste,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct DraftInput {
    text: String,
    caret: usize,
    anchor: Option<usize>,
}

impl DraftInput {
    #[cfg(test)]
    pub(super) fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let caret = text.len();
        Self { text, caret, anchor: None }
    }

    pub(super) fn text(&self) -> &str {
        &self.text
    }

    pub(super) fn caret(&self) -> usize {
        self.caret
    }

    pub(super) fn selection(&self) -> Option<(usize, usize)> {
        self.anchor
            .filter(|&anchor| anchor != self.caret)
            .map(|anchor| (anchor.min(self.caret), anchor.max(self.caret)))
    }

    #[cfg(any(windows, test))]
    pub(super) fn selected_text(&self) -> Option<&str> {
        let (start, end) = self.selection()?;
        Some(&self.text[start..end])
    }

    pub(super) fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    #[cfg(any(windows, test))]
    pub(super) fn clear(&mut self) {
        self.text.clear();
        self.caret = 0;
        self.anchor = None;
    }

    #[cfg(any(windows, test))]
    pub(super) fn insert_text(&mut self, text: &str) {
        let mut single_line = String::with_capacity(text.len());
        for ch in text.chars() {
            match ch {
                '\r' | '\n' if !single_line.ends_with(' ') => single_line.push(' '),
                '\r' | '\n' | '\t' => {}
                c if !c.is_control() => single_line.push(c),
                _ => {}
            }
        }
        let (start, end) = self.selection().unwrap_or((self.caret, self.caret));
        self.text.replace_range(start..end, &single_line);
        self.caret = start + single_line.len();
        self.anchor = None;
    }

    #[cfg(any(windows, test))]
    pub(super) fn handle_key(&mut self, key: DraftKey, by_word: bool, extend: bool) -> DraftAction {
        match key {
            DraftKey::Left => self.move_left(by_word, extend),
            DraftKey::Right => self.move_right(by_word, extend),
            DraftKey::Home => self.move_to(0, extend),
            DraftKey::End => self.move_to(self.text.len(), extend),
            DraftKey::Backspace => self.backspace(by_word),
            DraftKey::Delete => self.delete_forward(by_word),
            DraftKey::SelectAll => {
                self.anchor = Some(0);
                self.caret = self.text.len();
            }
            DraftKey::Copy => {
                return self.selected_text().map_or(DraftAction::Handled, |text| {
                    DraftAction::Copy(text.to_string())
                });
            }
            DraftKey::Cut => {
                if let Some(text) = self.selected_text().map(str::to_string) {
                    return DraftAction::Cut(text);
                }
            }
            DraftKey::Paste => return DraftAction::Paste,
        }
        DraftAction::Handled
    }

    #[cfg(any(windows, test))]
    fn move_left(&mut self, by_word: bool, extend: bool) {
        let target = if !extend && !by_word {
            self.selection().map(|(start, _)| start)
                .unwrap_or_else(|| previous_boundary(&self.text, self.caret))
        } else if by_word {
            previous_word_boundary(&self.text, self.caret)
        } else {
            previous_boundary(&self.text, self.caret)
        };
        self.move_to(target, extend);
    }

    #[cfg(any(windows, test))]
    fn move_right(&mut self, by_word: bool, extend: bool) {
        let target = if !extend && !by_word {
            self.selection().map(|(_, end)| end)
                .unwrap_or_else(|| next_boundary(&self.text, self.caret))
        } else if by_word {
            next_word_boundary(&self.text, self.caret)
        } else {
            next_boundary(&self.text, self.caret)
        };
        self.move_to(target, extend);
    }

    #[cfg(any(windows, test))]
    fn move_to(&mut self, target: usize, extend: bool) {
        if extend {
            self.anchor.get_or_insert(self.caret);
        } else {
            self.anchor = None;
        }
        self.caret = target;
    }

    #[cfg(any(windows, test))]
    fn backspace(&mut self, by_word: bool) {
        if self.delete_selection() {
            return;
        }
        let start = if by_word {
            previous_word_boundary(&self.text, self.caret)
        } else {
            previous_boundary(&self.text, self.caret)
        };
        self.text.replace_range(start..self.caret, "");
        self.caret = start;
    }

    #[cfg(any(windows, test))]
    fn delete_forward(&mut self, by_word: bool) {
        if self.delete_selection() {
            return;
        }
        let end = if by_word {
            next_word_boundary(&self.text, self.caret)
        } else {
            next_boundary(&self.text, self.caret)
        };
        self.text.replace_range(self.caret..end, "");
    }

    #[cfg(any(windows, test))]
    pub(super) fn delete_selection_if(&mut self, expected: &str) -> bool {
        if self.selected_text() != Some(expected) {
            return false;
        }
        self.delete_selection()
    }

    #[cfg(any(windows, test))]
    fn delete_selection(&mut self) -> bool {
        let Some((start, end)) = self.selection() else { return false };
        self.text.replace_range(start..end, "");
        self.caret = start;
        self.anchor = None;
        true
    }
}

#[cfg(any(windows, test))]
fn previous_boundary(text: &str, at: usize) -> usize {
    text[..at].char_indices().next_back().map_or(0, |(idx, _)| idx)
}

#[cfg(any(windows, test))]
fn next_boundary(text: &str, at: usize) -> usize {
    text[at..].chars().next().map_or(at, |ch| at + ch.len_utf8())
}

#[cfg(any(windows, test))]
fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

#[cfg(any(windows, test))]
fn previous_word_boundary(text: &str, at: usize) -> usize {
    let mut cursor = at;
    while let Some((idx, ch)) = text[..cursor].char_indices().next_back() {
        if !ch.is_whitespace() { break; }
        cursor = idx;
    }
    let Some((_, first)) = text[..cursor].char_indices().next_back() else { return 0 };
    let word = is_word_char(first);
    while let Some((idx, ch)) = text[..cursor].char_indices().next_back() {
        if ch.is_whitespace() || is_word_char(ch) != word { break; }
        cursor = idx;
    }
    cursor
}

#[cfg(any(windows, test))]
fn next_word_boundary(text: &str, at: usize) -> usize {
    let mut cursor = at;
    while let Some(ch) = text[cursor..].chars().next() {
        if !ch.is_whitespace() { break; }
        cursor += ch.len_utf8();
    }
    let Some(first) = text[cursor..].chars().next() else { return text.len() };
    let word = is_word_char(first);
    while let Some(ch) = text[cursor..].chars().next() {
        if ch.is_whitespace() || is_word_char(ch) != word { break; }
        cursor += ch.len_utf8();
    }
    cursor
}

#[test]
fn arrow_keys_move_the_caret_before_inserting_text() {
    let mut draft = DraftInput::new("abcd");

    draft.handle_key(DraftKey::Left, false, false);
    draft.insert_text("X");

    assert_eq!(draft.text(), "abcXd");
}

#[test]
fn shift_arrows_select_text_and_typing_replaces_it() {
    let mut draft = DraftInput::new("hello");
    draft.handle_key(DraftKey::Left, false, false);
    draft.handle_key(DraftKey::Left, false, true);
    draft.handle_key(DraftKey::Left, false, true);

    assert_eq!(draft.selected_text(), Some("ll"));

    draft.insert_text("X");

    assert_eq!(draft.text(), "heXo");
    assert_eq!(draft.selected_text(), None);
}

#[test]
fn control_backspace_deletes_the_previous_word() {
    let mut draft = DraftInput::new("Open calculator");

    draft.handle_key(DraftKey::Backspace, true, false);

    assert_eq!(draft.text(), "Open ");
}

#[test]
fn copy_returns_selected_text_and_paste_replaces_selection() {
    let mut draft = DraftInput::new("one two");
    draft.handle_key(DraftKey::SelectAll, false, false);

    assert_eq!(
        draft.handle_key(DraftKey::Copy, false, false),
        DraftAction::Copy("one two".to_string())
    );

    draft.insert_text("new\r\ncommand");

    assert_eq!(draft.text(), "new command");
}

#[test]
fn cut_preserves_text_until_clipboard_write_succeeds() {
    let mut draft = DraftInput::new("remove me");
    draft.handle_key(DraftKey::SelectAll, false, false);

    assert_eq!(
        draft.handle_key(DraftKey::Cut, false, false),
        DraftAction::Cut("remove me".to_string())
    );
    assert_eq!(draft.text(), "remove me");
    assert!(draft.delete_selection_if("remove me"));
    assert!(draft.is_empty());
}
