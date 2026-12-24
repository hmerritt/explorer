//! CSS transforms for fixed-layout blocks. Resolve lengths in the source
//! viewport, then move the item origin once and retain only the linear part.
//! This keeps page shifts (scrolling and spreads) independent of rotation.
use gpui::{Pixels, Point, RenderImage, point, px};
use resvg::tiny_skia::{FilterQuality, Pixmap, PixmapPaint, PixmapRef, Transform};
use std::{collections::BTreeMap, sync::Arc};

fn number(s: &str) -> Option<f32> {
    s.parse::<f32>()
        .ok()
        .filter(|v| v.is_finite() && v.abs() <= 65536.)
}
fn length(s: &str, full: f32) -> Option<f32> {
    if let Some(p) = s.strip_suffix('%') {
        Some(number(p)? * full / 100.)
    } else {
        number(s.strip_suffix("px").unwrap_or(s))
    }
}
fn angle(s: &str) -> Option<f32> {
    for (suffix, k) in [
        ("grad", 0.9),
        ("deg", 1.),
        ("turn", 360.),
        ("rad", 180. / std::f32::consts::PI),
    ] {
        if let Some(n) = s.strip_suffix(suffix) {
            return Some(number(n)? * k);
        }
    }
    (number(s)? == 0.).then_some(0.)
}
fn operation(name: &str, args: &[&str], w: f32, h: f32) -> Option<Transform> {
    let tx = |x, y| Transform::from_translate(x, y);
    let scale = |x, y| Transform::from_scale(x, y);
    let skew = |x: f32, y: f32| Transform::from_skew(x.to_radians().tan(), y.to_radians().tan());
    Some(match (name, args) {
        ("translate" | "translatex", [x]) => tx(length(x, w)?, 0.),
        ("translatey", [y]) => tx(0., length(y, h)?),
        ("translate", [x, y]) => tx(length(x, w)?, length(y, h)?),
        ("translate3d", [x, y, z]) if length(z, 1.)? == 0. => tx(length(x, w)?, length(y, h)?),
        ("scale", [s]) => scale(number(s)?, number(s)?),
        ("scale", [x, y]) => scale(number(x)?, number(y)?),
        ("scalex", [x]) => scale(number(x)?, 1.),
        ("scaley", [y]) => scale(1., number(y)?),
        ("rotate" | "rotatez", [a]) => Transform::from_rotate(angle(a)?),
        ("skew" | "skewx", [a]) => skew(angle(a)?, 0.),
        ("skewy", [a]) => skew(0., angle(a)?),
        ("skew", [a, b]) => skew(angle(a)?, angle(b)?),
        ("matrix", [a, b, c, d, x, y]) => Transform::from_row(
            number(a)?,
            number(b)?,
            number(c)?,
            number(d)?,
            number(x)?,
            number(y)?,
        ),
        ("matrix3d", args) if args.len() == 16 => {
            let m = args.iter().map(|s| number(s)).collect::<Option<Vec<_>>>()?;
            if [2, 3, 6, 7, 8, 9, 11, 14].iter().any(|&i| m[i] != 0.) || m[10] != 1. || m[15] != 1.
            {
                return None;
            }
            Transform::from_row(m[0], m[1], m[4], m[5], m[12], m[13])
        }
        _ => return None,
    })
}
pub(super) fn parse(css: &BTreeMap<String, String>, w: f32, h: f32) -> Option<Transform> {
    let prop = |key: &str| {
        css.get(key)
            .or_else(|| css.get(&format!("-webkit-{key}")))
            .map(String::as_str)
    };
    let mut tail = prop("transform").unwrap_or("none").trim();
    if tail == "none" {
        return Some(Transform::identity());
    }
    if tail.len() > 2048 || tail.is_empty() {
        return None;
    }
    let mut parts = prop("transform-origin")
        .unwrap_or("center")
        .split_whitespace();
    let mut x = parts.next()?;
    let mut y = parts.next().unwrap_or("center");
    if parts.next().is_some_and(|z| length(z, 1.) != Some(0.)) || parts.next().is_some() {
        return None;
    }
    if matches!(x, "top" | "bottom") || matches!(y, "left" | "right") {
        std::mem::swap(&mut x, &mut y);
    }
    let ox = match x {
        "left" => 0.,
        "center" => w / 2.,
        "right" => w,
        _ => length(x, w)?,
    };
    let oy = match y {
        "top" => 0.,
        "center" => h / 2.,
        "bottom" => h,
        _ => length(y, h)?,
    };
    let mut t = Transform::from_translate(ox, oy);
    for _ in 0..32 {
        let (name, rest) = tail.split_once('(')?;
        let (args, rest) = rest.split_once(')')?;
        if args.split(',').any(|s| s.trim().is_empty()) {
            return None;
        }
        let args = args
            .split([',', ' ', '\t', '\n', '\r'])
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        t = t.pre_concat(operation(name.trim(), &args, w, h)?);
        tail = rest.trim_start();
        if tail.is_empty() {
            t = t.pre_translate(-ox, -oy);
            if [t.sx, t.sy, t.kx, t.ky]
                .iter()
                .all(|v| v.is_finite() && v.abs() <= 32.)
                && t.tx.abs() <= 65536.
                && t.ty.abs() <= 65536.
                && (t.sx * t.sy - t.kx * t.ky).abs() >= 0.0001
            {
                return Some(t);
            }
            break;
        }
    }
    None
}

