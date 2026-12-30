use std::ops::Range;
use std::path::PathBuf;

use super::repository::Side;

#[derive(Debug)]
pub(super) struct Resolution {
    pub path: PathBuf,
    pub stages: [Option<String>; 4],
    pub original: String,
    pub result: String,
}

#[derive(Clone, Debug)]
pub(super) struct Block {
    pub whole: Range<usize>,
    pub current: Range<usize>,
    pub incoming: Range<usize>,
}

pub(super) fn blocks(text: &str) -> Vec<Block> {
    let mut offset = 0;
    let mut pending = None;
    let mut blocks = Vec::new();
    for line in text.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let Some((symbol, size)) = marker(line) else {
            continue;
        };
        if symbol == b'<' {
            let bom = start == 0 && line.starts_with('\u{feff}');
            pending = Some((size, start + if bom { 3 } else { 0 }, offset, None, None));
        } else if let Some((width, whole, current, base, separator)) = &mut pending
            && size == *width
        {
            match symbol {
                b'|' if separator.is_none() => *base = Some(start),
                b'=' if separator.is_none() => *separator = Some((start, offset)),
                b'>' => {
                    if let Some((split, incoming)) = *separator {
                        blocks.push(Block {
                            whole: *whole..offset,
                            current: *current..base.unwrap_or(split),
                            incoming: incoming..start,
                        });
                    }
                    pending = None;
                }
                _ => {}
            }
        }
    }
    blocks
}

pub(super) fn has_markers(text: &str) -> bool {
    text.lines()
        .any(|line| matches!(marker(line), Some((b'<' | b'>', _))))
}

fn marker(line: &str) -> Option<(u8, usize)> {
    let line = line
        .strip_prefix('\u{feff}')
        .unwrap_or(line)
        .trim_end_matches(['\r', '\n']);
    let symbol = line.bytes().next()?;
    if !matches!(symbol, b'<' | b'>' | b'|' | b'=') {
        return None;
    }
    let width = line.bytes().take_while(|byte| *byte == symbol).count();
    (width >= 7 && matches!(line.as_bytes().get(width), None | Some(b' ')))
        .then_some((symbol, width))
}

pub(super) fn accept(text: &mut String, block: Block, side: Side) {
    let range = match side {
        Side::Current => block.current,
        Side::Incoming => block.incoming,
    };
    let content = text[range].to_owned();
    text.replace_range(block.whole, &content);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_each_diff3_block_independently_and_preserves_line_endings() {
        let mut text = "head\r\n<<<<<<< HEAD\r\nfirst\r\n||||||| parent\r\nold\r\n=======\r\nother\r\n>>>>>>> topic\r\nmiddle\r\n<<<<<<<<< HEAD\r\nsecond\r\n=========\r\nother second\r\n>>>>>>>>> topic\r\ntail".to_owned();
        let first = blocks(&text).remove(0);
        accept(&mut text, first, Side::Current);
        assert_eq!(blocks(&text).len(), 1);
        let second = blocks(&text).remove(0);
        accept(&mut text, second, Side::Incoming);
        assert_eq!(text, "head\r\nfirst\r\nmiddle\r\nother second\r\ntail");
        assert!(blocks(&text).is_empty());
    }
}
