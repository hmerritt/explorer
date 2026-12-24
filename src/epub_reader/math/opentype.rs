//! Use the bundled font for both layout and outline lookup: glyph ids from
//! MATH variant/assembly tables are specific to that exact font.
use super::{Expr, Layout, Typesetter};
use crate::epub_reader::pagination::PageItem;
use formulary::{Item, LayoutOptions, MathFont};
use gpui::px;
use resvg::tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Transform};
use std::{
    fmt::Write,
    ops::Range,
    sync::{Arc, LazyLock},
};

// Include the attribution and permission notice in standalone builds too.
#[used]
static STIX_LICENSE: &[u8] = include_bytes!("../../../assets/fonts/STIXTwoMath-OFL.txt");
const DATA: &[u8] = include_bytes!("../../../assets/fonts/STIXTwoMath-Regular.otf");
static FONT: LazyLock<MathFont<'static>> =
    LazyLock::new(|| MathFont::new(DATA, 0).expect("bundled STIX Two Math"));
static FACE: LazyLock<ttf_parser::Face<'static>> =
    LazyLock::new(|| ttf_parser::Face::parse(DATA, 0).expect("bundled STIX Two Math"));

pub(super) fn attributes(tag: &quick_xml::events::BytesStart<'_>) -> String {
    let mut result = String::new();
    for attr in tag.attributes().flatten().take(48) {
        let name = attr.key.local_name();
        let name = name.as_ref();
        if !matches!(
            name,
            "display"
                | "displaystyle"
                | "dir"
                | "mathvariant"
                | "scriptlevel"
                | "mathsize"
                | "stretchy"
                | "symmetric"
                | "largeop"
                | "movablelimits"
                | "form"
                | "accent"
                | "accentunder"
                | "linethickness"
                | "open"
                | "close"
                | "separators"
                | "columnalign"
                | "rowalign"
                | "rowspan"
                | "columnspan"
                | "width"
                | "height"
                | "depth"
                | "lspace"
                | "rspace"
                | "voffset"
                | "minsize"
                | "maxsize"
        ) {
            continue;
        }
        let Ok(value) = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0) else {
            continue;
        };
        if value.len() > 64 || result.len() > 512 {
            continue;
        }
        // Reject pathological font multipliers, table spans and lengths
        // before handing dimensions to the layout engine.
        if !matches!(
            name,
            "open" | "close" | "separators" | "form" | "mathvariant" | "columnalign" | "rowalign"
        ) {
            let n = value.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
            if n.is_empty()
                && !matches!(
                    value.as_ref(),
                    "inline" | "block" | "true" | "false" | "rtl" | "ltr" | "infinity"
                )
            {
                continue;
            }
            if !n.is_empty()
                && !n.parse::<f32>().is_ok_and(|v| {
                    v.is_finite()
                        && v.abs()
                            <= match name {
                                "rowspan" | "columnspan" => 32.,
                                "scriptlevel" => 4.,
                                "mathsize" if value.ends_with("em") || value.ends_with("ex") => 2.,
                                _ => 256.,
                            }
                })
            {
                continue;
            }
        }
        let _ = write!(
            result,
            " {name}=\"{}\"",
            quick_xml::escape::escape(value.as_ref())
        );
    }
    result
}

struct Token {
    range: Range<usize>,
    ink: Option<gpui::Hsla>,
}

fn rgba(r: u8, g: u8, b: u8, a: u8) -> gpui::Hsla {
    gpui::rgba(u32::from_be_bytes([r, g, b, a])).into()
}

