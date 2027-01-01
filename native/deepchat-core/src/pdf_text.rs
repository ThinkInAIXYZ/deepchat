//! Embedded text of a PDF, page by page in the order of its content streams. `lopdf` reads the
//! objects, filters and encodings; this module follows the text operators and places the words.

use lopdf::content::Content;
use lopdf::{Dictionary, Document, LoadOptions, Object, ObjectId, Stream, dictionary};
use regex::Regex;
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::rc::Rc;
use std::sync::LazyLock;

/// Most bytes one stream may decompress to.
const MAX_STREAM_BYTES: usize = 16 * 1024 * 1024;
/// Most content and font data read from one file, counting a repeated form each time.
const MAX_TOTAL_BYTES: usize = 64 * 1024 * 1024;
/// Most bytes one object stream may decompress to, and most objects kept from one file.
const MAX_OBJECT_STREAM_BYTES: usize = 8 * 1024 * 1024;
const MAX_OBJECTS: usize = 8 * 1024 * 1024;
const MAX_FORM_DEPTH: usize = 8;
const MAX_SAVED_STATES: usize = 256;

type Matrix = [f64; 6];
const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// Extracts the text, the number of pages and whether some content was left unread (the byte
/// budget ran out or a page could not be read within it). A scanned PDF has no text and returns
/// an empty string, so that callers can turn to OCR. `max_chars` stops the reading early.
pub fn extract_pdf_text(path: &Path, max_chars: usize) -> Result<(String, usize, bool), String> {
    extract_with_budget(path, max_chars, MAX_TOTAL_BYTES)
}

fn extract_with_budget(
    path: &Path,
    max_chars: usize,
    budget: usize,
) -> Result<(String, usize, bool), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read pdf failed: {e}"))?;
    let doc = load(&bytes)?;
    if doc.is_encrypted() {
        return Err("read pdf failed: the file needs a password".into());
    }

    let mut reader = PdfTextReader {
        doc: &doc,
        fonts: HashMap::new(),
        budget,
        incomplete: false,
        max_chars,
        out: String::new(),
        pen: None,
        moved: false,
    };
    let pages = doc.get_pages();
    for &page in pages.values() {
        // Stopping at `max_chars` is no loss: the caller sees the text pass its limit.
        if reader.is_done() {
            break;
        }
        reader.read_page(page);
    }
    // Read before the trim: the cap counts raw bytes, and trailing spaces stop the reading
    // without leaving text past the limit.
    let capped = reader.out.len() > 4 * max_chars;
    let lines: Vec<&str> = reader.out.lines().map(str::trim_end).collect();
    let text = lines.join("\n").trim().to_string();
    let incomplete =
        reader.incomplete || reader.budget == 0 || (capped && text.chars().count() <= max_chars);
    Ok((text, pages.len(), incomplete))
}

thread_local! {
    /// How many more objects `load` may keep.
    static OBJECTS_LEFT: Cell<usize> = const { Cell::new(0) };
}

fn load(bytes: &[u8]) -> Result<Document, String> {
    // `lopdf` limits each object stream but not their sum, so the filter counts the objects.
    let options = LoadOptions {
        filter: Some(|id, object| {
            let left = OBJECTS_LEFT.get().saturating_sub(count_objects(object));
            OBJECTS_LEFT.set(left);
            (left > 0).then(|| (id, object.clone()))
        }),
        max_decompressed_size: Some(MAX_OBJECT_STREAM_BYTES),
        ..Default::default()
    };
    OBJECTS_LEFT.set(MAX_OBJECTS);
    let doc = Document::load_mem_with_options(bytes, options)
        .map_err(|e| format!("read pdf failed: {e}"))?;
    if OBJECTS_LEFT.get() == 0 {
        return Err("read pdf failed: the file has too many objects".into());
    }
    Ok(doc)
}

fn count_objects(object: &Object) -> usize {
    1 + match object {
        Object::Array(items) => items.iter().map(count_objects).sum(),
        Object::Dictionary(dict) => dict.iter().map(|(_, item)| count_objects(item)).sum(),
        Object::Stream(stream) => stream.dict.len(),
        _ => 0,
    }
}

/// Values by ranges of character codes: first code -> (last code, value).
type CodeRanges<T> = BTreeMap<u32, (u32, T)>;

