//! Convert only book-supplied math notation. Never evaluate scripts, read
//! external files, or share TeX definitions between formulas.
use math_core::{LatexToMathML, MathDisplay};
use quick_xml::{Reader, events::Event};
use std::{borrow::Cow, sync::atomic::AtomicBool};

struct Converter<'a> {
    engine: LatexToMathML,
    xml: &'a str,
    output: String,
    from: usize,
    remaining: usize,
    attempts: usize,
    scans: usize,
}

impl Converter<'_> {
    fn formula(&mut self, start: usize, end: usize, source: &str, display: bool) {
        if self.attempts == 0 || source.len() > 4096 || source.trim().is_empty() {
            return;
        }
        self.attempts -= 1;
        // Bound nesting and implicit command recursion as well as output size.
        let mut depth = 0usize;
        let mut commands = 0;
        for c in source.chars() {
            match c {
                '{' => depth += 1,
                '}' => depth = depth.saturating_sub(1),
                '\\' | '^' | '_' => commands += 1,
                _ => {}
            }
            if depth > 20 || commands > 64 {
                return;
            }
        }
        let mode = if display {
            MathDisplay::Block
        } else {
            MathDisplay::Inline
        };
        let Ok(Ok(converted)) =
            std::panic::catch_unwind(|| self.engine.convert_with_local_state(source, mode))
        else {
            return;
        };
        let ml = converted.mathml;
        if ml.len() > self.remaining || ml.len() > 65536 {
            return;
        }
        self.output.push_str(&self.xml[self.from..start]);
        self.output.push_str(&ml);
        self.remaining -= ml.len();
        self.from = end;
    }

    fn scan(&mut self, start: usize, end: usize) {
        let text = &self.xml[start..end];
        let mut i = 0;
        while i < text.len() && self.attempts > 0 && self.scans > 0 {
            let Some(next) = text[i..].find(['\\', '$']) else {
                break;
            };
            i += next;
            let rest = &text[i..];
            let (open, close, display) = if rest.starts_with(r"\(") {
                (2, r"\)", false)
            } else if rest.starts_with(r"\[") {
                (2, r"\]", true)
            } else if rest.starts_with("$$") {
                (2, "$$", true)
            } else if rest.starts_with('$') {
                (1, "$", false)
            } else {
                i += if rest.starts_with(r"\$") || rest.starts_with(r"\\") {
                    2
                } else {
                    1
                };
                continue;
            };
            self.scans -= 1;
            let body = &rest[open..];
            let scan = &body[..body.floor_char_boundary(4096 + close.len())];
            let Some(len) = scan
                .match_indices(close)
                .find(|(j, _)| !body[..*j].ends_with('\\'))
                .map(|(j, _)| j)
            else {
                i += open;
                continue;
            };
            let raw = &body[..len];
            // Don't pair unrelated prices or consume whitespace in prose.
            if open == 1
                && (raw.trim() != raw
                    || raw.contains('\n')
                    || raw.is_empty()
                    || body[len + 1..].starts_with(|c: char| c.is_ascii_digit()))
            {
                i += 1;
                continue;
            }
            let finish = i + open + len + close.len();
            if let Ok(tex) = quick_xml::escape::unescape(raw) {
                self.formula(start + i, start + finish, &tex, display);
            }
            i = finish;
        }
    }
}

pub(super) fn expand<'a>(xml: &'a str, cancel: &AtomicBool) -> Result<Cow<'a, str>, String> {
    if !xml.contains('$') && !xml.contains(r"\(") && !xml.contains(r"\[") && !xml.contains("script")
    {
        return Ok(Cow::Borrowed(xml));
    }
    let mut c = Converter {
        engine: LatexToMathML::new(Default::default()).map_err(|_| "Could not load TeX parser")?,
        xml,
        output: String::new(),
        from: 0,
        remaining: 2 * 1024 * 1024,
        attempts: 2048,
        scans: 8192,
    };
    let mut reader = Reader::from_str(xml);
    let mut text = None;
    while c.attempts > 0 && c.remaining > 0 {
        super::book::check_cancel(cancel)?;
        let start = reader.buffer_position() as usize;
        let event = reader.read_event().map_err(|e| e.to_string())?;
        if matches!(event, Event::Text(_) | Event::GeneralRef(_)) {
            text.get_or_insert(start);
            continue;
        }
        if let Some(first) = text.take() {
            c.scan(first, start);
        }
        match event {
            Event::Start(tag) => {
                let name = tag.local_name().as_ref().to_ascii_lowercase();
                match name.as_str() {
                    "script" => {
                        let typ = super::book::attr(&tag, b"type")
                            .unwrap_or_default()
                            .to_ascii_lowercase();
                        let raw = reader.read_text(tag.name()).map_err(|e| e.to_string())?;
                        if typ.split(';').next().is_some_and(|t| {
                            matches!(
                                t.trim(),
                                "math/tex" | "application/x-tex" | "application/x-latex"
                            )
                        }) {
                            let display = typ
                                .split_whitespace()
                                .collect::<String>()
                                .contains("mode=display");
                            let value = raw.trim();
                            let source = if let Some(data) = value
                                .strip_prefix("<![CDATA[")
                                .and_then(|v| v.strip_suffix("]]>"))
                            {
                                Cow::Borrowed(data)
                            } else {
                                quick_xml::escape::unescape(value).unwrap_or(Cow::Borrowed(value))
                            };
                            let end = reader.buffer_position() as usize;
                            c.formula(start, end, &source, display);
                            if c.from != end && source.len() <= 4096 {
                                c.output.push_str(&xml[c.from..start]);
                                c.output
                                    .push_str(&quick_xml::escape::escape(source.as_ref()));
                                c.from = end;
                            }
                        }
                    }
                    "head" | "pre" | "code" | "kbd" | "samp" | "style" | "math" | "svg"
                    | "textarea" | "annotation" => {
                        reader.read_to_end(tag.name()).map_err(|e| e.to_string())?;
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if c.from == 0 {
        return Ok(Cow::Borrowed(xml));
    }
    c.output.push_str(&xml[c.from..]);
    Ok(Cow::Owned(c.output))
}
