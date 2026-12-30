use super::{EditorPalette, FontId, LayoutJob, Syntax, TokenKind, append_color};

#[derive(Default)]
pub(super) struct Cache {
    source: String,
    pub(super) tokens: Vec<(u32, TokenKind)>,
}

impl Cache {
    pub(super) fn update(&mut self, syntax: Syntax, text: &str) {
        if syntax != Syntax::Rust || !(4096..=1024 * 1024).contains(&text.len()) {
            *self = Self::default();
            return;
        }
        let common = self
            .source
            .as_bytes()
            .chunks(256)
            .zip(text.as_bytes().chunks(256))
            .take_while(|(a, b)| a == b)
            .map(|(a, _)| a.len())
            .sum::<usize>();
        // Resume only after a standalone newline. A newline in a raw string
        // or a nested comment must never become a tokenizer checkpoint.
        let mut count = self
            .tokens
            .partition_point(|(end, _)| *end as usize <= common);
        while count > 0 {
            let (end, kind) = self.tokens[count - 1];
            if kind == TokenKind::Text && text.as_bytes()[end as usize - 1] == b'\n' {
                break;
            }
            count -= 1;
        }
        let suffix: usize = self.source.as_bytes()[common..]
            .rchunks(256)
            .zip(text.as_bytes()[common..].rchunks(256))
            .take_while(|(a, b)| a == b)
            .map(|(a, _)| a.len())
            .sum();
        let delta = text.len() as i32 - self.source.len() as i32;
        let mut offset = self.tokens[..count]
            .last()
            .map_or(0, |(end, _)| *end as usize);
        let start = offset;
        let mut replacement = Vec::new();
        let mut resume = self.tokens.len();
        while offset < text.len() {
            if count + replacement.len() == 131072 {
                *self = Self::default();
                return;
            }
            let (length, kind) = syntax.token(&text[offset..]);
            offset += length;
            replacement.push((offset as u32, kind));

            // Only reuse a suffix once BOTH lexers reached the same standalone
            // newline. A changed delimiter may absorb many unchanged lines.
            if offset > text.len() - suffix
                && kind == TokenKind::Text
                && text.as_bytes()[offset - 1] == b'\n'
            {
                let old_end = (offset as i32 - delta) as u32;
                if let Ok(index) = self.tokens.binary_search_by_key(&old_end, |&(end, _)| end)
                    && self.tokens[index].1 == TokenKind::Text
                {
                    resume = index + 1;
                    break;
                }
            }
        }
        if count + replacement.len() + (self.tokens.len() - resume) > 131072 {
            *self = Self::default();
            return;
        }
        if delta != 0 {
            for (end, _) in &mut self.tokens[resume..] {
                *end = (*end as i32 + delta) as u32;
            }
        }
        self.tokens.splice(count..resume, replacement);
        self.source.truncate(start);
        self.source.push_str(&text[start..]);
    }

    pub(super) fn highlight(
        &self,
        text: &str,
        font: &FontId,
        palette: &EditorPalette,
    ) -> Option<LayoutJob> {
        if self.tokens.is_empty() || self.source != text {
            return None;
        }
        let mut job = LayoutJob {
            text: text.to_owned(),
            ..Default::default()
        };
        let mut start = 0;
        for &(end, kind) in &self.tokens {
            append_color(&mut job, start..end as usize, kind.color(palette), font);
            start = end as usize;
        }
        Some(job)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        editing::{code_structure, structure_with_tokens},
        theme::SILL_EDITOR_PALETTE,
    };

    #[test]
    fn incremental_rust_matches_cold_lexing_after_multiline_edits() {
        let mut cache = Cache::default();
        let font = FontId::monospace(14.);
        let prefix = "fn demo() {}\n".repeat(360);
        for opener in ["/* /* */\n", "r###\"\n", "\"", "\n"] {
            for tail in ["λ", "more */\nfn x(){}", "\"###;\n// end"] {
                let text = format!("{prefix}{opener}{}{tail}", "x\n".repeat(500));
                cache.update(Syntax::Rust, &text);
                let cold = Syntax::Rust.highlight(&text, &font, &SILL_EDITOR_PALETTE);
                assert_eq!(
                    cold,
                    cache.highlight(&text, &font, &SILL_EDITOR_PALETTE).unwrap()
                );
                assert_eq!(
                    code_structure(Syntax::Rust, &text).folds,
                    structure_with_tokens(Syntax::Rust, &text, &cache.tokens).folds
                );
            }
        }
        cache.update(Syntax::Plain, &prefix);
        assert!(cache.tokens.is_empty());
    }

    #[test]
    #[ignore = "generated Rust file performance check"]
    fn measure_rust_edit() {
        use std::{hint::black_box, time::Instant};
        let prefix = "fn example() {\n    demo(42);\n}\n".repeat(5000);
        let font = FontId::monospace(14.);
        let mut cache = Cache::default();
        cache.update(Syntax::Rust, &prefix);
        let mut cold = Vec::new();
        let mut warm = Vec::new();
        for i in 0..7 {
            let text = format!("{prefix}let n = {i};");
            let start = Instant::now();
            let structure = code_structure(Syntax::Rust, &text);
            black_box(Syntax::Rust.highlight(&text, &font, &SILL_EDITOR_PALETTE));
            cold.push(start.elapsed());
            let start = Instant::now();
            cache.update(Syntax::Rust, &text);
            black_box(structure_with_tokens(Syntax::Rust, &text, &cache.tokens));
            black_box(cache.highlight(&text, &font, &SILL_EDITOR_PALETTE).unwrap());
            warm.push(start.elapsed());
            assert_eq!(structure.line_count, 15001);
        }
        cold.sort();
        warm.sort();
        assert!(
            warm[3] < std::time::Duration::from_secs(1),
            "Cached edit regression {:?}",
            warm[3]
        );
        eprintln!(
            "Structure and highlighting, median cold {:?}, cached {:?}",
            cold[3], warm[3]
        );
    }
}