/// Finds the value for `code` and how far into its range the code is.
fn find_code<T>(ranges: &CodeRanges<T>, code: u32) -> Option<(u32, &T)> {
    let (first, (last, value)) = ranges.range(..=code).next_back()?;
    (code <= *last).then_some((code - first, value))
}

/// `/ToUnicode` entries by (bytes in the code, first code) -> (last code, UTF-16 text).
type ToUnicode = BTreeMap<(usize, u32), (u32, Vec<u16>)>;

#[derive(Default)]
struct PdfFont {
    /// First and last code of each code space. A code is as long as the bytes here.
    code_spaces: Vec<(Vec<u8>, Vec<u8>)>,
    /// The codes are UTF-16 themselves, as in `UniGB-UTF16-H`.
    utf16_codes: bool,
    /// UTF-16 text by `/ToUnicode`, keyed by the byte length of the code and its value, as `<41>`
    /// and `<0041>` are different codes. The last unit counts up inside a range.
    to_unicode: ToUnicode,
    /// Text by `/Encoding`, for the codes that `/ToUnicode` leaves out.
    encoding: Vec<String>,
    widths: CodeRanges<f64>,
    /// Width of the other codes. `None` when the font gives no widths at all.
    default_width: Option<f64>,
}

impl PdfFont {
    /// Splits the first character code off `codes`.
    fn next_code<'c>(&self, codes: &'c [u8]) -> (&'c [u8], &'c [u8]) {
        let fits = |(first, last): &&(Vec<u8>, Vec<u8>)| {
            let ranges = first.iter().zip(last);
            codes.len() >= first.len()
                && ranges
                    .zip(codes)
                    .all(|((first, last), code)| (first..=last).contains(&code))
        };
        let space = self
            .code_spaces
            .iter()
            .find(fits)
            .or(self.code_spaces.first());
        codes.split_at(
            space
                .map_or(1, |(first, _)| first.len())
                .clamp(1, codes.len()),
        )
    }

    fn width(&self, code: u32) -> Option<f64> {
        find_code(&self.widths, code).map_or(self.default_width, |(_, &width)| Some(width))
    }

    fn text(&self, len: usize, code: u32) -> String {
        let mapped = self
            .to_unicode
            .range(..=(len, code))
            .next_back()
            .filter(|((bytes, _), (last, _))| *bytes == len && code <= *last);
        let text = if let Some(((_, first), (_, units))) = mapped {
            let offset = code - first;
            let mut units = units.clone();
            if let Some(last) = units.last_mut() {
                *last = last.wrapping_add(offset as u16);
            }
            String::from_utf16_lossy(&units)
        } else if self.utf16_codes {
            String::from_utf16_lossy(&[(code >> 16) as u16, code as u16])
        } else {
            self.encoding
                .get(code as usize)
                .cloned()
                .unwrap_or_default()
        };
        text.replace(|c: char| c.is_control() || c == '\u{FFFD}', "")
    }
}

#[derive(Clone)]
struct TextState {
    ctm: Matrix,
    font: Option<Rc<PdfFont>>,
    size: f64,
    char_space: f64,
    word_space: f64,
    scale: f64,
    leading: f64,
}

/// Where the last shown string ended on the page.
struct Pen {
    x: f64,
    y: f64,
    /// The font gives no widths, so this is only an estimate.
    estimated: bool,
}

struct PdfTextReader<'a> {
    doc: &'a Document,
    fonts: HashMap<*const Dictionary, Rc<PdfFont>>,
    budget: usize,
    /// A page could not be read within the limits, so its text is missing.
    incomplete: bool,
    max_chars: usize,
    out: String,
    pen: Option<Pen>,
    /// The position was set since the last string, not only shifted by a `TJ` number.
    moved: bool,
}

impl<'a> PdfTextReader<'a> {
    fn is_done(&self) -> bool {
        // No character takes more than 4 bytes.
        self.budget == 0 || self.out.len() > 4 * self.max_chars
    }

    fn read_page(&mut self, page: ObjectId) {
        let mut resources = Vec::new();
        if let Ok((own, inherited)) = self.doc.get_page_resources(page) {
            resources.extend(own);
            resources.extend(
                inherited
                    .iter()
                    .filter_map(|&id| self.doc.get_dictionary(id).ok()),
            );
        }
        let limit = self.budget.min(MAX_STREAM_BYTES);
        match self.doc.get_page_content_with_limit(page, limit) {
            Ok(content) => {
                self.spend(content.len());
                self.read_content(&content, &resources, IDENTITY, 0);
            }
            Err(_) => self.incomplete = true,
        }
        for annotation in self.doc.get_page_annotations(page).unwrap_or_default() {
            self.read_annotation(annotation);
        }
        self.pen = None;
        if !self.out.is_empty() {
            self.out.push('\n');
        }
    }