#[derive(Clone)]
pub(super) struct Painted {
    pub matrix: Transform,
    pub image: Option<Arc<RenderImage>>,
}

pub(super) fn map(t: Transform, x: f32, y: f32) -> (f32, f32) {
    (t.sx * x + t.kx * y + t.tx, t.ky * x + t.sy * y + t.ty)
}

pub(super) fn bounds(t: Transform, w: f32, h: f32) -> (f32, f32, f32, f32) {
    let (x, y) = (t.sx * w, t.ky * w);
    let (u, v) = (t.kx * h, t.sy * h);
    (
        t.tx + x.min(0.) + u.min(0.),
        t.ty + y.min(0.) + v.min(0.),
        x.abs() + u.abs(),
        y.abs() + v.abs(),
    )
}

impl Painted {
    pub fn local(&self, pos: Point<Pixels>, x: f32, y: f32) -> Point<Pixels> {
        let (dx, dy) = map(
            self.matrix.invert().unwrap(),
            f32::from(pos.x) - x,
            f32::from(pos.y) - y,
        );
        point(px(x + dx), px(y + dy))
    }

    // GPUI image sprites are axis aligned. Resample once per cached layout,
    // using premultiplied alpha to keep transparent edges free of halos.
    pub fn raster(
        &mut self,
        image: &RenderImage,
        w: f32,
        h: f32,
        budget: &mut usize,
    ) -> Option<()> {
        let (x, y, width, height) = bounds(self.matrix, w, h);
        let (ow, oh) = (width.ceil() as u32, height.ceil() as u32);
        *budget = budget.checked_sub((ow as usize).checked_mul(oh as usize)?)?;
        let mut dest = Pixmap::new(ow, oh)?;
        let size = image.size(0);
        let (sw, sh) = (size.width.0 as u32, size.height.0 as u32);
        let mut data = image.as_bytes(0)?.to_vec();
        for p in data.chunks_exact_mut(4) {
            let a = p[3] as u16;
            for v in &mut p[..3] {
                *v = ((*v as u16 * a + 127) / 255) as u8;
            }
        }
        let src = PixmapRef::from_bytes(&data, sw, sh)?;
        let t = self
            .matrix
            .pre_scale(w / sw as f32, h / sh as f32)
            .post_translate(-x, -y)
            .post_scale(ow as f32 / width, oh as f32 / height);
        let paint = PixmapPaint {
            quality: FilterQuality::Bilinear,
            ..Default::default()
        };
        dest.draw_pixmap(0, 0, src, &paint, t, None);
        let mut data = dest.take();
        for p in data.chunks_exact_mut(4) {
            let a = p[3] as u16;
            if a > 0 {
                for v in &mut p[..3] {
                    *v = ((*v as u16 * 255 + a / 2) / a).min(255) as u8;
                }
            }
        }
        let frame = image::Frame::new(image::RgbaImage::from_raw(ow, oh, data)?);
        self.image = Some(Arc::new(RenderImage::new(vec![frame])));
        Some(())
    }
}

