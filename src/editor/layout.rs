//! Keep one document layout per pane across launcher and project viewport passes.
use eframe::egui::{self, Galley, epaint::text::FontsView, text::LayoutJob};
use std::sync::Arc;

// egui drops unused galleys every pass. Keep one tiny entry live even when a
// different viewport paints. Its identity changes on font atlas replacement,
// cache eviction, or a change in pixels per point. Cached glyph UVs are only
// safe while egui still returns the very same allocation.
fn font_key(fonts: &mut FontsView<'_>) -> Arc<Galley> {
    fonts.layout_no_wrap(
        String::new(),
        egui::FontId::monospace(14.),
        egui::Color32::TRANSPARENT,
    )
}

pub(crate) fn install(ctx: &egui::Context) {
    ctx.on_begin_pass(
        "Editor font cache",
        Arc::new(|ctx| {
            ctx.fonts_mut(font_key);
        }),
    );
}

#[derive(Default)]
pub(super) struct Cache {
    key: Option<Arc<Galley>>,
    document: Option<Arc<Galley>>,
    blocks: Vec<Arc<Galley>>,
    // Half-open source offsets for each block, even for geometry-only blocks.
    ranges: Vec<std::ops::Range<usize>>,
    geometry_only: Vec<bool>,
    painted: Option<std::ops::Range<f32>>,
}

impl Cache {
    #[cfg(test)]
    fn layout(&mut self, fonts: &mut FontsView<'_>, job: &Arc<LayoutJob>) -> Arc<Galley> {
        self.layout_viewport(fonts, job, None)
    }

    pub(super) fn layout_viewport(
        &mut self,
        fonts: &mut FontsView<'_>,
        job: &Arc<LayoutJob>,
        visible: Option<std::ops::Range<f32>>,
    ) -> Arc<Galley> {
        // Preserve the full text for TextEdit, including search, copy and IME.
        // For fixed-pitch ASCII outside the overscan area, spaces have exactly
        // the same cursor advances but require no glyph meshes. Accessibility
        // reads individual glyph characters and always gets complete rows.
        let visible =
            visible.filter(|_| job.text.len() >= 32768 && !job.wrap.max_width.is_finite());
        let key = font_key(fonts);
        if self.key.as_ref().is_some_and(|old| Arc::ptr_eq(old, &key)) {
            if let Some(previous) = &self.document
                && (Arc::ptr_eq(&previous.job, job) || previous.job == *job)
                && match (&self.painted, &visible) {
                    (None, _) => true,
                    (Some(p), Some(v)) => p.start <= v.start && p.end >= v.end,
                    _ => false,
                }
            {
                return previous.clone();
            }
        } else {
            self.blocks.clear();
            self.ranges.clear();
            self.geometry_only.clear();
            self.key = Some(key.clone());
        }

        let ends = self.block_ends(&job.text);
        self.painted = visible.and_then(|v| {
            let font = &job.sections.first()?.format.font_id;
            let width = fonts.glyph_width(font, ' ');
            let mono = (b'!'..=b'~').all(|c| fonts.glyph_width(font, char::from(c)) == width);
            mono.then_some(v.start - 1024.0..v.end + 1024.0)
        });
        if ends.len() == 1 {
            self.blocks.clear();
            self.ranges.clear();
            self.geometry_only.clear();
            self.painted = None;
            let galley = fonts.layout_job((**job).clone());
            self.document = Some(galley.clone());
            return galley;
        }
        let mut start = 0;
        let mut y = 0.0;
        for (index, &end) in ends.iter().enumerate() {
            let first = job.sections.partition_point(|s| s.byte_range.end <= start);
            let last = job.sections.partition_point(|s| s.byte_range.start <= end);
            let sections = &job.sections[first..last];
            let text = &job.text[start..end];
            let previous = self.blocks.get(index);
            let was_geometry = self.geometry_only.get(index).copied().unwrap_or(false);
            let mut geometry = None;
            if let Some(band) = &self.painted
                && (y < band.start || y > band.end)
            {
                let font = &job.sections[0].format.font_id;
                if was_geometry
                    && let Some(block) = previous
                    && block
                        .job
                        .sections
                        .first()
                        .is_some_and(|s| &s.format.font_id == font)
                    && self
                        .document
                        .as_ref()
                        .is_some_and(|old| &old.job.text[self.ranges[index].clone()] == text)
                {
                    geometry = Some(block.clone());
                } else if text
                    .bytes()
                    .all(|c| matches!(c, b' '..=b'~' | b'\n' | b'\t'))
                    && sections.iter().all(|s| {
                        &s.format.font_id == font
                            && s.format.line_height.is_none()
                            && s.format.extra_letter_spacing == 0.
                            && s.leading_space == 0.
                    })
                {
                    let blank = text
                        .bytes()
                        .map(|b| match b {
                            b'\n' | b'\t' => char::from(b),
                            _ => ' ',
                        })
                        .collect();
                    geometry = Some(fonts.layout_job(LayoutJob::simple(
                        blank,
                        font.clone(),
                        egui::Color32::TRANSPARENT,
                        f32::INFINITY,
                    )));
                }
                // Use actual block heights, including tabs and empty lines.
                if geometry
                    .as_ref()
                    .is_some_and(|g| y <= band.end && y + g.rect.height() >= band.start)
                {
                    geometry = None;
                }
            }
            let hidden = geometry.is_some();
            let block = if let Some(geometry) = geometry {
                geometry
            } else {
                let local = |s: &egui::text::LayoutSection| {
                    let r = &s.byte_range;
                    let space = if r.start < start { 0. } else { s.leading_space };
                    (r.start.saturating_sub(start)..r.end.min(end) - start, space)
                };
                // Text can be identical but its highlighting may have changed,
                // for instance when an edit starts a multiline comment.
                let reusable = !was_geometry
                    && previous.is_some_and(|block| {
                        let old = &block.job;
                        old.text == text
                            && old.wrap == job.wrap
                            && old.sections.len() == sections.len()
                            && old.sections.iter().zip(sections).all(|(a, b)| {
                                let (range, space) = local(b);
                                a.byte_range == range
                                    && a.leading_space == space
                                    && a.format == b.format
                            })
                    });
                if reusable {
                    self.blocks[index].clone()
                } else {
                    fonts.layout_job(LayoutJob {
                        text: text.to_owned(),
                        sections: sections
                            .iter()
                            .map(|s| {
                                let (byte_range, leading_space) = local(s);
                                egui::text::LayoutSection {
                                    byte_range,
                                    leading_space,
                                    format: s.format.clone(),
                                }
                            })
                            .collect(),
                        wrap: job.wrap.clone(),
                        ..Default::default()
                    })
                }
            };
            let scale = key.pixels_per_point;
            y = ((y + block.rect.height()) * scale).round() / scale;
            if index == self.blocks.len() {
                self.blocks.push(block);
                self.ranges.push(start..end);
                self.geometry_only.push(hidden);
            } else {
                self.blocks[index] = block;
                self.ranges[index] = start..end;
                self.geometry_only[index] = hidden;
            }
            start = end + 1;
        }
        self.blocks.truncate(ends.len());
        self.ranges.truncate(ends.len());
        self.geometry_only.truncate(ends.len());
        let galley = Arc::new(Galley::concat(
            job.clone(),
            &self.blocks,
            key.pixels_per_point,
        ));
        self.document = Some(galley.clone());
        galley
    }

