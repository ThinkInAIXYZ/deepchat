use std::collections::{HashMap, HashSet};

const SPACE: [char; 2] = [' ', '\t'];
const LISTS: [(usize, char, usize, f64); 3] =
    [(2, 'R', 16, 0.40), (3, 'P', 24, 0.25), (4, 'F', 12, 0.35)];
const WITHDRAWN: usize = TITLES.len();

pub(super) const TITLES: [&str; 6] = [
    "Current Task",
    "Next Step",
    "User Rules",
    "Key Paths",
    "Ruled-Out Approaches",
    "Completed Work",
];

#[derive(Clone, Default)]
pub(super) struct Sections {
    bodies: [String; TITLES.len()],
    extra: String,
    withdrawn: HashSet<(char, u32)>,
    removed: [HashSet<String>; TITLES.len()],
}

fn heading(line: &str) -> Option<usize> {
    let line = line.strip_prefix(' ').unwrap_or(line);
    let title = line.trim_start_matches('#');
    if !(1..=3).contains(&(line.len() - title.len())) {
        return None;
    }
    let title = title.trim().trim_end_matches(':').trim_end();
    let numbered = title.trim_start_matches(|c: char| c.is_ascii_digit());
    let title = if numbered.len() < title.len() {
        numbered.strip_prefix(['.', ')'])?.trim_start()
    } else {
        title
    };
    TITLES
        .into_iter()
        .chain(["Withdrawn"])
        .position(|s| title.eq_ignore_ascii_case(s))
}

impl Sections {
    pub(super) fn parse(text: &str) -> Self {
        let mut sections = Self::default();
        let mut rows: Vec<_> = text.lines().collect();
        for (index, line) in rows.iter().enumerate().rev() {
            let title = heading(line);
            if title == Some(WITHDRAWN) {
                for row in rows.drain(index + 1..) {
                    let row = row.replace('　', " ");
                    let left = row.trim_start_matches(SPACE);
                    let mut rest = bullet(left).unwrap_or(left);
                    while let Some((key, tail)) = identifier(rest) {
                        sections.withdrawn.insert(key);
                        rest = tail.trim_start_matches([' ', '\t', ',', ';', '，', '、']);
                    }
                }
                rows.pop();
                break;
            }
            if title.is_some() || fence(line.trim_start_matches(SPACE)).is_some() {
                break;
            }
        }
        let mut seen = [false; TITLES.len()];
        let mut body = &mut sections.extra;
        let mut list = false;
        for line in rows {
            let title = heading(line);
            if let Some(i) = title.filter(|&i| i != WITHDRAWN && !seen[i]) {
                seen[i] = true;
                body = &mut sections.bodies[i];
                list = LISTS.iter().any(|l| l.0 == i);
                continue;
            }
            if title.is_some() && !list {
                body.push_str("  ");
                body.push_str(line.trim_start());
                body.push('\n');
            } else if !body.is_empty() || !line.trim().is_empty() {
                body.push_str(line);
                body.push('\n');
            }
        }
        sections
    }

    fn absent(&self, index: usize) -> bool {
        let body = self.bodies[index].trim();
        body.is_empty() || (index < 2 && empty_marker(body))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.extra.trim().is_empty() && self.bodies.iter().all(|body| body.trim().is_empty())
    }

    pub(super) fn missing(&self) -> Vec<&'static str> {
        TITLES
            .into_iter()
            .enumerate()
            .filter_map(|(i, name)| self.absent(i).then_some(name))
            .collect()
    }

    pub(super) fn fill(&mut self, mut repair: Self, budget: f64) {
        repair.withdrawn.clone_from(&self.withdrawn);
        repair.removed = std::mem::take(&mut self.removed);
        repair.carry(&Self::default(), budget, &[]);
        for index in 0..TITLES.len() {
            if self.absent(index) && !repair.absent(index) {
                self.bodies[index] = std::mem::take(&mut repair.bodies[index]);
            }
        }
    }

    pub(super) fn needs_paths(&self) -> bool {
        self.absent(3)
    }

    pub(super) fn render(&self) -> String {
        let mut parts = Vec::new();
        for (index, title) in TITLES.iter().enumerate() {
            if !self.absent(index) {
                parts.push(format!("## {title}\n{}", self.bodies[index].trim_end()));
            }
        }
        if !self.extra.trim().is_empty() {
            parts.insert(0, self.extra.trim_end().to_owned());
        }
        parts.join("\n\n")
    }
}

fn empty_marker(body: &str) -> bool {
    ["None", "N/A", "无"].iter().any(|none| {
        body.trim_end_matches(['.', '。'])
            .eq_ignore_ascii_case(none)
    })
}

fn column(line: &str, suffix: &str) -> usize {
    line[..line.len() - suffix.len()].chars().fold(0, |col, c| {
        if c == '\t' {
            col + 4 - col % 4
        } else {
            col + 1
        }
    })
}

