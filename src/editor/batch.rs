//! Shared limits for review and the final all-or-nothing buffer update.
use super::Editor;
use eframe::egui;
use std::{collections::HashSet, io, path::Path};

const UNDO_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const RECOVERY_BYTES: usize = 32 * 1024 * 1024;
pub(crate) const RECOVERY_FILES: usize = 128;

#[derive(Default)]
pub(crate) struct BatchImpact {
    files: usize,
    originals: usize,
    drafts: usize,
    recovery: usize,
}

impl Editor {
    // Count saved versions as well as edited text, including unrelated dirty tabs.
    pub(crate) fn batch_impact<'a>(
        &self,
        changes: impl Iterator<Item = (&'a Path, usize, usize, usize)>,
    ) -> BatchImpact {
        let mut impact = BatchImpact::default();
        let mut paths = HashSet::new();
        for (path, original, saved, edited) in changes {
            paths.insert(path);
            impact.files += 1;
            impact.originals += original;
            impact.recovery += saved + edited;
            impact.drafts += 1;
        }
        for doc in self
            .documents
            .iter()
            .filter(|d| d.dirty && !paths.contains(d.path.as_path()))
        {
            impact.drafts += 1;
            impact.recovery += doc.saved_text.len() + doc.text.len();
        }
        impact
    }
}

impl BatchImpact {
    pub(crate) fn check(&self) -> io::Result<()> {
        if self.files > 1 {
            if self.originals > UNDO_BYTES {
                return Err(io::Error::other(
                    "Original text exceeds the 16 MiB batch undo limit. Select fewer files.",
                ));
            }
            if self.drafts > RECOVERY_FILES || self.recovery > RECOVERY_BYTES {
                return Err(io::Error::other(
                    "Edits exceed the 128 file / 32 MiB recovery limit. Save other edits or select fewer files.",
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn review(&self, ui: &mut egui::Ui) -> bool {
        if let Err(error) = self.check() {
            ui.colored_label(ui.visuals().error_fg_color, error.to_string());
            return false;
        }
        if self.files > 1 {
            ui.label(format!("Batch undo available · Recovery estimate: {} of 128 files, {:.1} of 32 MiB",
                self.drafts, self.recovery as f64 / 1048576.))
                .on_hover_text("Use Edit → Revert Last Multi-File Text Edit while all affected tabs remain open and unchanged. Journal encoding and any deferred drafts can use additional space.");
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn encoded_overflow_stops_all_text_edits() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let plain = root.join("first");
        let wide = root.join("second");
        fs::write(&plain, "original")?;
        fs::write(&wide, [0xff, 0xfe, b'a', 0])?;
        let mut editor = Editor::default();
        editor.open(&plain)?;
        let error = editor
            .stage_changes(&root, vec![plain.clone(), wide.clone()], |path, _| {
                Ok(if path == wide {
                    "a".repeat(1024 * 1024)
                } else {
                    "edited".into()
                })
            })
            .unwrap_err();
        assert!(error.to_string().contains("encoded file"));
        assert_eq!(editor.active_document().unwrap().text, "original");
        assert!(editor.dirty_paths().is_empty());
        Ok(())
    }

    #[test]
    fn rejects_oversized_batches_before_mutation_and_preserves_undo() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let mut editor = Editor::default();
        let paths = (0..129)
            .map(|i| root.join(format!("{i}.txt")))
            .collect::<Vec<_>>();
        for path in &paths {
            fs::write(path, "base")?;
        }
        editor.stage_changes(&root, paths[..2].to_vec(), |_, _| Ok("first".into()))?;
        let error = editor
            .stage_changes(&root, paths.clone(), |_, _| Ok("second".into()))
            .unwrap_err();
        assert!(error.to_string().contains("recovery"));
        assert_eq!(editor.documents().len(), 2);
        assert_eq!(editor.documents()[0].text, "first");
        editor.undo_batch()?;
        assert_eq!(editor.documents()[0].text, "base");
        let big = editor.batch_impact(
            paths
                .iter()
                .take(9)
                .map(|p| (p.as_path(), 2 * 1024 * 1024, 1024, 1024)),
        );
        assert!(big.check().unwrap_err().to_string().contains("undo"));
        Ok(())
    }
}