    fn block_ends(&self, text: &str) -> Vec<usize> {
        // Keep the following blocks aligned when a small edit adds or
        // removes lines. Rebalance after a block grows beyond 64 lines.
        let mut ends = Vec::new();
        let mut start = 0;
        if let Some(old) = &self.document {
            for range in &self.ranges {
                let previous = &old.job.text[range.clone()];
                let old_end = range.end;
                if old_end == old.job.text.len() {
                    break;
                }

                let rest = &text[start..];
                let end = if rest
                    .strip_prefix(previous)
                    .is_some_and(|s| s.starts_with('\n'))
                {
                    start + previous.len()
                } else {
                    let Some(changed) = rest.strip_suffix(&old.job.text[old_end..]) else {
                        break;
                    };
                    if changed.is_empty()
                        || changed.ends_with('\n')
                        || changed.matches('\n').nth(63).is_some()
                    {
                        break;
                    }
                    start + changed.len()
                };
                if end + 1 >= text.len() {
                    break;
                }
                ends.push(end);
                start = end + 1;
            }
        }
        // egui inserts a newline between galleys. Keep the final newline
        // in the last block so its empty cursor row survives.
        ends.extend(
            text[start..]
                .match_indices('\n')
                .map(|(i, _)| start + i)
                .filter(|&i| i > start && i + 1 < text.len() && text.as_bytes()[i - 1] != b'\n')
                .skip(31)
                .step_by(32),
        );
        ends.push(text.len());
        ends
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Color32, FontId};

    fn sample() -> LayoutJob {
        let mut job = LayoutJob::default();
        for i in 0..40 {
            for (s, color) in [
                ("fn ", Color32::BLUE),
                (
                    format!("café_{i}() {{\n    println!(\"🦀\");\n}}\n").as_str(),
                    Color32::WHITE,
                ),
            ] {
                job.append(
                    s,
                    0.,
                    egui::TextFormat::simple(FontId::monospace(14.), color),
                );
            }
        }
        job
    }

