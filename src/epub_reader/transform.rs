//! Draw projected fixed-layout content. Affine text stays on GPUI's GPU
//! path. Perspective glyph masks and images are inverse sampled once per
//! cached page, with the same plane used for links and selection.
use super::projection::Plane;
use gpui::{Pixels, Point, RenderImage, point, px};
use std::sync::Arc;

#[derive(Clone)]
pub(super) struct Painted {
    pub plane: Plane,
    pub image: Option<Arc<RenderImage>>,
}

impl Painted {
    pub fn local(&self, pos: Point<Pixels>, x: f32, y: f32) -> Point<Pixels> {
        let (dx, dy) = self
            .plane
            .inverse()
            .map(f32::from(pos.x) - x, f32::from(pos.y) - y);
        point(px(x + dx), px(y + dy))
    }
    pub fn raster(
        &mut self,
        image: &RenderImage,
        w: f32,
        h: f32,
        budget: &mut usize,
    ) -> Option<()> {
        let size = image.size(0);
        self.warp(
            image.as_bytes(0)?,
            size.width.0 as usize,
            size.height.0 as usize,
            w,
            h,
            budget,
        )
    }
    pub fn raster_line(
        &mut self,
        line: &gpui::ShapedLine,
        height: f32,
        ink: impl Fn(usize) -> gpui::Hsla,
        window: &gpui::Window,
        budget: &mut usize,
    ) -> Option<()> {
        let width = f32::from(line.width);
        if width <= 0. {
            return Some(());
        }
        let scale = 2.;
        let (sw, sh) = (
            (width * scale).ceil() as usize,
            (height * scale).ceil() as usize,
        );
        if sw.checked_mul(sh)? > 4_194_304 {
            return None;
        }
        let mut data = vec![0u8; sw * sh * 4];
        let baseline = (height + f32::from(line.ascent - line.descent)) / 2.;
        for run in &line.runs {
            for g in &run.glyphs {
                let (bounds, bytes) = window
                    .glyph_bitmap(run.font_id, g, line.font_size, scale)
                    .ok()?;
                if bytes.is_empty() {
                    continue;
                }
                let (w, h) = (bounds.size.width.0 as usize, bounds.size.height.0 as usize);
                let x = (f32::from(g.position.x) * scale).round() as i32 + bounds.origin.x.0;
                let y = ((baseline + f32::from(g.position.y)) * scale).round() as i32
                    + bounds.origin.y.0;
                let color = ink(g.index).to_rgb();
                let rgb = [color.b, color.g, color.r].map(|c| (c * 255.) as u8);
                for j in 0..h {
                    let v = (y + j as i32) as usize;
                    if v >= sh {
                        continue;
                    }
                    for i in 0..w {
                        let u = (x + i as i32) as usize;
                        if u >= sw {
                            continue;
                        }
                        let idx = j * w + i;
                        let dest = &mut data[(v * sw + u) * 4..][..4];
                        if g.is_emoji {
                            let bgra = bytes.get(idx * 4..idx * 4 + 4)?;
                            if bgra[3] > 0 {
                                dest.copy_from_slice(bgra);
                            }
                        } else if *bytes.get(idx)? > dest[3] {
                            dest[..3].copy_from_slice(&rgb);
                            dest[3] = bytes[idx];
                        }
                    }
                }
            }
        }
        self.warp(&data, sw, sh, width, height, budget)
    }
    fn warp(
        &mut self,
        src: &[u8],
        sw: usize,
        sh: usize,
        w: f32,
        h: f32,
        budget: &mut usize,
    ) -> Option<()> {
        let (x, y, width, height) = self.plane.bounds(w, h);
        let (ow, oh) = (width.ceil() as usize, height.ceil() as usize);
        if ow == 0 || oh == 0 || sw == 0 || sh == 0 {
            return None;
        }
        *budget = budget.checked_sub(ow.checked_mul(oh)?)?;
        let inverse = self.plane.inverse();
        let mut out = vec![0; ow * oh * 4];
        for (i, pixel) in out.chunks_exact_mut(4).enumerate() {
            let (u, v) = inverse.map(
                x + (0.5 + (i % ow) as f32) * width / ow as f32,
                y + (0.5 + (i / ow) as f32) * height / oh as f32,
            );
            if !(0.0..w).contains(&u) || !(0.0..h).contains(&v) {
                continue;
            }
            let u = (u / w * sw as f32 - 0.5).clamp(0., (sw - 1) as f32);
            let v = (v / h * sh as f32 - 0.5).clamp(0., (sh - 1) as f32);
            let (a, b) = (u as usize, v as usize);
            let (dx, dy) = (u.fract(), v.fract());
            let mut sum = [0.; 4];
            for (col, wx) in [(a, 1. - dx), ((a + 1).min(sw - 1), dx)] {
                for (row, wy) in [(b, 1. - dy), ((b + 1).min(sh - 1), dy)] {
                    let p = &src[(row * sw + col) * 4..];
                    let alpha = wx * wy * p[3] as f32;
                    for k in 0..3 {
                        sum[k] += p[k] as f32 * alpha;
                    }
                    sum[3] += alpha;
                }
            }
            if sum[3] > 0. {
                for k in 0..3 {
                    pixel[k] = (sum[k] / sum[3]).round() as u8;
                }
                pixel[3] = sum[3].round() as u8;
            }
        }
        let frame = image::Frame::new(image::RgbaImage::from_raw(ow as u32, oh as u32, out)?);
        self.image = Some(Arc::new(RenderImage::new(vec![frame])));
        Some(())
    }
}
impl Plane {
    pub fn paint_rect(
        &self,
        position: Point<Pixels>,
        left: Pixels,
        right: Pixels,
        height: f32,
        color: gpui::Hsla,
        window: &mut gpui::Window,
    ) {
        let mut path = gpui::PathBuilder::fill();
        let corner = |x: Pixels, y| {
            let (u, v) = self.map(f32::from(x), y);
            position + point(px(u), px(v))
        };
        path.move_to(corner(left, 0.));
        path.line_to(corner(right, 0.));
        path.line_to(corner(right, height));
        path.line_to(corner(left, height));
        path.close();
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    }
}
impl Painted {
    pub fn paint_line(
        &self,
        position: Point<Pixels>,
        line: &gpui::ShapedLine,
        height: f32,
        color: impl Fn(usize) -> gpui::Hsla,
        window: &mut gpui::Window,
    ) {
        let t = self.plane.t;
        let baseline = (px(height) + line.ascent - line.descent) / 2.;
        for run in &line.runs {
            for glyph in &run.glyphs {
                let (x, y) = self.plane.map(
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
    use super::super::projection::parse;
    use super::*;
    use std::collections::BTreeMap;
    fn map(t: super::super::projection::Matrix, x: f32, y: f32) -> (f32, f32) {
        let (u, v, ..) = t.project(x, y, 1.).unwrap();
        (u, v)
    }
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
            "perspective(-5px)",
            "skew(90deg)",
            "translate(0) junk",
            "matrix(1,1,1,1,0,0)",
        ] {
            assert!(
                eval(bad, "center")
                    .and_then(|t| t.project(0., 0., 1.))
                    .is_none(),
                "{bad}"
            );
        }
    }

    #[test]
    fn transformed_image_mirrors_pixels_and_obeys_budget() {
        let frame = image::RgbaImage::from_raw(2, 1, vec![1, 2, 3, 255, 4, 5, 6, 255]).unwrap();
        let image = RenderImage::new(vec![image::Frame::new(frame)]);
        let mut t = Painted {
            plane: parse(
                &BTreeMap::from([("transform".into(), "scalex(-1)".into())]),
                2.,
                1.,
            )
            .unwrap()
            .project(0., 0., 1.)
            .unwrap()
            .3,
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