    /// Reads what an annotation shows, such as the value of a form field.
    fn read_annotation(&mut self, annotation: &'a Dictionary) {
        let shown = || {
            let doc = self.doc;
            let states = annotation.get_deref(b"AP", doc).ok()?.as_dict().ok()?;
            let shown = match states.get_deref(b"N", doc).ok()? {
                Object::Dictionary(states) => {
                    let state = annotation.get(b"AS").ok()?.as_name().ok()?;
                    states.get_deref(state, doc).ok()?
                }
                shown => shown,
            };
            let corner = annotation.get_deref(b"Rect", doc).ok()?.as_array().ok()?;
            let number = |i: usize| corner.get(i)?.as_float_f64().ok();
            Some((shown.as_stream().ok()?, number(0)?, number(1)?))
        };
        let flags = annotation.get(b"F").and_then(Object::as_i64).unwrap_or(0);
        if flags & 2 == 0
            && let Some((form, x, y)) = shown()
        {
            self.read_form(form, &[], translate(x, y, IDENTITY), 1);
        }
    }

    fn spend(&mut self, bytes: usize) {
        self.budget = self.budget.saturating_sub(bytes.max(256));
    }

    /// Decompresses `stream` within the limits.
    fn stream_bytes(&mut self, stream: &Stream) -> Option<Vec<u8>> {
        let limit = self.budget.min(MAX_STREAM_BYTES);
        let bytes = stream.get_plain_content_with_limit(limit).ok();
        let read = bytes.as_ref().map_or(0, Vec::len);
        self.spend(read.max(stream.content.len()));
        bytes
    }

    fn resource(
        &self,
        resources: &[&'a Dictionary],
        kind: &[u8],
        name: &[u8],
    ) -> Option<&'a Object> {
        resources.iter().find_map(|dict| {
            let entries = dict.get_deref(kind, self.doc).ok()?.as_dict().ok()?;
            entries.get_deref(name, self.doc).ok()
        })
    }