    #[test]
    fn cached_layout_matches_egui_through_edits_recoloring_and_reflow() {
        let ctx = egui::Context::default();
        let mut cache = Cache::default();
        for scale in [1., 1.25, 2.] {
            ctx.set_pixels_per_point(scale);
            let _ = ctx.run(Default::default(), |ctx| {
                ctx.fonts_mut(|fonts| {
                    let mut job = sample();
                    let mut check = |job: &LayoutJob| {
                        let cached = cache.layout(fonts, &Arc::new(job.clone()));
                        let fresh = fonts.layout_job(job.clone());
                        assert_eq!(cached.rows.len(), fresh.rows.len());
                        for (a, b) in cached.rows.iter().zip(&fresh.rows) {
                            assert_eq!(a.pos, b.pos);
                            assert_eq!(a.row, b.row);
                        }
                        assert_eq!(cached.rect, fresh.rect);
                        assert_eq!(cached.mesh_bounds, fresh.mesh_bounds);
                        cached
                    };
                    let first = check(&job);
                    job.text.replace_range(0..1, "x");
                    let edited = check(&job);
                    assert!(Arc::ptr_eq(&first.rows[80].row, &edited.rows[80].row));
                    job.sections[50].format.color = Color32::RED;
                    check(&job);
                    job.wrap.max_width = 85.;
                    check(&job);
                    job.text.pop();
                    job.sections.last_mut().unwrap().byte_range.end -= 1;
                    check(&job);
                });
            });
        }
    }

    #[test]
    fn line_edits_preserve_unaffected_blocks_and_cursor_rows() {
        let ctx = egui::Context::default();
        let mut cache = Cache::default();
        let tail = (0..100).map(|i| format!("row {i}\n")).collect::<String>();
        let mut previous = None;
        for prefix in ["", "λ\n\n", "λ\n", ""] {
            let job = Arc::new(LayoutJob::simple(
                format!("{prefix}{tail}\n"),
                FontId::monospace(14.),
                Color32::WHITE,
                f32::INFINITY,
            ));
            let _ = ctx.run(Default::default(), |ctx| {
                ctx.fonts_mut(|fonts| {
                    let actual = cache.layout(fonts, &job);
                    let fresh = fonts.layout_job((*job).clone());
                    assert!(actual.rows == fresh.rows);
                    assert_eq!(actual.end(), fresh.end());
                    let unchanged = &cache.blocks[1];
                    if let Some(old) = &previous {
                        assert!(Arc::ptr_eq(old, unchanged));
                    }
                    previous = Some(unchanged.clone());
                });
            });
        }
    }

    #[test]
    fn viewport_preserves_geometry_and_reveals_exact_source_on_scroll() {
        let ctx = egui::Context::default();
        crate::theme::apply_style(&ctx);
        let mut cache = Cache::default();
        let text = (0..2400)
            .map(|i| format!("\tfn row_{i}() {{ test(42); }}\n"))
            .collect();
        let job = Arc::new(LayoutJob::simple(
            text,
            FontId::monospace(14.),
            Color32::WHITE,
            f32::INFINITY,
        ));
        for scale in [1., 1.25, 2.] {
            ctx.set_pixels_per_point(scale);
            let _ = ctx.run(Default::default(), |ctx| {
                ctx.fonts_mut(|fonts| {
                    let fresh = fonts.layout_job((*job).clone());
                    for top in [0., 10000., fresh.rect.bottom() - 750., 500.] {
                        let window = top..top + 750.;
                        let visible = cache.layout_viewport(fonts, &job, Some(window.clone()));
                        assert!(cache.geometry_only.contains(&true));
                        assert_eq!(visible.text(), job.text);
                        assert_eq!(visible.end(), fresh.end());
                        assert_eq!(visible.rect, fresh.rect);
                        assert!(visible.num_vertices < fresh.num_vertices / 3);
                        for (row, expected) in visible.rows.iter().zip(&fresh.rows) {
                            assert_eq!(row.pos, expected.pos);
                            assert_eq!(row.size, expected.size);
                            assert_eq!(row.ends_with_newline, expected.ends_with_newline);
                            assert_eq!(row.glyphs.len(), expected.glyphs.len());
                            if row.max_y() >= window.start && row.min_y() <= window.end {
                                assert!(row == expected);
                            }
                        }
                    }
                    // AccessKit switches to fully materialized glyph characters.
                    assert!(cache.layout(fonts, &job).rows == fresh.rows);
                });
            });
        }
    }

    #[test]
    fn survives_unrelated_passes_but_invalidates_on_font_atlas_reset() {
        let ctx = egui::Context::default();
        install(&ctx);
        let mut cache = Cache::default();
        let job = Arc::new(sample());
        let mut paint = |side| {
            let input = egui::RawInput {
                max_texture_side: Some(side),
                ..Default::default()
            };
            let mut result = None;
            let _ = ctx.run(input, |ctx| {
                result = Some(ctx.fonts_mut(|fonts| cache.layout(fonts, &job)));
            });
            result.unwrap()
        };
        let initial = paint(2048);
        let _ = ctx.run(Default::default(), |_| {});
        let next = paint(2048);
        assert!(Arc::ptr_eq(&initial, &next));
        let reset = paint(4096);
        assert!(!Arc::ptr_eq(&initial.rows[0].row, &reset.rows[0].row));
    }
}
