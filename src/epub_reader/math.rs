//! Presentation MathML. Every formula keeps its original UTF-8 positions in
//! the linear text used for copying, searching and saved book locations.
use super::{
    book::{Span, TextKind},
    pagination::{PageItem, runs_for_range},
};
use gpui::{Hsla, Window, px};
use std::ops::Range;
mod opentype;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Expr {
    tag: String,
    attributes: String,
    color: Option<svgtypes::Color>,
    background: Option<svgtypes::Color>,
    equation: bool,
    align: Option<&'static str>,
    fences: Option<Box<[String; 3]>>,
    pub range: Range<usize>,
    children: Vec<Expr>,
}

impl Expr {
    // Read structure once in document order, even where the index of a
    // radical or a limit is drawn before its base on screen.
    pub fn description(&self, text: &str) -> String {
        let describe = |e: &Expr| e.description(text);
        match (self.tag.as_str(), self.children.as_slice()) {
            ("mfrac", [a, b]) => {
                format!("fraction {} over {} end fraction", describe(a), describe(b))
            }
            ("mroot", [a, b]) => {
                format!("root of degree {} of {} end root", describe(b), describe(a))
            }
            ("msqrt", kids) => format!(
                "square root of {} end root",
                kids.iter().map(describe).collect::<Vec<_>>().join(" ")
            ),
            ("munder", [a, b]) => format!("{} below {}", describe(a), describe(b)),
            ("mover", [a, b]) => format!("{} above {}", describe(a), describe(b)),
            ("munderover", [a, b, c]) => {
                format!("{} from {} to {}", describe(a), describe(b), describe(c))
            }
            ("msup", [a, b]) => format!("{} superscript {}", describe(a), describe(b)),
            ("msub", [a, b]) => format!("{} subscript {}", describe(a), describe(b)),
            ("msubsup", [a, b, c]) => format!(
                "{} subscript {} superscript {}",
                describe(a),
                describe(b),
                describe(c)
            ),
            (_, []) => text[self.range.clone()].to_owned(),
            ("mfenced", _) => text[self.range.clone()].to_owned(),
            ("mtable", kids) if self.equation => kids
                .iter()
                .map(describe)
                .collect::<Vec<_>>()
                .join(", next equation "),
            ("mtable", kids) => format!(
                "matrix {} end matrix",
                kids.iter()
                    .map(describe)
                    .collect::<Vec<_>>()
                    .join(", next row ")
            ),
            (_, kids) => kids.iter().map(describe).collect::<Vec<_>>().join(" "),
        }
    }
}

