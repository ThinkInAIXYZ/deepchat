use super::super::file_reads::TextEncoding;
use serde::Serialize;
use similar::ChangeTag;
use std::{collections::HashMap, fmt::Write, path::Path, time::Duration};

pub(super) const DIFF_MAX_BYTES: usize = 64 * 1024;
const CONTEXT: usize = 3;

#[derive(Serialize)]
pub(super) struct FileChange<'a> {
    pub(super) path: &'a Path,
    pub(super) operation: Operation,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) hunks: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Operation {
    Add,
    Modify,
}

pub(super) fn exact_hunks(encoding: &TextEncoding, before: &[u8], after: &[u8]) -> Option<String> {
    if !matches!(encoding, TextEncoding::Utf8) {
        return None;
    }
    if before.len() > DIFF_MAX_BYTES || after.len() > DIFF_MAX_BYTES || before == after {
        return None;
    }
    if before.contains(&0) || after.contains(&0) {
        return None;
    }
    let input_bytes = before.len() + after.len();
    let before: Vec<_> = str::from_utf8(before).ok()?.split_inclusive('\n').collect();
    let after: Vec<_> = str::from_utf8(after).ok()?.split_inclusive('\n').collect();
    if input_bytes + before.len() + after.len() > DIFF_MAX_BYTES
        && unmatched_line_bytes(&before, &after) > DIFF_MAX_BYTES
    {
        return None;
    }
    let diff = similar::TextDiff::configure()
        .timeout(Duration::from_millis(100))
        .diff_slices(&before, &after);
    let tags: Vec<_> = diff.iter_all_changes().map(|change| change.tag()).collect();
    let mut edits = tags
        .iter()
        .enumerate()
        .filter_map(|(i, tag)| (*tag != ChangeTag::Equal).then_some(i))
        .peekable();
    let mut hunks = String::new();
    let (mut cursor, mut old, mut new) = (0, 0, 0);
    while let Some(first) = edits.next() {
        let start = first.saturating_sub(CONTEXT);
        let mut end = first + 1 + CONTEXT;
        while let Some(next) = edits.next_if(|&i| i <= end + CONTEXT) {
            end = next + 1 + CONTEXT;
        }
        old += start - cursor;
        new += start - cursor;
        cursor = end.min(tags.len());
        let body = &tags[start..cursor];
        let old_len = body.iter().filter(|&&tag| tag != ChangeTag::Insert).count();
        let new_len = body.iter().filter(|&&tag| tag != ChangeTag::Delete).count();
        writeln!(
            hunks,
            "@@ -{} +{} @@",
            range(old, old_len),
            range(new, new_len)
        )
        .unwrap();
        for &tag in body {
            let line = if tag == ChangeTag::Insert {
                after[new]
            } else {
                before[old]
            };
            old += usize::from(tag != ChangeTag::Insert);
            new += usize::from(tag != ChangeTag::Delete);
            write!(hunks, "{tag}{line}").unwrap();
            if !line.ends_with('\n') {
                hunks.push_str("\n\\ No newline at end of file\n");
            }
            if hunks.len() > DIFF_MAX_BYTES {
                return None;
            }
        }
    }
    Some(hunks)
}

fn unmatched_line_bytes(before: &[&str], after: &[&str]) -> usize {
    let mut counts = HashMap::<&str, isize>::new();
    for &line in before {
        *counts.entry(line).or_default() += 1;
    }
    for &line in after {
        *counts.entry(line).or_default() -= 1;
    }
    counts
        .into_iter()
        .map(|(line, delta)| (line.len() + 1) * delta.unsigned_abs())
        .sum()
}

fn range(consumed: usize, len: usize) -> String {
    match len {
        0 => format!("{consumed},0"),
        1 => (consumed + 1).to_string(),
        _ => format!("{},{len}", consumed + 1),
    }
}
