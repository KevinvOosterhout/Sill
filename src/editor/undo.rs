//! One current checkpoint and reversible UTF-8 edits shared by both panes.
use super::{VecDeque, changed_range};

struct Edit {
    start: usize,
    remove: usize,
    insert: String,
}

impl Edit {
    fn apply(self, text: &mut String) -> Self {
        let range = self.start..self.start + self.remove;
        let inverse = Self {
            start: self.start,
            remove: self.insert.len(),
            insert: text[range.clone()].to_owned(),
        };
        text.replace_range(range, &self.insert);
        inverse
    }
}

#[derive(Default)]
pub(super) struct History {
    checkpoint: Option<String>,
    past: VecDeque<Edit>,
    future: Vec<Edit>,
    // First and latest keystroke in the current typing group.
    typing: Option<(f64, f64)>,
}

impl History {
    pub(super) fn has_undo(&self, text: &str) -> bool {
        !self.past.is_empty() || self.checkpoint.as_deref().is_some_and(|s| s != text)
    }

    pub(super) fn has_redo(&self, text: &str) -> bool {
        !self.future.is_empty() && self.checkpoint.as_deref() == Some(text)
    }

    pub(super) fn add_undo(&mut self, text: &str) {
        self.typing = None;
        let Some(previous) = &mut self.checkpoint else {
            self.checkpoint = Some(text.to_owned());
            return;
        };
        if previous == text {
            return;
        }
        let (old, new) = changed_range(previous, text);
        self.future.clear();
        self.past.push_back(Edit {
            start: old.start,
            remove: new.len(),
            insert: previous[old.clone()].to_owned(),
        });
        previous.replace_range(old, &text[new]);
        // Keep the existing 24 checkpoint limit, including the current one.
        if self.past.len() >= 24 {
            self.past.pop_front();
        }
    }

    pub(super) fn begin_frame(&mut self, time: f64, text: &str) {
        if self.checkpoint.is_none() || self.typing.is_some_and(|(_, last)| time - last >= 1.) {
            self.add_undo(text);
        }
    }

    pub(super) fn edited(&mut self, time: f64, text: &str) {
        self.future.clear();
        let (first, last) = self.typing.get_or_insert((time, time));
        *last = time;
        if time - *first >= 30. {
            self.add_undo(text);
        }
    }

    pub(super) fn undo(&mut self, text: &str) -> Option<&String> {
        self.add_undo(text);
        let change = self.past.pop_back()?;
        let current = self.checkpoint.as_mut()?;
        self.future.push(change.apply(current));
        Some(current)
    }

    pub(super) fn redo(&mut self, text: &str) -> Option<&String> {
        if !self.has_redo(text) {
            self.future.clear();
            return None;
        }
        let current = self.checkpoint.as_mut()?;
        self.past.push_back(self.future.pop()?.apply(current));
        Some(current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn groups_typing_and_reverses_unicode_edits_without_retaining_full_snapshots() {
        let mut history = History::default();
        let base = "let café = 42;\n".repeat(5000);
        let first = format!("🦀{base}");
        let second = format!("λ{base}");
        history.begin_frame(0., &base);
        history.edited(0.1, &first);
        history.begin_frame(0.5, &first);
        history.edited(0.5, &second);
        history.begin_frame(1.6, &second);
        assert_eq!(history.past.len(), 1);
        assert!(history.past[0].insert.is_empty());
        assert_eq!(history.undo(&second), Some(&base));
        assert_eq!(history.redo(&base), Some(&second));
        assert_eq!(history.undo(&second), Some(&base));
        history.edited(2., &first);
        assert!(!history.has_redo(&first));
        assert_eq!(history.undo(&first), Some(&base));
    }
}