    fn read_content(
        &mut self,
        content: &[u8],
        resources: &[&'a Dictionary],
        ctm: Matrix,
        depth: usize,
    ) {
        let mut state = TextState {
            ctm,
            font: None,
            size: 0.0,
            char_space: 0.0,
            word_space: 0.0,
            scale: 1.0,
            leading: 0.0,
        };
        let mut saved = Vec::new();
        let mut line = IDENTITY;
        let mut text = IDENTITY;

        for operation in Content::decode_iter(content).map_while(Result::ok) {
            let args = &operation.operands;
            let number = |i: usize| {
                args.get(i)
                    .and_then(|o| o.as_float_f64().ok())
                    .unwrap_or(0.0)
            };
            let matrix = || [0, 1, 2, 3, 4, 5].map(number);
            let operator = operation.operator.as_str();
            self.moved |= matches!(operator, "BT" | "Td" | "TD" | "Tm" | "T*" | "'" | "\"");
            match operator {
                "q" if saved.len() < MAX_SAVED_STATES => saved.push(state.clone()),
                "Q" => state = saved.pop().unwrap_or(state),
                "cm" => state.ctm = multiply(matrix(), state.ctm),
                "BT" => (line, text) = (IDENTITY, IDENTITY),
                "Tf" => {
                    let name = args.first().and_then(|o| o.as_name().ok()).unwrap_or(b"");
                    state.font = self.font(resources, name);
                    state.size = number(1);
                }
                "Tc" => state.char_space = number(0),
                "Tw" => state.word_space = number(0),
                "Tz" => state.scale = number(0) / 100.0,
                "TL" => state.leading = number(0),
                "Tm" => (line, text) = (matrix(), matrix()),
                "Td" | "TD" => {
                    if operator == "TD" {
                        state.leading = -number(1);
                    }
                    line = translate(number(0), number(1), line);
                    text = line;
                }
                "T*" | "'" | "\"" => {
                    line = translate(0.0, -state.leading, line);
                    text = line;
                    if operator == "\"" {
                        state.word_space = number(0);
                        state.char_space = number(1);
                    }
                    if let Some(Object::String(codes, _)) = args.last() {
                        self.show(codes, &state, &mut text);
                    }
                }
                "Tj" => {
                    if let Some(Object::String(codes, _)) = args.last() {
                        self.show(codes, &state, &mut text);
                    }
                }
                "TJ" => {
                    for item in args
                        .last()
                        .and_then(|o| o.as_array().ok())
                        .into_iter()
                        .flatten()
                    {
                        if let Object::String(codes, _) = item {
                            self.show(codes, &state, &mut text);
                        } else if let Ok(kern) = item.as_float_f64() {
                            let shift = -kern / 1000.0 * state.size * state.scale;
                            text = translate(shift, 0.0, text);
                        }
                    }
                }
                "Do" if depth < MAX_FORM_DEPTH => {
                    let name = args.first().and_then(|o| o.as_name().ok()).unwrap_or(b"");
                    if let Some(Object::Stream(object)) = self.resource(resources, b"XObject", name)
                        && matches!(
                            object.dict.get(b"Subtype").and_then(Object::as_name),
                            Ok(b"Form")
                        )
                    {
                        self.read_form(object, resources, state.ctm, depth + 1);
                    }
                }
                _ => {}
            }
            if self.is_done() {
                break;
            }
        }
    }

    fn read_form(
        &mut self,
        form: &'a Stream,
        resources: &[&'a Dictionary],
        ctm: Matrix,
        depth: usize,
    ) {
        let matrix = match form
            .dict
            .get_deref(b"Matrix", self.doc)
            .and_then(Object::as_array)
        {
            Ok(items) if items.len() == 6 => {
                [0, 1, 2, 3, 4, 5].map(|i| items[i].as_float_f64().unwrap_or(0.0))
            }
            _ => IDENTITY,
        };
        let own = form
            .dict
            .get_deref(b"Resources", self.doc)
            .and_then(Object::as_dict);
        if let Some(content) = self.stream_bytes(form) {
            let resources = own.map_or_else(|_| resources.to_vec(), |own| vec![own]);
            self.read_content(&content, &resources, multiply(matrix, ctm), depth);
        } else {
            // A form over its limit or unreadable leaves its text out.
            self.incomplete = true;
        }
    }

    fn font(&mut self, resources: &[&'a Dictionary], name: &[u8]) -> Option<Rc<PdfFont>> {
        let dict = self.resource(resources, b"Font", name)?.as_dict().ok()?;
        if let Some(font) = self.fonts.get(&std::ptr::from_ref(dict)) {
            return Some(font.clone());
        }
        let font = Rc::new(self.load_font(dict));
        self.fonts.insert(dict, font.clone());
        Some(font)
    }

    fn load_font(&mut self, dict: &'a Dictionary) -> PdfFont {
        let doc = self.doc;
        let number = |object: &Object| {
            let (_, object) = doc.dereference(object).ok()?;
            object.as_float_f64().ok()
        };
        let array = |dict: &'a Dictionary, key: &[u8]| {
            let items = dict.get_deref(key, doc).and_then(Object::as_array);
            items.map_or(&[][..], Vec::as_slice)
        };
        let subtype = dict
            .get(b"Subtype")
            .and_then(Object::as_name)
            .unwrap_or(b"");
        let encoding = dict.get_deref(b"Encoding", doc).ok();
        let mut font = PdfFont::default();

        if subtype == b"Type0" {
            font.code_spaces = vec![(vec![0; 2], vec![0xFF; 2])];
            if let Some(Object::Name(name)) = encoding {
                let name = String::from_utf8_lossy(name);
                font.utf16_codes =
                    name.starts_with("Uni") && (name.contains("UCS2") || name.contains("UTF16"));
                if font.utf16_codes {
                    let pairs = (vec![0xD8, 0, 0xDC, 0], vec![0xDB, 0xFF, 0xDF, 0xFF]);
                    font.code_spaces.insert(0, pairs);
                }
            }
            let descendant = array(dict, b"DescendantFonts").first();
            let descendant =
                descendant.and_then(|font| doc.dereference(font).ok()?.1.as_dict().ok());
            if let Some(descendant) = descendant {
                let width = descendant.get(b"DW").ok().and_then(number);
                font.default_width = Some(width.unwrap_or(1000.0) / 1000.0);
                let mut items = array(descendant, b"W").iter();
                while let (Some(first), Some(next)) = (items.next(), items.next()) {
                    self.spend(1);
                    let first = number(first).unwrap_or(0.0) as u32;
                    if let Ok((_, Object::Array(list))) = doc.dereference(next) {
                        self.spend(32 * list.len());
                        for (code, width) in (first..=0xFFFF).zip(list) {
                            let width = number(width).unwrap_or(0.0) / 1000.0;
                            font.widths.insert(code, (code, width));
                        }
                    } else if let (Some(last), Some(width)) =
                        (number(next), items.next().and_then(number))
                    {
                        font.widths.insert(first, (last as u32, width / 1000.0));
                    }
                }
            }
            if let Some(Object::Stream(map)) = encoding
                && let Some(map) = self.stream_bytes(map)
            {
                // The codes are not the glyph numbers that the widths are listed by.
                font.widths.clear();
                font.default_width = None;
                font.code_spaces = read_code_spaces(&map);
            }
        } else {
            font.code_spaces = vec![(vec![0], vec![0xFF])];
            font.encoding = simple_encoding(doc, encoding);
            // The glyphs of a Type 3 font have their own unit.
            let unit = array(dict, b"FontMatrix")
                .first()
                .filter(|_| subtype == b"Type3");
            let unit = unit.and_then(number).unwrap_or(0.001);
            let first = dict.get(b"FirstChar").ok().and_then(number).unwrap_or(0.0) as u32;
            for (code, width) in (first..=255).zip(array(dict, b"Widths")) {
                let width = number(width).unwrap_or(0.0) * unit;
                font.widths.insert(code, (code, width));
                font.default_width = Some(0.0);
            }
        }

        if let Ok(Object::Stream(map)) = dict.get_deref(b"ToUnicode", doc)
            && let Some(map) = self.stream_bytes(map)
        {
            read_to_unicode(&map, &mut font.to_unicode);
            self.spend(64 * font.to_unicode.len());
        }
        font
    }

    /// Appends the text of `codes` and moves `text` past it.
    fn show(&mut self, codes: &[u8], state: &TextState, text: &mut Matrix) {
        let Some(font) = &state.font else { return };
        let mut advance = 0.0;
        let mut shown = String::new();
        let mut rest = codes;
        while !rest.is_empty() {
            let (bytes, next) = font.next_code(rest);
            rest = next;
            let code = bytes
                .iter()
                .fold(0, |code, &byte| code << 8 | u32::from(byte));
            shown.push_str(&font.text(bytes.len(), code));
            advance += font.width(code).unwrap_or(0.5) * state.size + state.char_space;
            if bytes == b" " {
                advance += state.word_space;
            }
        }

        let start = multiply(*text, state.ctm);
        *text = translate(advance * state.scale, 0.0, *text);
        let end = multiply(*text, state.ctm);
        if shown.is_empty() {
            return;
        }

        if let Some(pen) = &self.pen {
            let length = start[0].hypot(start[1]).max(f64::MIN_POSITIVE);
            let em = (state.size * length).abs();
            let (dx, dy) = (start[4] - pen.x, start[5] - pen.y);
            let along = (dx * start[0] + dy * start[1]) / length;
            let across = (dy * start[0] - dx * start[1]) / length;
            // Without widths only the move itself tells that a new word starts.
            let apart = if pen.estimated && self.moved {
                along.abs() > 0.01 * em
            } else {
                along > 0.18 * em || along < -em
            };
            if across.abs() > 0.5 * em {
                self.out.push('\n');
            } else if apart && !self.out.ends_with(char::is_whitespace) {
                self.out.push(' ');
            }
        }
        self.out.push_str(&shown);
        self.pen = Some(Pen {
            x: end[4],
            y: end[5],
            estimated: font.default_width.is_none(),
        });
        self.moved = false;
    }
}

/// The text of the 256 codes of a font that is not composite, from its `/Encoding`.
fn simple_encoding(doc: &Document, encoding: Option<&Object>) -> Vec<String> {
    // `lopdf` knows the standard encodings and glyph names, but one unknown glyph name makes it
    // give up the whole font, so each name is looked up on its own.
    let decode = |encoding: Object, codes: &[u8]| -> Vec<String> {
        let font = dictionary! { "Type" => "Font", "Encoding" => encoding };
        let Ok(encoding) = font.get_font_encoding(doc) else {
            return vec![String::new(); codes.len()];
        };
        let text = |code: &u8| encoding.bytes_to_string(&[*code]).unwrap_or_default();
        codes.iter().map(text).collect()
    };
    let base = match encoding {
        Some(Object::Dictionary(dict)) => dict.get_deref(b"BaseEncoding", doc).ok(),
        other => other,
    };
    let base = base.cloned().unwrap_or_else(|| "StandardEncoding".into());
    let mut table = decode(base, &(0..=255).collect::<Vec<u8>>());

    if let Some(Object::Dictionary(dict)) = encoding
        && let Ok(Object::Array(differences)) = dict.get_deref(b"Differences", doc)
    {
        let mut code = 0;
        for item in differences {
            if let Ok(first) = item.as_i64() {
                code = first as usize;
            } else if let (Ok(name), Some(text)) = (item.as_name(), table.get_mut(code)) {
                // Names like `a65` or `g65` only repeat the code.
                let digits = name.strip_prefix(b"a").or(name.strip_prefix(b"g"));
                if digits != Some(code.to_string().as_bytes()) {
                    let names = vec![0.into(), Object::Name(name.to_vec())];
                    let encoding = dictionary! { "Differences" => names };
                    *text = decode(encoding.into(), &[0]).concat();
                }
                code += 1;
            }
        }
    }
    table
}

/// Reads the code spaces of a character map.
fn read_code_spaces(map: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
    static SPACE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"<([0-9A-Fa-f]{2,8})>\s*<([0-9A-Fa-f]{2,8})>|endcodespacerange").unwrap()
    });
    let bytes = |hex: &str| {
        let digits = hex.as_bytes().chunks(2);
        digits
            .filter_map(|byte| u8::from_str_radix(std::str::from_utf8(byte).ok()?, 16).ok())
            .collect()
    };
    let map = String::from_utf8_lossy(map);
    let Some((_, map)) = map.split_once("begincodespacerange") else {
        return Vec::new();
    };
    let ranges = SPACE
        .captures_iter(map)
        .map_while(|range| range.get(1).zip(range.get(2)));
    ranges
        .map(|(first, last)| (bytes(first.as_str()), bytes(last.as_str())))
        .collect()
}