#[derive(Default)]
pub(super) struct Capture {
    stack: Vec<Expr>,
    formulas: Vec<Expr>,
    count: usize,
    disabled: bool,
}
impl Capture {
    pub fn active(&self) -> bool {
        !self.stack.is_empty()
    }
    pub fn start(&mut self, name: &str, offset: usize, tag: &quick_xml::events::BytesStart<'_>) {
        if self.disabled || (!self.active() && name != "math") {
            return;
        }
        if self.stack.len() >= 24 || self.count >= 512 {
            self.disabled = true;
            self.stack.clear();
            return;
        }
        self.count += 1;
        let attr = |key: &[u8]| super::book::attr(tag, key).filter(|s| s.len() <= 64);
        let mut color = attr(b"mathcolor").and_then(|v| v.parse().ok());
        let mut background = attr(b"mathbackground").and_then(|v| v.parse().ok());
        let mut align = None;
        let mut equation = false;
        if let Some(style) = super::book::attr(tag, b"style").filter(|s| s.len() <= 512) {
            for (key, value) in style.split(';').filter_map(|v| v.split_once(':')) {
                match key.trim() {
                    "text-align" if name == "mtd" => {
                        align = match value.trim() {
                            "left" => Some("left"),
                            "right" => Some("right"),
                            _ => None,
                        }
                    }
                    // math-core uses a full-width table with outer cells reserved for numbering.
                    "width" if name == "mtable" && value.trim() == "100%" => equation = true,
                    "color" => color = value.trim().parse().ok().or(color),
                    "background-color" => background = value.trim().parse().ok().or(background),
                    _ => {}
                }
            }
        }
        self.stack.push(Expr {
            color: color.or_else(|| self.stack.last()?.color),
            background,
            equation,
            align,
            fences: (name == "mfenced").then(|| {
                Box::new([
                    attr(b"open").unwrap_or_else(|| "(".into()),
                    attr(b"close").unwrap_or_else(|| ")".into()),
                    attr(b"separators").unwrap_or_else(|| ",".into()),
                ])
            }),
            tag: name.into(),
            attributes: opentype::attributes(tag),
            range: offset..offset,
            children: vec![],
        });
    }
    pub fn equation_row(&self) -> bool {
        self.stack.iter().rev().nth(1).is_some_and(|e| e.equation)
    }
    pub fn fence(&self, opening: bool) -> String {
        self.stack
            .last()
            .and_then(|e| e.fences.as_ref())
            .map_or_else(
                || if opening { "(".into() } else { ")".into() },
                |f| f[usize::from(!opening)].clone(),
            )
    }
    pub fn separator(&self, index: usize) -> Option<char> {
        let fences = self.stack.last()?.fences.as_ref()?;
        let mut chars = fences[2].chars().filter(|c| !c.is_whitespace());
        chars.clone().nth(index).or_else(|| chars.next_back())
    }
    pub fn end(&mut self, offset: usize) {
        let Some(mut expr) = self.stack.pop() else {
            return;
        };
        expr.range.end = offset;
        // Formulary reads alignment on the table. TeX emits it per cell.
        if expr.tag == "mtable"
            && !expr.attributes.contains(" columnalign=")
            && let Some(row) = expr.children.first()
            && row.children.iter().any(|c| c.align.is_some())
        {
            let cols = row
                .children
                .iter()
                .map(|c| c.align.unwrap_or("center"))
                .collect::<Vec<_>>()
                .join(" ");
            expr.attributes
                .push_str(&format!(" columnalign=\"{cols}\""));
        }
        if let Some(parent) = self.stack.last_mut() {
            parent.children.push(expr);
        } else if !expr.range.is_empty() {
            self.formulas.push(expr);
        }
    }
    pub fn finish(self) -> Vec<Expr> {
        self.formulas
    }
}

// Coordinates within a box are relative to its baseline. Attaching another
// box grows both extents, including nested radicals and stacked limits.
#[derive(Default)]
struct Layout {
    width: f32,
    above: f32,
    below: f32,
    items: Vec<PageItem>,
}
impl Layout {
    fn add(&mut self, mut part: Self, x: f32, y: f32) {
        self.width = self.width.max(x + part.width);
        self.above = self.above.max(part.above - y);
        self.below = self.below.max(part.below + y);
        part.shift(x, y);
        self.items.extend(part.items);
    }
    fn shift(&mut self, dx: f32, dy: f32) {
        for item in &mut self.items {
            match item {
                PageItem::Text { x, y, .. } | PageItem::Rule { x, y, .. } => {
                    *x += dx;
                    *y += dy;
                }
                PageItem::Image { .. } => unreachable!(),
            }
        }
    }
    fn rule(&mut self, x: f32, y: f32, width: f32, size: f32) {
        self.items.push(PageItem::Rule {
            plane: None,
            math: true,
            ink: None,
            x,
            y,
            width,
            height: (size / 16.).max(1.),
        });
    }
}

pub(super) struct Typesetter<'a> {
    pub block: usize,
    pub publisher: bool,
    pub text: &'a str,
    pub spans: &'a [Span],
    pub family: &'a str,
    pub kind: &'a TextKind,
    pub color: Hsla,
    pub link: Hsla,
    pub window: &'a Window,
}

