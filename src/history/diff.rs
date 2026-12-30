use std::collections::HashMap;
use std::ops::Range;

const LCS_BUDGET: usize = 1_000_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineChange {
    pub old: Range<usize>,
    pub new: Range<usize>,
}

pub fn line_changes(old: &str, new: &str) -> Vec<LineChange> {
    let old: Vec<_> = old.split_inclusive('\n').collect();
    let new: Vec<_> = new.split_inclusive('\n').collect();
    let (old_start, old_end, new_end) = common_edges(&old, &new);
    let mut budget = LCS_BUDGET;
    let mut changes = Vec::new();
    let old = &old[old_start..old_end];
    let new = &new[old_start..new_end];

    if old.len().saturating_mul(new.len()) <= budget {
        compare(old, new, old_start, old_start, &mut budget, &mut changes);
    } else {
        let mut old_offset = 0;
        let mut new_offset = 0;
        for (old_anchor, new_anchor) in ordered_anchors(old, new)
            .into_iter()
            .chain(std::iter::once((old.len(), new.len())))
        {
            compare(
                &old[old_offset..old_anchor],
                &new[new_offset..new_anchor],
                old_start + old_offset,
                old_start + new_offset,
                &mut budget,
                &mut changes,
            );
            old_offset = old_anchor + 1;
            new_offset = new_anchor + 1;
        }
    }

    changes
}

fn common_edges(old: &[&str], new: &[&str]) -> (usize, usize, usize) {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (prefix, old.len() - suffix, new.len() - suffix)
}

fn compare(
    old: &[&str],
    new: &[&str],
    old_offset: usize,
    new_offset: usize,
    budget: &mut usize,
    changes: &mut Vec<LineChange>,
) {
    let (prefix, old_end, new_end) = common_edges(old, new);
    let old = &old[prefix..old_end];
    let new = &new[prefix..new_end];
    let old_offset = old_offset + prefix;
    let new_offset = new_offset + prefix;
    let cells = old.len().saturating_mul(new.len());
    if cells == 0 || cells > *budget {
        add_change(
            changes,
            old_offset..old_offset + old.len(),
            new_offset..new_offset + new.len(),
        );
        return;
    }
    *budget -= cells;

    let stride = new.len() + 1;
    let mut lengths = vec![0u32; (old.len() + 1) * stride];
    for (i, old_line) in old.iter().enumerate().rev() {
        for (j, new_line) in new.iter().enumerate().rev() {
            lengths[i * stride + j] = if old_line == new_line {
                1 + lengths[(i + 1) * stride + j + 1]
            } else {
                lengths[(i + 1) * stride + j].max(lengths[i * stride + j + 1])
            };
        }
    }

    let (mut i, mut j) = (0, 0);
    let (mut last_i, mut last_j) = (0, 0);
    while i < old.len() && j < new.len() {
        if old[i] == new[j] {
            add_change(
                changes,
                old_offset + last_i..old_offset + i,
                new_offset + last_j..new_offset + j,
            );
            i += 1;
            j += 1;
            (last_i, last_j) = (i, j);
        } else if lengths[(i + 1) * stride + j] >= lengths[i * stride + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    add_change(
        changes,
        old_offset + last_i..old_offset + old.len(),
        new_offset + last_j..new_offset + new.len(),
    );
}

fn add_change(changes: &mut Vec<LineChange>, old: Range<usize>, new: Range<usize>) {
    if !old.is_empty() || !new.is_empty() {
        changes.push(LineChange { old, new });
    }
}

fn ordered_anchors(old: &[&str], new: &[&str]) -> Vec<(usize, usize)> {
    let mut old_unique = HashMap::new();
    let mut new_unique = HashMap::new();
    for (lines, unique) in [(old, &mut old_unique), (new, &mut new_unique)] {
        for (index, line) in lines.iter().copied().enumerate() {
            unique
                .entry(line)
                .and_modify(|slot| *slot = usize::MAX)
                .or_insert(index);
        }
    }

    // Patience diff keeps a longest ordered sequence of lines unique to both sides.
    let mut candidates: Vec<((usize, usize), Option<usize>)> = Vec::new();
    let mut tails: Vec<usize> = Vec::new();
    for (i, line) in old.iter().enumerate() {
        let Some(&j) = new_unique.get(line) else {
            continue;
        };
        if j == usize::MAX || old_unique.get(line) != Some(&i) {
            continue;
        }
        let position = tails.partition_point(|&index| candidates[index].0.1 < j);
        let previous = position.checked_sub(1).map(|index| tails[index]);
        let index = candidates.len();
        candidates.push(((i, j), previous));
        if let Some(tail) = tails.get_mut(position) {
            *tail = index;
        } else {
            tails.push(index);
        }
    }

    let mut anchors = Vec::with_capacity(tails.len());
    let mut next = tails.last().copied();
    while let Some(index) = next {
        let (pair, previous) = candidates[index];
        anchors.push(pair);
        next = previous;
    }
    anchors.reverse();
    anchors
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_changes_keep_insertions_deletions_and_eof_distinct() {
        assert_eq!(
            line_changes("a\nb\nc\nd\n", "a\nc\ninserted\nd"),
            vec![
                LineChange {
                    old: 1..2,
                    new: 1..1
                },
                LineChange {
                    old: 3..4,
                    new: 2..4
                },
            ],
        );
        assert_eq!(
            line_changes("", "\n"),
            vec![LineChange {
                old: 0..0,
                new: 0..1
            }]
        );
        assert!(line_changes("a\n", "a\n").is_empty());
    }

    #[test]
    fn large_diff_preserves_unchanged_lines_between_edits() {
        let middle: String = (0..1100).map(|line| format!("{line}\n")).collect();
        assert_eq!(
            line_changes(&format!("old\n{middle}old"), &format!("new\n{middle}new")),
            vec![
                LineChange {
                    old: 0..1,
                    new: 0..1
                },
                LineChange {
                    old: 1101..1102,
                    new: 1101..1102
                },
            ],
        );
    }
}