/// Reads the `bfchar` and `bfrange` sections of a `/ToUnicode` map.
fn read_to_unicode(map: &[u8], text: &mut ToUnicode) {
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"<([0-9A-Fa-f\s]*)>|\[|\]|(?:begin|end)bf(?:char|range)").unwrap()
    });
    let code = |hex: &str| {
        (
            hex.len().div_ceil(2),
            u32::from_str_radix(hex, 16).unwrap_or(u32::MAX),
        )
    };
    let units = |hex: &str| -> Vec<u16> {
        let digits = hex.as_bytes().chunks(4);
        digits
            .filter_map(|unit| u16::from_str_radix(std::str::from_utf8(unit).ok()?, 16).ok())
            .collect()
    };
    let map = String::from_utf8_lossy(map);
    let mut codes_per_entry = 0;
    let mut codes = Vec::new();
    let mut in_list = false;
    for token in TOKEN.captures_iter(&map) {
        let Some(hex) = token.get(1) else {
            match &token[0] {
                "[" => in_list = true,
                "beginbfchar" => codes_per_entry = 1,
                "beginbfrange" => codes_per_entry = 2,
                "]" => {}
                _ => codes_per_entry = 0,
            }
            if &token[0] != "[" {
                in_list = false;
                codes.clear();
            }
            continue;
        };
        let hex: String = hex.as_str().split_whitespace().collect();
        if codes.len() < codes_per_entry {
            codes.push(code(&hex));
        } else if in_list {
            // A destination array is only valid after both ends of a `bfrange` entry.
            if let [first, last] = codes[..]
                && first <= last
            {
                text.insert(first, (first.1, units(&hex)));
                codes[0].1 = first.1.saturating_add(1);
            }
        } else if let (Some(&(len, first)), Some(&(_, last))) = (codes.first(), codes.last()) {
            text.insert((len, first), (last, units(&hex)));
            codes.clear();
        }
    }
}