impl Expr {
    // Pass a token identifier through the layout engine's inherited colour
    // channel. It survives reordered scripts and multi-piece delimiters,
    // so every painted run can still map back to the original selection.
    fn emit(
        &self,
        text: &str,
        ml: &mut String,
        ranges: &mut Vec<Token>,
        publisher: bool,
    ) -> Option<()> {
        if !self.tag.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return None;
        }
        // Expand mfenced to explicit operators so each delimiter and
        // separator has its own selection range and projected origin.
        let tag = if self.fences.is_some() {
            "mrow"
        } else {
            &self.tag
        };
        let range = match self.tag.as_str() {
            "msqrt" => self.range.start..self.range.start + 3,
            "mroot" => self.range.start..self.range.start + 4,
            _ => self.range.clone(),
        };
        text.get(range.clone())?;
        ranges.push(Token {
            range,
            ink: self
                .color
                .filter(|_| publisher)
                .map(|c| rgba(c.red, c.green, c.blue, c.alpha)),
        });
        let mut background = String::new();
        if publisher && let Some(c) = self.background {
            write!(
                background,
                " mathbackground=\"#{:02x}{:02x}{:02x}{:02x}\"",
                c.red, c.green, c.blue, c.alpha
            )
            .ok()?;
        }
        write!(
            ml,
            "<{}{}{background} mathcolor=\"#{:06x}\">",
            tag,
            self.attributes,
            ranges.len()
        )
        .ok()?;
        if self.fences.is_some() {
            let ink = ranges.last()?.ink;
            let mut start = self.range.start;
            for i in 0..=self.children.len() {
                let child = self.children.get(i);
                let end = child.map_or(self.range.end, |e| e.range.start);
                if start < end {
                    ranges.push(Token {
                        range: start..end,
                        ink,
                    });
                    let stretch = i == 0 || child.is_none();
                    write!(
                        ml,
                        "<mo stretchy=\"{stretch}\" mathcolor=\"#{:06x}\">{}</mo>",
                        ranges.len(),
                        quick_xml::escape::escape(text.get(start..end)?)
                    )
                    .ok()?;
                }
                if let Some(child) = child {
                    child.emit(text, ml, ranges, publisher)?;
                    start = child.range.end;
                }
            }
        } else if self.children.is_empty() {
            ml.push_str(&quick_xml::escape::escape(text.get(self.range.clone())?));
        } else {
            for child in &self.children {
                child.emit(text, ml, ranges, publisher)?;
            }
        }
        write!(ml, "</{tag}>").ok()?;
        Some(())
    }
}

#[derive(Default)]
struct Outline(PathBuilder);
impl ttf_parser::OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y);
    }
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        self.0.quad_to(a, b, x, y);
    }
    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
        self.0.cubic_to(a, b, c, d, x, y);
    }
    fn close(&mut self) {
        self.0.close();
    }
}

fn marker(item: &Item) -> Option<usize> {
    let (Item::Glyph { color: Some(c), .. } | Item::Rule { color: Some(c), .. }) = item else {
        return None;
    };
    ((c.r as usize) << 16 | (c.g as usize) << 8 | c.b as usize).checked_sub(1)
}