fn bullet(left: &str) -> Option<&str> {
    let end = left.trim_start_matches(|c: char| c.is_ascii_digit());
    let tail = match left.len() - end.len() {
        0 => left.strip_prefix(['-', '*', '+'])?,
        1..=9 => end.strip_prefix(['.', ')'])?,
        _ => return None,
    };
    (tail.is_empty() || tail.starts_with(SPACE)).then(|| tail.trim_start_matches(SPACE))
}

fn identifier(text: &str) -> Option<((char, u32), &str)> {
    let word = text.strip_prefix('[').unwrap_or(text);
    let prefix @ ('R' | 'P' | 'F') = word.chars().next()?.to_ascii_uppercase() else {
        return None;
    };
    let digits = &word[1..];
    let rest = digits.trim_start_matches(|c: char| c.is_ascii_digit());
    let len = digits.len() - rest.len();
    let tail = rest.strip_prefix(']').unwrap_or(rest);
    if !(1..=6).contains(&len)
        || digits.starts_with('0')
        || tail.starts_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    {
        return None;
    }
    Some(((prefix, digits[..len].parse().ok()?), tail))
}

fn label(text: &str, prefix: Option<char>) -> Option<(u32, &str)> {
    let ((p, id), tail) = identifier(text)?;
    (prefix.is_none_or(|expected| p == expected)
        && text.starts_with('[')
        && text[..text.len() - tail.len()].ends_with(']')
        && (tail.is_empty() || tail.starts_with(SPACE)))
    .then(|| (id, tail.trim_start_matches(SPACE)))
}

fn fence(left: &str) -> Option<(u8, usize)> {
    let c @ (b'`' | b'~') = *left.as_bytes().first()? else {
        return None;
    };
    let width = left.len() - left.trim_start_matches(char::from(c)).len();
    (width >= 3).then_some((c, width))
}

struct Item {
    id: Option<u32>,
    text: String,
}

fn items(body: &str, prefix: char) -> Vec<Item> {
    let lines: Vec<_> = body.lines().collect();
    let mut ends = HashMap::<_, Vec<usize>>::new();
    for (n, line) in lines.iter().enumerate().rev() {
        let left = line.trim_start_matches(SPACE);
        let col = column(line, left);
        if label(bullet(left).unwrap_or(left), Some(prefix)).is_some() {
            ends.entry((0, 0, col)).or_default().push(n);
        }
        if let Some((c, width)) = fence(left)
            && width == left.trim_end().len()
        {
            for size in 3..=width {
                ends.entry((c, size, col)).or_default().push(n);
            }
        }
    }
    let mut next = |n, kind, width, depth| {
        (0..=depth)
            .filter_map(|col| {
                let rows = ends.get_mut(&(kind, width, col))?;
                while rows.last().is_some_and(|&row| row <= n) {
                    rows.pop();
                }
                rows.last().copied()
            })
            .min()
            .unwrap_or(lines.len())
    };
    let mut result = Vec::new();
    let mut n = 0;
    let mut top_limit = 3;
    while n < lines.len() {
        let line = lines[n];
        let left = line.trim_start_matches(SPACE);
        let start = column(line, left);
        if left.is_empty() || empty_marker(left.trim_end()) {
            n += 1;
            continue;
        }
        let top = start <= top_limit;
        top_limit = start + 1;
        let marker = bullet(left).filter(|_| top);
        let rest = marker.unwrap_or(left);
        let tag = label(rest, Some(prefix)).filter(|_| top);
        let first = tag.map_or(rest, |t| t.1);
        let id = tag.map(|t| t.0);
        let at = marker.map_or(start + 2 * usize::from(id.is_some()), |t| column(line, t));
        let boundary = next(n, 0, 0, start + 1);
        let begin = n;
        while n < boundary {
            let row = lines[n];
            let left = row.trim_start_matches(SPACE);
            let indent = column(row, left);
            if n > begin && indent <= start + 1 && bullet(left).is_some() {
                break;
            }
            let mut tail = left;
            let mut content = None;
            while let Some(after) = bullet(tail).or_else(|| label(tail, None).map(|t| t.1)) {
                if !tail.starts_with('[') {
                    content = Some(after);
                }
                tail = after;
            }
            if let Some((kind, width)) = fence(tail)
                && (kind != b'`' || !tail[width..].contains('`'))
            {
                let depth = if let Some(start) = content {
                    column(row, start)
                } else if n == begin || indent >= at {
                    at
                } else {
                    0
                };
                let end = next(n, kind, width, depth + 3);
                if end < boundary {
                    n = end;
                }
            }
            n += 1;
        }
        let more = &lines[begin + 1..n];
        let anchor = more
            .iter()
            .filter(|l| !l.trim().is_empty())
            .map(|l| column(l, l.trim_start_matches(SPACE)))
            .fold(at, usize::min);
        let mut text = first.to_owned();
        for row in more {
            text.push('\n');
            let left = row.trim_start_matches(SPACE);
            if !left.trim().is_empty() {
                text.extend(std::iter::repeat_n(' ', column(row, left) + 2 - anchor));
                text.push_str(left);
            }
        }
        let text = text.trim().to_owned();
        if !text.is_empty() && !empty_marker(&text) {
            result.push(Item { id, text });
        }
    }
    result
}