impl Typesetter<'_> {
    fn token(&self, range: Range<usize>, size: f32, radical: bool) -> Option<Layout> {
        let text = self.text.get(range.clone())?;
        if text.is_empty() {
            return None;
        }
        let mut runs = runs_for_range(
            self.spans,
            range.clone(),
            self.family,
            self.kind,
            self.color,
            self.link,
        );
        let text = if radical {
            runs.truncate(1);
            runs.first_mut()?.len = "√".len();
            "√"
        } else {
            text
        };
        let line =
            self.window
                .text_system()
                .shape_line(text.to_owned().into(), px(size), &runs, None);
        let (above, below) = (f32::from(line.ascent), f32::from(line.descent));
        Some(Layout {
            width: f32::from(line.width),
            above,
            below,
            items: vec![PageItem::Text {
                radical: None,
                math_image: None,
                block: self.block,
                range,
                line,
                x: 0.,
                y: -above,
                height: above + below,
            }],
        })
    }

    fn row(&self, nodes: &[Expr], size: f32) -> Option<Layout> {
        let mut row = Layout::default();
        for e in nodes {
            let gap = if e.tag == "mo" { size * 0.12 } else { 0. };
            row.add(self.expr(e, size)?, row.width + gap, 0.);
            row.width += gap;
        }
        Some(row)
    }

    fn expr(&self, e: &Expr, size: f32) -> Option<Layout> {
        let mut out = Layout::default();
        let small = (size * 0.72).max(8.);
        let gap = size * 0.14;
        let kids = e.children.as_slice();
        match (e.tag.as_str(), kids) {
            (_, []) => return self.token(e.range.clone(), size, false),
            ("math" | "mrow" | "mstyle" | "semantics" | "mtd", _) => return self.row(kids, size),
            ("mfrac", [a, b]) => {
                let n = self.expr(a, (size * 0.88).max(8.))?;
                let d = self.expr(b, (size * 0.88).max(8.))?;
                let w = n.width.max(d.width) + 2. * gap;
                let axis = -size * 0.28;
                let (nx, ny) = ((w - n.width) / 2., axis - gap - n.below);
                let (dx, dy) = ((w - d.width) / 2., axis + gap + d.above);
                out.add(n, nx, ny);
                out.add(d, dx, dy);
                out.rule(0., axis, w, size);
                out.width = w;
            }
            ("msqrt", _) | ("mroot", [_, _]) => {
                let body = if e.tag == "mroot" {
                    let index = self.expr(&kids[1], small)?;
                    out.add(index, 0., -size * 0.55);
                    self.expr(&kids[0], size)?
                } else {
                    self.row(kids, size)?
                };
                // Stretch the radical to the measured radicand. Its top joins
                // the overbar regardless of the current font's square-root glyph.
                let mut sign = self.token(e.range.start..e.range.start + 3, size, true)?;
                let thickness = (size / 16.).max(1.);
                let top = -body.above;
                let bottom = body.below * 0.5;
                if let PageItem::Text {
                    radical, y, height, ..
                } = &mut sign.items[0]
                {
                    *radical = Some(thickness);
                    *y = top;
                    *height = bottom - top;
                }
                sign.above = -top;
                sign.below = bottom;
                out.add(sign, out.width, 0.);
                out.rule(out.width - thickness, top, body.width + thickness, size);
                out.add(body, out.width, 0.);
            }
            ("msub" | "msup" | "munder" | "mover", [_, _])
            | ("msubsup" | "munderover", [_, _, _]) => {
                let base = self.expr(&kids[0], size)?;
                let stacked = matches!(e.tag.as_str(), "munder" | "mover" | "munderover");
                let mut scripts = vec![];
                let mut w = base.width;
                for (i, child) in kids.iter().enumerate().skip(1) {
                    let upper = i == 2 || matches!(e.tag.as_str(), "msup" | "mover");
                    let part = self.expr(child, small)?;
                    let y = match (stacked, upper) {
                        (true, true) => -base.above - gap - part.below,
                        (true, false) => base.below + gap + part.above,
                        (false, true) => -(size * 0.53).max(base.above * 0.62),
                        (false, false) => (size * 0.35).max(base.below),
                    };
                    if stacked {
                        w = w.max(part.width);
                    }
                    scripts.push((part, y));
                }
                let x = (w - base.width) / 2.;
                out.add(base, x, 0.);
                for (part, y) in scripts {
                    let x = if stacked { (w - part.width) / 2. } else { w };
                    out.add(part, x, y);
                }
            }
            ("mtable", _) => return self.table(kids, size),
            ("mfenced", _) => {
                let mut start = e.range.start;
                for child in kids {
                    if start < child.range.start {
                        out.add(
                            self.token(start..child.range.start, size, false)?,
                            out.width,
                            0.,
                        );
                    }
                    out.add(self.expr(child, size)?, out.width, 0.);
                    start = child.range.end;
                }
                out.add(self.token(start..e.range.end, size, false)?, out.width, 0.);
            }
            _ => return None,
        }
        Some(out)
    }

    fn table(&self, rows: &[Expr], size: f32) -> Option<Layout> {
        let mut columns = vec![0f32; rows.first()?.children.len()];
        if columns.is_empty() {
            return None;
        }
        let mut grid = vec![];
        let mut height = 0.;
        for row in rows {
            if row.tag != "mtr" || row.children.len() != columns.len() {
                return None;
            }
            let (mut above, mut below) = (0f32, 0f32);
            let mut cells = vec![];
            for (col, cell) in columns.iter_mut().zip(&row.children) {
                let part = self.expr(cell, size)?;
                *col = col.max(part.width);
                above = above.max(part.above);
                below = below.max(part.below);
                cells.push(part);
            }
            grid.push((cells, height + above));
            height += above + below + size * 0.2;
        }
        let mut out = Layout::default();
        for (cells, y) in grid {
            let mut x = 0.;
            for (cell, w) in cells.into_iter().zip(&columns) {
                let dx = x + (w - cell.width) / 2.;
                out.add(cell, dx, y - height / 2. - size * 0.2);
                x += w + size * 0.6;
            }
        }
        Some(out)
    }

    /// Wrap between words and whole formulas. If an expression cannot fit
    /// on an empty page, leave its linear representation to normal pagination.
    pub fn line(
        &self,
        start: usize,
        x: f32,
        y: f32,
        width: f32,
        size: f32,
        min_height: f32,
    ) -> Option<(Vec<PageItem>, usize, f32)> {
        if self.text.len() > 8192 || self.spans.len() > 1024 || self.text.contains('\n') {
            return None;
        }
        let mut formulas = self
            .kind
            .math
            .iter()
            .filter(|e| e.range.end > start)
            .peekable();
        if formulas.peek()?.range.start < start {
            return None;
        }
        let mut row = Layout::default();
        let mut pos = start;
        while pos < self.text.len() {
            let (part, end) = if let Some(e) = formulas.next_if(|e| e.range.start == pos) {
                (
                    self.opentype(e, size).or_else(|| self.expr(e, size))?,
                    e.range.end,
                )
            } else {
                let limit = formulas.peek().map_or(self.text.len(), |e| e.range.start);
                let word = self
                    .text
                    .get(pos..limit)?
                    .split_inclusive(char::is_whitespace)
                    .next()?;
                let end = pos + word.len();
                (self.token(pos..end, size, false)?, end)
            };
            if row.width + part.width > width {
                break;
            }
            row.add(part, row.width, 0.);
            pos = end;
        }
        if pos == start || row.items.is_empty() {
            return None;
        }
        let height = min_height.max(row.above + row.below + size * 0.16);
        let centered = self.kind.math.len() == 1 && self.kind.math[0].range == (0..self.text.len());
        let left = if centered {
            x + (width - row.width) / 2.
        } else {
            x
        };
        row.shift(left, y + (height + row.above - row.below) / 2.);
        Some((row.items, pos, height))
    }
}

pub(super) fn paint_radical(
    window: &mut Window,
    origin: gpui::Point<gpui::Pixels>,
    width: gpui::Pixels,
    height: f32,
    thickness: f32,
    color: Hsla,
) {
    use gpui::{PathBuilder, point};
    let mut path = PathBuilder::stroke(px(thickness));
    path.move_to(origin + point(px(0.), px(height * 0.6)));
    path.line_to(origin + point(width * 0.22, px(height * 0.54)));
    path.line_to(origin + point(width * 0.47, px(height)));
    path.line_to(origin + point(width * 0.89, px(thickness * 0.5)));
    path.line_to(origin + point(width, px(thickness * 0.5)));
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}
