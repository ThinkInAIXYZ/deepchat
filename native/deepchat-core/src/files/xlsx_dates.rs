//! Excel stores a date as a number of days. Only the number format of the cell tells that it is one.

use super::local_name;
use quick_xml::events::{BytesStart, Event as XmlEvent};
use quick_xml::reader::Reader as XmlReader;
use std::collections::HashMap;

#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct Parts {
    date: bool,
    time: bool,
    /// `[h]:mm` counts on past 24 hours.
    elapsed: bool,
}

/// Which cell styles of a workbook show a date or time.
#[derive(Default)]
pub(super) struct DateStyles {
    styles: Vec<Parts>,
    from_1904: bool,
}

fn attribute(element: &BytesStart<'_>, name: &str) -> Option<String> {
    let attr = element
        .attributes()
        .flatten()
        .find(|a| a.key.as_ref() == name)?;
    Some(html_escape::decode_html_entities(attr.value.as_ref()).into_owned())
}

/// 34, 35, 55 and 56 are dates in Japanese but times in Chinese files, so these stay numbers.
fn built_in_parts(id: u32) -> Parts {
    let (date, time) = match id {
        14..=17 | 27..=31 | 36 | 50..=54 | 57..=58 => (true, false),
        18..=21 | 32..=33 | 45..=47 => (false, true),
        22 => (true, true),
        _ => (false, false),
    };
    Parts {
        date,
        time,
        elapsed: id == 46,
    }
}

fn format_code_parts(code: &str) -> Parts {
    let mut parts = Parts::default();
    let mut month_or_minute = false;
    let mut chars = code.chars();
    while let Some(c) = chars.next() {
        match c.to_ascii_lowercase() {
            // Only the first section, the one for positive numbers.
            ';' => break,
            '\\' | '_' | '*' => {
                chars.next();
            }
            '"' => {
                chars.by_ref().find(|&c| c == '"');
            }
            '[' => {
                let inner: String = chars.by_ref().take_while(|&c| c != ']').collect();
                let inner = inner.to_ascii_lowercase();
                let elapsed = ["h", "m", "s"]
                    .iter()
                    .any(|unit| !inner.is_empty() && inner.replace(unit, "").is_empty());
                parts.elapsed |= elapsed;
                parts.time |= elapsed;
            }
            'y' | 'd' => parts.date = true,
            'h' | 's' => parts.time = true,
            'm' => month_or_minute = true,
            _ => {}
        }
    }
    // A lone `mmm` is a month.
    parts.date |= month_or_minute && !parts.time;
    parts
}

impl DateStyles {
    pub(super) fn parse(styles_xml: &str, workbook_xml: &str) -> Self {
        let mut result = Self::default();
        let mut custom = HashMap::new();
        let mut in_cell_formats = false;
        let mut reader = XmlReader::from_str(styles_xml);
        loop {
            match reader.read_event() {
                Ok(XmlEvent::Start(e) | XmlEvent::Empty(e)) => {
                    let id = attribute(&e, "numFmtId").and_then(|id| id.parse::<u32>().ok());
                    match local_name(e.name().as_ref()).as_str() {
                        "numFmt" => {
                            if let (Some(id), Some(code)) = (id, attribute(&e, "formatCode")) {
                                custom.insert(id, format_code_parts(&code));
                            }
                        }
                        "cellXfs" => in_cell_formats = true,
                        "xf" if in_cell_formats => {
                            let id = id.unwrap_or_default();
                            let parts = custom.get(&id).copied();
                            result
                                .styles
                                .push(parts.unwrap_or_else(|| built_in_parts(id)));
                        }
                        _ => {}
                    }
                }
                Ok(XmlEvent::End(e)) if local_name(e.name().as_ref()) == "cellXfs" => break,
                Ok(XmlEvent::Eof) | Err(_) => break,
                _ => {}
            }
        }
        let mut reader = XmlReader::from_str(workbook_xml);
        loop {
            match reader.read_event() {
                Ok(XmlEvent::Start(e) | XmlEvent::Empty(e))
                    if local_name(e.name().as_ref()) == "workbookPr" =>
                {
                    result.from_1904 = attribute(&e, "date1904")
                        .is_some_and(|value| matches!(value.as_str(), "1" | "true"));
                    break;
                }
                Ok(XmlEvent::Eof) | Err(_) => break,
                _ => {}
            }
        }
        result
    }