impl Typesetter<'_> {
    pub(super) fn opentype(&self, e: &Expr, size: f32) -> Option<Layout> {
        let (mut ml, mut ranges) = (String::new(), Vec::new());
        e.emit(self.text, &mut ml, &mut ranges, self.publisher)?;
        let layout = std::panic::catch_unwind(|| {
            let root = formulary::parse(&ml).ok()?;
            if root.has_arabic_text() {
                return None;
            }
            Some(formulary::layout(
                &root,
                &FONT,
                &LayoutOptions { font_size: size },
            ))
        })
        .ok()??;
        if layout.items.is_empty()
            || layout.items.len() > 4096
            || ![layout.width, layout.ascent, layout.descent]
                .iter()
                .all(|v| v.is_finite() && v.abs() < 8192.)
        {
            return None;
        }
        let mut out = Layout {
            width: layout.width,
            above: layout.ascent,
            below: layout.descent,
            items: vec![],
        };
        let mut items = layout.items.as_slice();
        let mut budget = 4_194_304;
        while let Some(first) = items.first() {
            match *first {
                Item::Rule { x, y, w, h, .. } | Item::Background { x, y, w, h, .. } => {
                    let ink = if let Item::Background { color: c, .. } = first {
                        Some(rgba(c.r, c.g, c.b, c.a))
                    } else {
                        marker(first).and_then(|index| ranges.get(index)?.ink)
                    };
                    out.items.push(PageItem::Rule {
                        plane: None,
                        math: true,
                        ink,
                        x,
                        y,
                        width: w,
                        height: h,
                    });
                    items = &items[1..];
                }
                Item::Glyph { .. } => {
                    let index = marker(first)?;
                    let len = items
                        .iter()
                        // A radical and its overbar share a marker but only
                        // glyphs belong to a font outline run.
                        .take_while(|it| {
                            matches!(it, Item::Glyph { .. }) && marker(it) == Some(index)
                        })
                        .count();
                    self.draw_run(&mut out, ranges.get(index)?, &items[..len], &mut budget)?;
                    items = &items[len..];
                }

                _ => return None,
            }
        }
        Some(out)
    }

    fn draw_run(
        &self,
        out: &mut Layout,
        token: &Token,
        items: &[Item],
        budget: &mut usize,
    ) -> Option<()> {
        let range = token.range.clone();
        let Item::Glyph { y: baseline, .. } = items[0] else {
            return None;
        };
        let mut shapes = vec![];
        let (mut left, mut top, mut right, mut bottom) = (
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        );
        let mut font_size = 0f32;
        for item in items {
            let Item::Glyph {
                id,
                x,
                y,
                size,
                advance,
                mirrored,
                ..
            } = *item
            else {
                return None;
            };
            if id.0 == 0 || !(0.1..=512.).contains(&size) {
                return None;
            }
            font_size = font_size.max(size);
            let mut outline = Outline::default();
            let Some(b) = FACE.outline_glyph(ttf_parser::GlyphId(id.0), &mut outline) else {
                continue;
            };
            let scale = size / FACE.units_per_em() as f32;
            let (sx, tx) = if mirrored {
                (-scale, x + advance)
            } else {
                (scale, x)
            };
            let (a, bx) = (tx + sx * b.x_min as f32, tx + sx * b.x_max as f32);
            left = left.min(x).min(a.min(bx));
            right = right.max(x + advance).max(a.max(bx));
            top = top.min(y - scale * b.y_max as f32);
            bottom = bottom.max(y - scale * b.y_min as f32);
            shapes.push((
                outline.0.finish()?,
                Transform::from_row(sx, 0., 0., -scale, tx, y),
            ));
        }
        if shapes.is_empty() {
            return Some(());
        }
        let (w, h) = (right - left, bottom - top);
        let (sw, sh) = ((w * 2.).ceil() as u32, (h * 2.).ceil() as u32);
        *budget = budget.checked_sub((sw as usize).checked_mul(sh as usize)?)?;
        let mut pixmap = Pixmap::new(sw, sh)?;
        let mut paint = Paint::default();
        let linked = self
            .spans
            .iter()
            .any(|s| s.style.link.is_some() && s.range.contains(&range.start));
        let c = token
            .ink
            .unwrap_or(if linked { self.link } else { self.color })
            .to_rgb();
        paint.set_color_rgba8(
            (255. * c.b) as u8,
            (255. * c.g) as u8,
            (255. * c.r) as u8,
            (255. * c.a) as u8,
        );
        for (path, t) in shapes {
            let t = t
                .post_translate(-left, -top)
                .post_scale(sw as f32 / w, sh as f32 / h);
            pixmap.fill_path(&path, &paint, FillRule::Winding, t, None);
        }
        let mut data = pixmap.take();
        // GPUI takes straight-alpha BGRA. All pixels use the same ink.
        for pixel in data.chunks_exact_mut(4) {
            pixel[..3].copy_from_slice(&[
                (255. * c.b) as u8,
                (255. * c.g) as u8,
                (255. * c.r) as u8,
            ]);
        }
        let frame = image::Frame::new(image::RgbaImage::from_raw(sw, sh, data)?);
        let mut token = self.token(range, font_size, false)?.items.pop()?;
        let PageItem::Text {
            line,
            x,
            y,
            height,
            math_image,
            ..
        } = &mut token
        else {
            return None;
        };
        *math_image = Some(Arc::new(gpui::RenderImage::new(vec![frame])));
        *x = left;
        *y = top;
        *height = h;
        // Preserve text offsets for hit testing, even when a stretchy
        // operator has been assembled from multiple MATH glyphs.
        let old: &gpui::LineLayout = line;
        let mut runs = old.runs.clone();
        let factor = w / f32::from(old.width).max(0.01);
        for run in &mut runs {
            for glyph in &mut run.glyphs {
                glyph.position.x *= factor;
            }
        }
        **line = Arc::new(gpui::LineLayout {
            width: px(w),
            font_size: old.font_size,
            ascent: px(baseline - top),
            descent: px(bottom - baseline),
            runs,
            len: old.len,
        });
        out.items.push(token);
        Some(())
    }
}
