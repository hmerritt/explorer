//! Convert only book-supplied math notation. Never evaluate scripts, read
//! external files, or share definitions between chapters.
use math_core::{LatexToMathML, MathDisplay};
use quick_xml::{Reader, events::Event};
use std::{borrow::Cow, collections::BTreeMap, sync::atomic::AtomicBool};

// Only braced arguments are accepted. The result goes through the same
// length, command and nesting limits as literal input.
const COMMANDS: [&str; 3] = [r"\newcommand", r"\renewcommand", r"\providecommand"];
type Definitions = BTreeMap<String, (usize, String)>;
fn group(input: &str) -> Option<(&str, &str)> {
    let input = input.trim_start().strip_prefix('{')?;
    let mut depth = 0;
    let mut chars = input.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' => {
                chars.next()?;
            }
            '{' => depth += 1,
            '}' if depth == 0 => return Some((&input[..i], &input[i + 1..])),
            '}' => depth -= 1,
            _ => {}
        }
    }
    None
}
fn definition<'a>(input: &'a str, defs: &mut Definitions) -> Option<&'a str> {
    let cmd = COMMANDS.into_iter().find(|c| input.starts_with(c))?;
    let (name, tail) = group(&input[cmd.len()..])?;
    let name = name.strip_prefix('\\')?;
    if name.is_empty() || name.len() > 32 || !name.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let (arity, tail) = if let Some(t) = tail.trim_start().strip_prefix('[') {
        let (n, t) = t.split_once(']')?;
        (n.parse::<usize>().ok()?, t)
    } else {
        (0, tail)
    };
    let (body, tail) = group(tail)?;
    if arity > 4 || body.len() > 512 || defs.len() >= 32 {
        return None;
    }
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        if c == '#' && !(1..=arity).contains(&(chars.next()?.to_digit(10)? as usize)) {
            return None;
        }
    }
    if defs.contains_key(name) {
        if cmd == r"\providecommand" {
            return Some(tail);
        }
        if cmd == r"\newcommand" {
            return None;
        }
    }
    defs.insert(name.to_owned(), (arity, body.to_owned()));
    Some(tail)
}
fn substitute<'a>(input: &'a str, defs: &Definitions) -> Option<Cow<'a, str>> {
    if defs.is_empty() && !input.contains(r"\textcolor") {
        return Some(Cow::Borrowed(input));
    }
    let mut result = Cow::Borrowed(input);
    // Iterative substitution also bounds indirect recursion and duplication.
    let mut from = 0;
    for _ in 0..64 {
        let Some(i) = result[from..].find('\\').map(|n| n + from) else {
            return Some(result);
        };
        let tail = &result[i + 1..];
        let len = tail.bytes().take_while(u8::is_ascii_alphabetic).count();
        if len == 0 {
            from = i + 1 + tail.chars().next()?.len_utf8();
            continue;
        }
        let name = &tail[..len];
        let (arity, body) = if let Some((n, body)) = defs.get(name) {
            (*n, body.as_str())
        } else if name == "textcolor" {
            (2, r"{\color{#1}{#2}}")
        } else {
            from = i + 1 + len;
            continue;
        };
        let mut rest = &tail[len..];
        let mut args = vec![];
        for _ in 0..arity {
            let (arg, t) = group(rest)?;
            args.push(arg);
            rest = t;
        }
        let end = result.len() - rest.len();
        let mut replacement = String::new();
        let mut chars = body.chars();
        while let Some(c) = chars.next() {
            if c == '#' {
                replacement.push_str(args[chars.next()?.to_digit(10)? as usize - 1]);
            } else {
                replacement.push(c);
            }
            if i + replacement.len() + rest.len() > 4096 {
                return None;
            }
        }
        result.to_mut().replace_range(i..end, &replacement);
        from = i;
    }
    None
}

fn environment(input: &str) -> Option<usize> {
    let (name, body) = group(input.strip_prefix(r"\begin")?)?;
    if !matches!(
        name,
        "align"
            | "align*"
            | "aligned"
            | "equation"
            | "equation*"
            | "gather"
            | "gather*"
            | "gathered"
            | "multline"
            | "matrix"
            | "pmatrix"
            | "bmatrix"
            | "Bmatrix"
            | "vmatrix"
            | "Vmatrix"
            | "array"
            | "subarray"
            | "darray"
            | "cases"
            | "rcases"
            | "dcases"
            | "drcases"
    ) {
        return None;
    }
    let close = format!(r"\end{{{name}}}");
    Some(input.len() - body.len() + body.find(&close)? + close.len())
}

