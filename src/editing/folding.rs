use super::{CodeStructure, EditorCommand, View, rebase_folds};
use std::ops::Range;

impl View {
    pub(crate) fn retain_folds(&mut self, regions: &[Range<usize>]) {
        let count = self.folded.len();
        self.folded.retain(|fold| {
            regions
                .binary_search_by_key(&fold.start, |region| region.start)
                .is_ok_and(|index| regions[index] == *fold)
                || self.custom_folds.contains(fold)
        });
        self.custom_folds.retain(|fold| self.folded.contains(fold));
        self.reset_cursor |= count != self.folded.len();
    }

    pub(super) fn rebase_active_folds(&mut self, old: &Range<usize>, inserted: usize) {
        rebase_folds(&mut self.folded, old, inserted);
        rebase_folds(&mut self.custom_folds, old, inserted);
    }

    pub(super) fn folding_command(
        &mut self,
        command: EditorCommand,
        text: &str,
        structure: &CodeStructure,
    ) {
        let selection = self.selection.clone().unwrap_or_default();
        let caret = if self.selection_backwards {
            selection.start
        } else {
            selection.end
        };
        let row_end = text[caret..].find('\n').map_or(text.len(), |at| caret + at);
        match command {
            EditorCommand::ExpandFoldDepth { depth, all } => {
                let root = (!all)
                    .then(|| active_fold(&structure.folds, caret, row_end))
                    .flatten();
                if !all && root.is_none() {
                    return;
                }
                let mut ancestors: Vec<&Range<usize>> = Vec::new();
                let mut expand = Vec::new();
                for region in &structure.folds {
                    if root.is_some_and(|root| region.start < root.start || region.end > root.end) {
                        continue;
                    }
                    while ancestors.last().is_some_and(|outer| region.end > outer.end) {
                        ancestors.pop();
                    }
                    ancestors.push(region);
                    if ancestors.len() <= usize::from(depth) {
                        expand.push(region.clone());
                    }
                }
                self.set_folds(&expand, false);
            }
            EditorCommand::FoldDocumentation(collapse) => {
                self.set_folds(&structure.documentation, collapse);
            }
            EditorCommand::FoldSelection => {
                let remove = self
                    .custom_folds
                    .iter()
                    .find(|region| {
                        region.start <= caret && caret <= region.end && self.folded.contains(region)
                    })
                    .cloned();
                if let Some(region) = remove {
                    self.custom_folds.retain(|fold| *fold != region);
                    self.folded.retain(|fold| *fold != region);
                    self.reset_cursor = true;
                } else if !selection.is_empty() && self.custom_folds.len() < 256 {
                    self.custom_folds.push(selection.clone());
                    self.set_folds(&[selection], true);
                }
            }
            EditorCommand::FoldCodeBlock => {
                if let Some(region) = active_fold(&structure.blocks, caret, row_end) {
                    self.set_folds(std::slice::from_ref(region), true);
                }
            }
            _ => {}
        }
    }
}

fn active_fold(regions: &[Range<usize>], caret: usize, row_end: usize) -> Option<&Range<usize>> {
    let end = regions.partition_point(|range| range.start <= row_end);
    regions[..end].iter().rev().find(|range| caret <= range.end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{editing::code_structure, editor::Syntax};

    #[test]
    fn expanding_fold_depth_preserves_deeper_fold_state() {
        let text = "fn outer() {\n    for value in x {\n        if ready {\n            f(value);\n        }\n    }\n}\n";
        let structure = code_structure(Syntax::Rust, text);
        let mut view = View {
            folded: structure.folds.clone(),
            ..View::default()
        };
        view.folding_command(
            EditorCommand::ExpandFoldDepth {
                depth: 2,
                all: true,
            },
            text,
            &structure,
        );
        assert_eq!(view.folded, structure.folds[2..]);
    }

    #[test]
    fn documentation_and_manual_regions_survive_layout_revalidation() {
        let text = "/// First line.\n/// Second line.\nfn sample() {\n    example();\n}\n";
        let structure = code_structure(Syntax::Rust, text);
        let mut view = View::default();
        view.folding_command(EditorCommand::FoldDocumentation(true), text, &structure);
        let line_ends: Vec<_> = text.match_indices('\n').map(|(index, _)| index).collect();
        assert_eq!(
            view.folded,
            std::slice::from_ref(&(line_ends[0]..line_ends[1]))
        );
        view.folding_command(EditorCommand::FoldDocumentation(false), text, &structure);
        let start = text.find("example").unwrap();
        view.set_selection(Some(start..start + 7));
        view.folding_command(EditorCommand::FoldSelection, text, &structure);
        view.retain_folds(&structure.folds);
        assert_eq!(view.folded, std::slice::from_ref(&(start..start + 7)));
        view.rebase_active_folds(&(0..0), 1);
        assert_eq!(
            view.custom_folds,
            std::slice::from_ref(&(start + 1..start + 8))
        );
    }
}
