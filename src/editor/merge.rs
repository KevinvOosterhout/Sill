use crate::history::{LineChange, line_changes};
use eframe::egui;
use std::io;

pub(super) struct Merge {
    parts: Vec<String>,
    conflicts: Vec<Conflict>,
    current: usize,
    result: Option<String>,
}

struct Conflict {
    base: String,
    editor: String,
    disk: String,
    choice: Option<bool>,
}

fn render(
    base: &[&str],
    start: usize,
    end: usize,
    source: &[&str],
    hunks: &[LineChange],
) -> String {
    let mut result = String::new();
    let mut at = start;
    for hunk in hunks {
        result.extend(base[at..hunk.old.start].iter().copied());
        result.extend(source[hunk.new.clone()].iter().copied());
        at = hunk.old.end;
    }
    result.extend(base[at..end].iter().copied());
    result
}

impl Merge {
    pub(super) fn new(base: &str, editor: &str, disk: &str) -> io::Result<Self> {
        let changes = [line_changes(base, editor), line_changes(base, disk)];
        let [base, editor, disk] =
            [base, editor, disk].map(|s| s.split_inclusive('\n').collect::<Vec<_>>());
        let mut parts = vec![String::new()];
        let mut conflicts = Vec::new();
        let mut at = 0;
        let mut next = [0, 0];
        let upcoming = |next: [usize; 2]| {
            (0..2)
                .filter_map(|side| {
                    let change = changes[side].get(next[side])?;
                    Some((change.old.start, change.old.end, side))
                })
                .min()
        };
        while let Some((start, mut end, side)) = upcoming(next) {
            let from = next;
            next[side] += 1;
            // Group overlapping edits, including simultaneous insertions at the same gap.
            while let Some((left, right, side)) = upcoming(next) {
                if left >= end && !(left == start && right == start) {
                    break;
                }
                end = end.max(right);
                next[side] += 1;
            }
            let part = parts.last_mut().unwrap();
            part.extend(base[at..start].iter().copied());
            let local = render(&base, start, end, &editor, &changes[0][from[0]..next[0]]);
            let external = render(&base, start, end, &disk, &changes[1][from[1]..next[1]]);
            if from[0] == next[0] {
                part.push_str(&external);
            } else if from[1] == next[1] || local == external {
                part.push_str(&local);
            } else {
                conflicts.push(Conflict {
                    base: base[start..end].concat(),
                    editor: local,
                    disk: external,
                    choice: None,
                });
                parts.push(String::new());
            }
            at = end;
        }
        parts.last_mut().unwrap().extend(base[at..].iter().copied());
        let mut merge = Self {
            parts,
            conflicts,
            current: 0,
            result: None,
        };
        merge.combine();
        Ok(merge)
    }

    fn combine(&mut self) {
        let mut text = self.parts[0].clone();
        for (conflict, tail) in self.conflicts.iter().zip(&self.parts[1..]) {
            let Some(local) = conflict.choice else { return };
            text.push_str(if local {
                &conflict.editor
            } else {
                &conflict.disk
            });
            text.push_str(tail);
        }
        self.result = Some(text);
    }

    pub(super) fn ui(&mut self, ui: &mut egui::Ui) -> Option<String> {
        if let Some(text) = &mut self.result {
            ui.label("Review the merged text. Apply updates the editor. Save separately to write the file.");
            egui::ScrollArea::both()
                .max_height(crate::theme::dialog::remaining_height(ui, 60.).clamp(90., 380.))
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(text)
                            .code_editor()
                            .desired_width(f32::INFINITY)
                            .desired_rows(10),
                    );
                });
            return ui.button("Apply to Editor").clicked().then(|| text.clone());
        }
        let count = self.conflicts.len();
        let conflict = &mut self.conflicts[self.current];
        ui.label(format!("Conflict {} of {count}", self.current + 1));
        egui::ScrollArea::vertical()
            .id_salt(self.current)
            .max_height(crate::theme::dialog::remaining_height(ui, 78.).clamp(90., 340.))
            .show(ui, |ui| {
                for (name, value) in [
                    ("Last saved", &conflict.base),
                    ("Editor", &conflict.editor),
                    ("On disk", &conflict.disk),
                ] {
                    ui.strong(name);
                    ui.monospace(if value.is_empty() { "(empty)" } else { value });
                }
            });
        let mut selected = false;
        ui.horizontal(|ui| {
            if ui
                .add_enabled(self.current > 0, egui::Button::new("Previous"))
                .clicked()
            {
                self.current -= 1;
            }
            for (label, local) in [("Keep editor", true), ("Use disk", false)] {
                if ui
                    .selectable_label(conflict.choice == Some(local), label)
                    .clicked()
                {
                    conflict.choice = Some(local);
                    selected = true;
                }
            }
        });
        if selected {
            if self.current + 1 < count {
                self.current += 1;
            } else {
                self.combine();
            }
        }
        None
    }
}

#[test]
fn three_way_merge_handles_disjoint_overlapping_and_identical_changes() {
    let merged = Merge::new("a\nb\nc\n", "A\nb\nc\n", "a\nb\nC\n").unwrap();
    assert_eq!(merged.result.unwrap(), "A\nb\nC\n");
    let mut merge = Merge::new("a\nb\nc\n", "ours\nb\nC\n", "theirs\nb\nC\n").unwrap();
    assert_eq!(merge.conflicts.len(), 1);
    assert!(merge.result.is_none());
    merge.conflicts[0].choice = Some(false);
    merge.combine();
    assert_eq!(merge.result.unwrap(), "theirs\nb\nC\n");
    assert_eq!(
        Merge::new("a", "one\na", "two\na").unwrap().conflicts.len(),
        1
    );
    assert_eq!(
        Merge::new("a\nb\nc", "b\nc", "a\nb\n")
            .unwrap()
            .result
            .unwrap(),
        "b\n"
    );
}