fn multiply(a: Matrix, b: Matrix) -> Matrix {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

fn translate(x: f64, y: f64, matrix: Matrix) -> Matrix {
    multiply([1.0, 0.0, 0.0, 1.0, x, y], matrix)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes a PDF with one page for each pair of content and page entries, and reads it.
    fn read(doc: Document, pages: Vec<(&str, Dictionary)>) -> (String, usize) {
        let (text, pages, incomplete) = read_with_budget(doc, pages, MAX_TOTAL_BYTES);
        assert!(!incomplete);
        (text, pages)
    }

    fn read_with_budget(
        mut doc: Document,
        pages: Vec<(&str, Dictionary)>,
        budget: usize,
    ) -> (String, usize, bool) {
        let pages_id = doc.new_object_id();
        // The content streams are written last page first, to tell file order from page order.
        let mut kids: Vec<Object> = Vec::new();
        for (content, mut page) in pages.into_iter().rev() {
            let mut stream = Stream::new(dictionary! {}, content.as_bytes().to_vec());
            stream.compress().unwrap();
            page.set("Type", "Page");
            page.set("Parent", pages_id);
            page.set("Contents", doc.add_object(stream));
            let page = doc.add_object(page);
            kids.insert(0, page.into());
        }
        let count = kids.len() as i64;
        doc.objects.insert(
            pages_id,
            dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => count }.into(),
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", catalog);

        let file = tempfile::NamedTempFile::new().unwrap();
        doc.save(file.path()).unwrap();
        extract_with_budget(file.path(), 1000, budget).unwrap()
    }

    /// A composite font whose codes 1, 2, 3... stand for the characters of `text`.
    fn subset_font(doc: &mut Document, text: &str) -> ObjectId {
        let mut map = format!("{} beginbfchar\n", text.chars().count());
        for (code, character) in (1..).zip(text.chars()) {
            map += &format!("<{code:04X}> <{:04X}>\n", u32::from(character));
        }
        map += "endbfchar";
        let map = doc.add_object(Stream::new(dictionary! {}, map.into_bytes()));
        doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type0", "Encoding" => "Identity-H", "ToUnicode" => map,
            "DescendantFonts" => vec![dictionary! { "Subtype" => "CIDFontType2", "DW" => 500 }.into()],
        })
    }

    #[test]
    fn fonts_keep_their_own_characters_on_every_page() {
        let mut doc = Document::new();
        let title = subset_font(&mut doc, "标题");
        let body = subset_font(&mut doc, "привет");
        let image = doc.add_object(Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Image", "Filter" => "DCTDecode" },
            vec![0xFF, 0xD8],
        ));
        let page = dictionary! { "Resources" => dictionary! {
            "Font" => dictionary! { "F1" => title, "F2" => body },
            "XObject" => dictionary! { "Im1" => image },
        } };
        let (text, pages) = read(
            doc,
            vec![
                (
                    "BT /F1 20 Tf 50 700 Td <00010002> Tj /F2 10 Tf 0 -40 Td <00010002> Tj ET",
                    page.clone(),
                ),
                ("/Im1 Do BT /F2 10 Tf 50 700 Td <0003> Tj ET", page),
            ],
        );
        assert_eq!((text.as_str(), pages), ("标题\nпр\nи", 2));
    }

    #[test]
    fn words_follow_the_position_of_the_text() {
        let widths: Vec<Object> = vec![500.into(); 95];
        let font = dictionary! {
            "Type" => "Font", "Subtype" => "TrueType", "Encoding" => "WinAnsiEncoding",
            "FirstChar" => 32, "Widths" => widths,
        };
        let mut doc = Document::new();
        let resources = dictionary! { "Font" => dictionary! { "F1" => font } };
        let mut form = |text: &str| {
            let dict = dictionary! {
                "Type" => "XObject", "Subtype" => "Form", "Resources" => resources.clone(),
            };
            let content = format!("BT /F1 10 Tf 2 2 Td ({text}) Tj ET");
            doc.add_object(Stream::new(dict, content.into_bytes()))
        };
        let field = dictionary! {
            "Subtype" => "Widget", "Rect" => vec![50.into(), 500.into(), 150.into(), 520.into()],
            "AP" => dictionary! { "N" => form("Value of a field") },
        };
        let forms = dictionary! { "Fm1" => form("Inside a form") };
        let mut resources = resources;
        resources.set("XObject", forms);
        let page = dictionary! { "Resources" => resources, "Annots" => vec![field.into()] };
        let content = "BT /F1 10 Tf 12 TL 50 700 Td (P) Tj 5 0 Td (anthers) Tj 40 0 Td (won) Tj \
            [(Deep) -300 (Ch) 40 (at)] TJ (Next line) ' 0 0 (Third line) \" ET \
            BT /F1 10 Tf 100 676 Td (same line) Tj ET /Fm1 Do";
        let (text, _) = read(doc, vec![(content, page)]);
        assert_eq!(
            text,
            "Panthers wonDeep Chat\nNext line\nThird line same line\nInside a form\nValue of a field"
        );
    }

    /// A font with one-byte codes `<20>-<7E>` and two-byte codes `<0000>-<00FF>`, where the same
    /// number is a different character by its length: `<41>` is `A` and `<0041>` is `中`.
    #[test]
    fn codes_of_different_length_keep_their_own_characters() {
        let mut doc = Document::new();
        let spaces = "1 begincodespacerange\n<20> <7E>\n<0000> <00FF>\nendcodespacerange";
        let encoding = doc.add_object(Stream::new(dictionary! {}, spaces.as_bytes().to_vec()));
        let map = "2 beginbfchar\n<41> <0041>\n<0041> <4E2D>\nendbfchar\n\
            1 beginbfrange\n<42> <43> <0062>\n<0042> <0043> <4E2E>\nendbfrange";
        let map = doc.add_object(Stream::new(dictionary! {}, map.as_bytes().to_vec()));
        let font = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type0", "Encoding" => encoding, "ToUnicode" => map,
            "DescendantFonts" => vec![dictionary! { "Subtype" => "CIDFontType2", "DW" => 500 }.into()],
        });
        let page =
            dictionary! { "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } } };
        let content = "BT /F1 10 Tf 50 700 Td <410041> Tj <42420042> Tj ET";
        let (text, _) = read(doc, vec![(content, page)]);
        assert_eq!(text, "A中bb丮");
    }

    /// The byte budget runs out on page 2 of 2: the text of page 1 is kept but the caller is told
    /// that the rest is missing.
    #[test]
    fn a_page_left_unread_by_the_budget_is_reported() {
        let font =
            dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" };
        let page =
            dictionary! { "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } } };
        let long = format!("BT /F1 10 Tf 50 700 Td (Second) Tj ET {}", " ".repeat(200));
        let pages = vec![
            ("BT /F1 10 Tf 50 700 Td (First) Tj ET", page.clone()),
            (long.as_str(), page.clone()),
        ];
        let (text, count, incomplete) = read_with_budget(Document::new(), pages.clone(), 300);
        assert_eq!((text.as_str(), count, incomplete), ("First", 2, true));

        let (text, _, incomplete) = read_with_budget(Document::new(), pages, MAX_TOTAL_BYTES);
        assert_eq!((text.as_str(), incomplete), ("First\nSecond", false));
    }

    /// 4,000 trailing spaces inside the first `Tj` pass the byte cap on page 1; they are trimmed
    /// from the text, so the early stop must be recorded before the trim.
    #[test]
    fn an_early_stop_on_whitespace_is_reported() {
        let font =
            dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" };
        let page =
            dictionary! { "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } } };
        let first = format!("BT /F1 10 Tf 50 700 Td (First{}) Tj ET", " ".repeat(4000));
        let pages = vec![
            (first.as_str(), page.clone()),
            ("BT /F1 10 Tf 50 700 Td (Second) Tj ET", page),
        ];
        let (text, count, incomplete) = read_with_budget(Document::new(), pages, MAX_TOTAL_BYTES);
        assert_eq!((text.as_str(), count, incomplete), ("First", 2, true));
    }

    /// A form stream that decompresses past the bytes still allowed is skipped while the total
    /// budget has room, so its text is missing and the caller must be told.
    #[test]
    fn a_form_stream_over_its_limit_is_reported() {
        let mut doc = Document::new();
        let font =
            dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" };
        let body = format!("BT /F1 10 Tf 50 700 Td (Hidden) Tj ET {}", " ".repeat(4000));
        let mut form = Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 600.into(), 800.into()],
                "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
            },
            body.into_bytes(),
        );
        form.compress().unwrap();
        let form = doc.add_object(form);
        let page = dictionary! {
            "Resources" => dictionary! { "XObject" => dictionary! { "Fm1" => form } },
        };
        let pages = vec![("/Fm1 Do", page)];
        let (text, _, incomplete) = read_with_budget(doc, pages, 1000);
        assert_eq!((text.as_str(), incomplete), ("", true));
    }

    #[test]
    fn a_scanned_page_has_no_text() {
        let pages = vec![("q 600 0 0 800 0 0 cm /Im1 Do Q", dictionary! {})];
        assert_eq!(read(Document::new(), pages), (String::new(), 1));
    }
}