impl Painted {
    pub fn highlight(
        &self,
        position: Point<Pixels>,
        left: Pixels,
        right: Pixels,
        height: f32,
        color: u32,
        window: &mut gpui::Window,
    ) {
        let mut path = gpui::PathBuilder::fill();
        let corner = |x: Pixels, y| {
            let (u, v) = map(self.matrix, f32::from(x), y);
            position + point(px(u), px(v))
        };
        path.move_to(corner(left, 0.));
        path.line_to(corner(right, 0.));
        path.line_to(corner(right, height));
        path.line_to(corner(left, height));
        path.close();
        if let Ok(path) = path.build() {
            window.paint_path(path, gpui::rgb(color));
        }
    }

    pub fn paint_line(
        &self,
        position: Point<Pixels>,
        line: &gpui::ShapedLine,
        height: f32,
        color: impl Fn(usize) -> gpui::Hsla,
        window: &mut gpui::Window,
    ) {
        let t = self.matrix;
        let baseline = (px(height) + line.ascent - line.descent) / 2.;
        for run in &line.runs {
            for glyph in &run.glyphs {
                let (x, y) = map(
                    t,
                    f32::from(glyph.position.x),
                    f32::from(baseline + glyph.position.y),
                );
                let origin = position + point(px(x), px(y));
                if glyph.is_emoji {
                    let _ = window.paint_emoji(origin, run.font_id, glyph.id, line.font_size);
                } else {
                    let _ = window.paint_transformed_glyph(
                        origin,
                        run.font_id,
                        glyph.id,
                        line.font_size,
                        color(glyph.index),
                        [[t.sx, t.kx], [t.ky, t.sy]],
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn css_order_origin_units_and_invalid_matrices() {
        let eval = |s: &str, origin: &str| {
            parse(
                &BTreeMap::from([
                    ("transform".into(), s.into()),
                    ("transform-origin".into(), origin.into()),
                ]),
                200.,
                100.,
            )
        };
        let t = eval("translate(10%, 4px) rotate(.25turn) scale(2,1)", "top left").unwrap();
        let (x, y) = map(t, 3., 5.);
        assert!((x - 15.).abs() < 0.001 && (y - 10.).abs() < 0.001);
        let t = eval("scale(-1)", "center").unwrap();
        assert_eq!(map(t, 0., 0.), (200., 100.));
        let t = eval("skewx(45deg)", "left top").unwrap();
        assert!((map(t, 1., 2.).0 - 3.).abs() < 0.001);
        assert_eq!(
            map(eval("matrix(1,0,0,1,6,9)", "bottom right").unwrap(), 1., 1.),
            (7., 10.)
        );
        for bad in [
            "scale(0)",
            "scale(NaN)",
            "rotate(2px)",
            "perspective(5px)",
            "skew(90deg)",
            "translate(0) junk",
            "matrix(1,1,1,1,0,0)",
        ] {
            assert!(eval(bad, "center").is_none(), "{bad}");
        }
    }

    #[test]
    fn transformed_image_mirrors_pixels_and_obeys_budget() {
        let frame = image::RgbaImage::from_raw(2, 1, vec![1, 2, 3, 255, 4, 5, 6, 255]).unwrap();
        let image = RenderImage::new(vec![image::Frame::new(frame)]);
        let mut t = Painted {
            matrix: Transform::from_scale(-1., 1.),
            image: None,
        };
        assert!(t.raster(&image, 2., 1., &mut 1).is_none());
        t.raster(&image, 2., 1., &mut 2).unwrap();
        assert_eq!(
            t.image.unwrap().as_bytes(0).unwrap(),
            &[4, 5, 6, 255, 1, 2, 3, 255]
        );
    }
}