    /// The date or time in a number cell, `None` if its style shows a plain number.
    pub(super) fn format(&self, style: usize, value: &str) -> Option<String> {
        const SECONDS_PER_DAY: i64 = 86_400;
        // 9999-12-31
        const MAX_DAYS: f64 = 2_958_466.0;
        let parts = *self.styles.get(style)?;
        if !parts.date && !parts.time {
            return None;
        }
        let number = value.trim().parse::<f64>().ok()?;
        if !(0.0..MAX_DAYS).contains(&number) {
            return None;
        }
        let total = (number * SECONDS_PER_DAY as f64).round() as i64;
        let (days, rest) = (total / SECONDS_PER_DAY, total % SECONDS_PER_DAY);
        let hours = if parts.elapsed { total } else { rest } / 3600;
        let mut time = format!("{hours:02}:{:02}", rest / 60 % 60);
        if rest % 60 != 0 {
            time.push_str(&format!(":{:02}", rest % 60));
        }
        if !parts.date {
            return Some(time);
        }
        // Excel counts a 29 February 1900 that never was.
        let epoch = match (self.from_1904, days < 60) {
            (true, _) => jiff::civil::date(1904, 1, 1),
            (false, true) => jiff::civil::date(1899, 12, 31),
            (false, false) => jiff::civil::date(1899, 12, 30),
        };
        let date = epoch.checked_add(jiff::Span::new().days(days)).ok()?;
        Some(if parts.time {
            format!("{date} {time}")
        } else {
            date.to_string()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_codes_with_dates_and_times() {
        let parts = |code| {
            let p = format_code_parts(code);
            (p.date, p.time, p.elapsed)
        };
        for code in [
            "yyyy\\-mm\\-dd",
            "[$-409]d\\-mmm\\-yy;@",
            "mmm",
            "dd/mm",
            "yyyy\"年\"m\"月\"",
        ] {
            assert_eq!(parts(code), (true, false, false), "{code}");
        }
        for code in ["h:mm AM/PM", "mm:ss", "[$-F400]h:mm:ss\\ AM/PM"] {
            assert_eq!(parts(code), (false, true, false), "{code}");
        }
        assert_eq!(parts("dd.mm.yyyy hh:mm"), (true, true, false));
        assert_eq!(parts("[h]:mm:ss"), (false, true, true));
        for code in [
            "General",
            "#,##0.00\\ [$€-407]",
            "0.00E+00",
            "[Red]-0.0",
            "0\" days\"",
            "0\\d",
            "_-* #,##0_-;d",
            "@",
        ] {
            assert_eq!(parts(code), (false, false, false), "{code}");
        }
    }

    #[test]
    fn serial_numbers_become_dates() {
        let styles = r#"<styleSheet><numFmts count="1"><numFmt numFmtId="164" formatCode="[h]:mm"/></numFmts>
            <cellStyleXfs><xf numFmtId="14"/></cellStyleXfs>
            <cellXfs><xf numFmtId="0"/><xf numFmtId="14"/><xf numFmtId="22"><alignment/></xf><xf numFmtId="20"/><xf numFmtId="164"/></cellXfs>
            <cellStyles/></styleSheet>"#;
        let dates = DateStyles::parse(styles, "<workbook><workbookPr/></workbook>");
        let show = |style, value| dates.format(style, value);
        assert_eq!(show(0, "46024"), None);
        assert_eq!(show(1, "46024").unwrap(), "2026-01-02");
        assert_eq!(show(1, "46024.75").unwrap(), "2026-01-02");
        assert_eq!(show(1, "1").unwrap(), "1900-01-01");
        assert_eq!(show(1, "61").unwrap(), "1900-03-01");
        assert_eq!(show(2, "46024.5625").unwrap(), "2026-01-02 13:30");
        assert_eq!(show(2, "46024.999999999").unwrap(), "2026-01-03 00:00");
        assert_eq!(show(3, "0.3541666666666667").unwrap(), "08:30");
        assert_eq!(show(4, "1.0625").unwrap(), "25:30");
        for value in ["-1", "", "n/a", "1e300", "NaN"] {
            assert_eq!(show(1, value), None, "{value}");
        }
        assert_eq!(show(9, "46024"), None);

        let mac = DateStyles::parse(styles, r#"<workbook><workbookPr date1904="1"/></workbook>"#);
        assert_eq!(mac.format(1, "44562").unwrap(), "2026-01-02");
    }
}