impl Sections {
    pub(super) fn carry(&mut self, previous: &Self, budget: f64, paths: &[String]) {
        let allowance = (budget * 0.03).min(4096.) * 4.;
        for (index, prefix, limit, share) in LISTS {
            let body = &mut self.bodies[index];
            let mut old = items(&previous.bodies[index], prefix);
            let mut occupied: HashSet<_> = old.iter().filter_map(|i| i.id).collect();
            let mut free = (1..).filter(|n| !occupied.contains(n));
            let mut by_id = HashMap::new();
            let mut by_text = HashMap::<&str, Vec<u32>>::new();
            for (pos, i) in old.iter_mut().enumerate() {
                let id =
                    i.id.filter(|id| !by_id.contains_key(id))
                        .unwrap_or_else(|| free.next().unwrap());
                i.id = Some(id);
                by_id.insert(id, pos);
            }
            for i in &old {
                let id = i.id.unwrap();
                by_text.entry(&i.text).or_default().push(id);
            }
            let listed = self.withdrawn.iter().filter(|t| t.0 == prefix);
            let mut used: HashSet<_> = listed.map(|t| t.1).collect();
            let removed = &mut self.removed[index];
            if body.is_empty() {
                for id in &used {
                    if let Some(&pos) = by_id.get(id) {
                        removed.insert(old[pos].text.clone());
                    }
                }
                if index == 3 && !paths.is_empty() {
                    let withdrawn_paths: HashSet<_> = removed
                        .iter()
                        .filter_map(|text| text.split_whitespace().next())
                        .map(|word| {
                            word.trim_start_matches('`')
                                .trim_end_matches(['`', ':', ',', ';'])
                        })
                        .collect();
                    for path in paths.iter().rev() {
                        if withdrawn_paths.contains(path.as_str()) {
                            continue;
                        }
                        if path.starts_with('[') {
                            body.push_str(&format!("- `{path}`\n"));
                        } else {
                            body.push_str(&format!("- {path}\n"));
                        }
                    }
                    if body.is_empty() {
                        body.push_str("None.");
                    }
                }
            }
            let mut all = items(body, prefix);
            all.retain(|i| !removed.contains(&i.text));

            let taken: HashSet<_> = all.iter().filter_map(|i| i.id).collect();
            let moved = all.iter().any(|i| {
                by_text.contains_key(i.text.as_str())
                    && i.id
                        .and_then(|n| by_id.get(&n))
                        .is_some_and(|&pos| old[pos].text != i.text)
            });
            occupied.extend(by_id.keys());
            occupied.extend(&used);
            occupied.extend(&taken);
            let high = occupied.iter().copied().max().unwrap_or(0);
            let mut fresh = (high + 1..=999_999).chain((1..high).filter(|n| !occupied.contains(n)));
            for item in &mut all {
                item.id = item.id.filter(|id| used.insert(*id));
            }
            for ids in by_text.values_mut() {
                ids.retain(|id| !used.contains(id));
                ids.reverse();
            }
            let mut output = String::new();
            let line = |id: u32, text: &str| format!("- [{prefix}{id}] {text}\n");
            let mut active = HashSet::new();
            for item in &all {
                active.insert(item.text.as_str());
                let matching = || by_text.get_mut(item.text.as_str())?.pop();
                let id = item.id.or_else(matching).or_else(|| fresh.next()).unwrap();
                output.push_str(&line(id, &item.text));
            }
            let mut remaining = ((allowance * share) as usize).saturating_sub(output.len());
            let mut preview = fresh.clone().peekable();
            let mut keep = Vec::new();
            for replaced in [false, true] {
                for (pos, item) in old.iter().enumerate() {
                    if all.len() + keep.len() >= limit {
                        break;
                    }
                    let id = item.id.unwrap();
                    if taken.contains(&id) != replaced
                        || active.contains(item.text.as_str())
                        || (!moved && self.withdrawn.contains(&(prefix, id)))
                    {
                        continue;
                    }
                    let fixed = item.id.filter(|id| !used.contains(id));
                    let number = fixed.unwrap_or_else(|| *preview.peek().unwrap());
                    let size = line(number, "").len() + item.text.len();
                    if size <= remaining {
                        if fixed.is_none() {
                            preview.next();
                        }
                        remaining -= size;
                        keep.push((pos, fixed));
                    }
                }
            }
            keep.sort_unstable();
            for (pos, fixed) in keep {
                let id = fixed.or_else(|| fresh.next()).unwrap();
                output.push_str(&line(id, &old[pos].text));
            }
            if output.is_empty() && !body.trim().is_empty() {
                output.push_str("None.");
            }
            *body = output;
        }
    }
}

#[cfg(test)]
mod tests;