// Only replace an annotation-only semantics tree. Presentation markup
// takes priority, including when a publisher supplies both representations.
fn annotation(inner: &str) -> Option<Cow<'_, str>> {
    let mut reader = Reader::from_str(inner);
    let mut source = None;
    loop {
        match reader.read_event().ok()? {
            Event::Start(t) if t.local_name().as_ref() == "semantics" => {}
            Event::Start(t) if t.local_name().as_ref() == "annotation" => {
                let encoding = super::book::attr(&t, b"encoding")?.to_ascii_lowercase();
                let data = reader.read_text(t.name()).ok()?;
                if matches!(
                    encoding.as_str(),
                    "application/x-tex" | "application/x-latex" | "math/tex" | "tex"
                ) {
                    source = Some(data.into_inner());
                }
            }
            Event::Text(t) if t.trim().is_empty() => {}
            Event::Comment(_) | Event::End(_) => {}
            Event::Eof => return source,
            _ => return None,
        }
    }
}
struct Converter<'a> {
    engine: LatexToMathML,
    defs: Definitions,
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
        let mut source = source.trim();
        let mut local;
        let defs = if COMMANDS.iter().any(|s| source.starts_with(*s)) {
            local = self.defs.clone();
            while let Some(rest) = definition(source, &mut local) {
                source = rest.trim_start();
            }
            if source.is_empty() {
                self.defs = local;
                self.output.push_str(&self.xml[self.from..start]);
                self.from = end;
                return;
            }
            &local
        } else {
            &self.defs
        };
        let Some(expanded) = substitute(source, defs) else {
            return;
        };
        let source = expanded.as_ref();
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
        let Ok(Ok(converted)) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.engine.convert_with_global_state(source, mode)
        })) else {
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

    // Script and annotation content would otherwise be hidden on parse failure.
    fn embedded(&mut self, start: usize, end: usize, value: &str, display: bool) {
        let value = value.trim();
        let source = value
            .strip_prefix("<![CDATA[")
            .and_then(|v| v.strip_suffix("]]>"))
            .map(Cow::Borrowed)
            .unwrap_or_else(|| quick_xml::escape::unescape(value).unwrap_or(Cow::Borrowed(value)));
        let mut body = source.trim();
        let mut block = display;
        for (open, close, is_block) in [
            (r"\(", r"\)", false),
            (r"\[", r"\]", true),
            ("$$", "$$", true),
            ("$", "$", false),
        ] {
            if let Some(inner) = body.strip_prefix(open).and_then(|s| s.strip_suffix(close)) {
                body = inner;
                block |= is_block;
                break;
            }
        }
        self.formula(start, end, body, block);
        if self.from != end && source.len() <= 4096 {
            self.output.push_str(&self.xml[self.from..start]);
            self.output
                .push_str(&quick_xml::escape::escape(source.as_ref()));
            self.from = end;
        }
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
            if rest.starts_with(r"\begin") {
                self.scans -= 1;
                if let Some(len) = environment(&rest[..rest.floor_char_boundary(4096)]) {
                    if let Ok(tex) = quick_xml::escape::unescape(&rest[..len]) {
                        self.formula(start + i, start + i + len, &tex, true);
                    }
                    i += len;
                    continue;
                }
            }
            if COMMANDS.iter().any(|s| rest.starts_with(*s)) {
                self.scans -= 1;
                let input = &rest[..rest.floor_char_boundary(1024)];
                let mut defs = self.defs.clone();
                if let Some(tail) = definition(input, &mut defs) {
                    let len = input.len() - tail.len();
                    if let Ok(tex) = quick_xml::escape::unescape(&rest[..len]) {
                        self.formula(start + i, start + i + len, &tex, false);
                    }
                    i += len;
                    continue;
                }
            }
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
                .find(|(j, _)| {
                    body[..*j].bytes().rev().take_while(|b| *b == b'\\').count() % 2 == 0
                })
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
    if !xml.contains('$')
        && !xml.contains('\\')
        && !xml.contains("script")
        && !xml.contains("annotation")
    {
        return Ok(Cow::Borrowed(xml));
    }
    let mut c = Converter {
        engine: LatexToMathML::new(Default::default()).map_err(|_| "Could not load TeX parser")?,
        xml,
        defs: Definitions::new(),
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
                            c.embedded(start, reader.buffer_position() as usize, &raw, display);
                        }
                    }
                    "math" => {
                        let inner = reader.read_text(tag.name()).map_err(|e| e.to_string())?;
                        if inner.len() <= 8192
                            && inner.contains("annotation")
                            && let Some(data) = annotation(&inner)
                        {
                            let display =
                                super::book::attr(&tag, b"display").as_deref() == Some("block");
                            c.embedded(start, reader.buffer_position() as usize, &data, display);
                        }
                    }
                    "head" | "pre" | "code" | "kbd" | "samp" | "style" | "svg" | "textarea"
                    | "annotation" => {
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
