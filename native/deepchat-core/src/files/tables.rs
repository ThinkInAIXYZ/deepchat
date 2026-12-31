use super::{XmlEvent, escape_markdown_table_pipes};
use quick_xml::events::BytesStart;

#[derive(Default)]
pub(super) struct Tables {
    stack: Vec<Table>,
    repeated: usize,
}

#[derive(Default)]
struct Table {
    rows: Vec<Row>,
    layout: bool,
    first: Option<usize>,
}

struct Row {
    cells: Vec<Cell>,
    count: usize,
}

struct Cell {
    start: usize,
    end: usize,
    count: usize,
}

fn count(e: &BytesStart<'_>, attr: &str) -> usize {
    for a in e.attributes().flatten() {
        let name: &str = a.key.as_ref();
        if name.rsplit(':').next() == Some(attr) {
            let value: &str = a.value.as_ref();
            if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
                return value.parse::<usize>().unwrap_or(usize::MAX).max(1);
            }
        }
    }
    1
}

impl Tables {
    // Track ranges in the paragraph output. Only replace the paragraphs once the entire
    // table is known to be rectangular enough and safe to expand.
    pub(super) fn observe(&mut self, event: &XmlEvent<'_>, lines: &mut Vec<String>, word: bool) {
        match event {
            XmlEvent::Start(e) | XmlEvent::Empty(e) => {
                let name = e.name();
                let tag: &str = name.as_ref();
                match tag.rsplit(':').next().unwrap_or("") {
                    "tbl" | "table" if matches!(event, XmlEvent::Start(_)) => {
                        if let Some(outer) = self.stack.last_mut() {
                            outer.layout = true;
                        }
                        self.stack.push(Table::default());
                    }
                    "tr" | "table-row" => {
                        if let Some(table) = self.stack.last_mut() {
                            table.first.get_or_insert(lines.len());
                            table.rows.push(Row {
                                cells: vec![],
                                count: count(e, "number-rows-repeated"),
                            });
                        }
                    }
                    "tc" | "table-cell" | "covered-table-cell" => {
                        if let Some(row) = self.stack.last_mut().and_then(|t| t.rows.last_mut()) {
                            row.cells.push(Cell {
                                start: lines.len(),
                                end: lines.len(),
                                count: count(e, "number-columns-repeated"),
                            });
                        }
                    }
                    "gridSpan" if word => {
                        if let Some(cell) = self.last_cell() {
                            cell.count = count(e, "val");
                        }
                    }
                    "gridBefore" if word => {
                        if let Some(t) = self.stack.last_mut() {
                            t.layout = true;
                        }
                    }
                    _ => {}
                }
            }
            XmlEvent::End(e) => {
                let name = e.name();
                let tag: &str = name.as_ref();
                match tag.rsplit(':').next().unwrap_or("") {
                    "tc" | "table-cell" | "covered-table-cell" => {
                        if let Some(c) = self.last_cell() {
                            c.end = lines.len();
                        }
                    }
                    "tbl" | "table" => {
                        if let Some(table) = self.stack.pop()
                            && !table.layout
                            && let Some(start) = table.first
                        {
                            let output = if word {
                                table.markdown(lines)
                            } else {
                                table.tsv(lines, &mut self.repeated)
                            };
                            if let Some(text) = output {
                                let end = table
                                    .rows
                                    .iter()
                                    .flat_map(|r| &r.cells)
                                    .map(|c| c.end)
                                    .max()
                                    .unwrap_or(start);
                                lines.splice(start..end, [text]);
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn last_cell(&mut self) -> Option<&mut Cell> {
        self.stack.last_mut()?.rows.last_mut()?.cells.last_mut()
    }
}

impl Table {
    fn markdown(&self, lines: &[String]) -> Option<String> {
        let has_text = self.rows.iter().flat_map(|r| &r.cells).any(|cell| {
            lines
                .get(cell.start..cell.end)
                .is_some_and(|parts| parts.iter().any(|p| !p.trim().is_empty()))
        });
        if !has_text {
            return None;
        }
        let width = self
            .rows
            .iter()
            .map(|r| {
                r.cells
                    .iter()
                    .fold(0usize, |w, c| w.saturating_add(c.count))
            })
            .max()?;
        if !(2..=63).contains(&width) {
            return None;
        }
        let mut text = String::from("\n");
        for (index, row) in self.rows.iter().enumerate() {
            let mut cells = vec![String::new(); width];
            let mut col = 0;
            for cell in &row.cells {
                let parts = lines
                    .get(cell.start..cell.end)?
                    .iter()
                    .flat_map(|s| s.lines())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>();
                cells[col] = escape_markdown_table_pipes(&parts.join("<br>"));
                col += cell.count;
            }
            text.push_str(&format!("| {} |\n", cells.join(" | ")));
            if index == 0 {
                text.push_str(&format!("|{}\n", " --- |".repeat(width)));
            }
        }
        Some(text)
    }

    fn tsv(&self, lines: &[String], repeated: &mut usize) -> Option<String> {
        const LIMIT: usize = 1_000_000;
        let mut added = *repeated;
        let mut rows = Vec::new();
        let mut multi = false;
        for row in &self.rows {
            let mut cells = Vec::new();
            for c in &row.cells {
                let text = lines
                    .get(c.start..c.end)?
                    .iter()
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| s.trim_end())
                    .collect::<Vec<_>>()
                    .join(" ")
                    .replace(['\n', '\r', '\t'], " ");
                cells.push((text, c.count));
            }
            if let Some((text, n)) = cells.last_mut()
                && text.is_empty()
            {
                *n = 1;
            }
            multi |= cells.len() > 1 || cells.first().is_some_and(|(_, n)| *n > 1);
            if cells.iter().all(|(s, _)| s.is_empty()) {
                continue;
            }
            let mut line = String::new();
            for (i, (s, count)) in cells.iter().enumerate() {
                let extra = (s.len() + 1).checked_mul(count - 1)?;
                added = added.checked_add(extra)?;
                if added > LIMIT {
                    return None;
                }
                if i > 0 {
                    line.push('\t');
                }
                line.push_str(s);
                for _ in 1..*count {
                    line.push('\t');
                    line.push_str(s);
                }
            }
            added = added.checked_add((line.len() + 1).checked_mul(row.count - 1)?)?;
            if added > LIMIT {
                return None;
            }
            rows.push((line, row.count));
        }
        if !multi {
            return None;
        }
        *repeated = added;
        let mut out = String::new();
        for (line, count) in rows {
            for _ in 0..count {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&line);
            }
        }
        Some(out)
    }
}
