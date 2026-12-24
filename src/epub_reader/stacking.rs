//! Fixed-layout stacking contexts and per-pixel visibility of crossing planes.
use super::{
    book::{Block, Chapter},
    pagination::{Page, PageItem},
    projection::{self, Matrix, Plane},
    transform::Painted,
};
use gpui::{Hsla, Pixels, Point, RenderImage, Window};
use std::{cmp::Ordering, collections::BTreeMap, sync::Arc};

type Css = BTreeMap<String, String>;
fn opacity(css: &Css) -> f32 {
    css.get("opacity")
        .and_then(|v| {
            let n = if let Some(value) = v.strip_suffix('%') {
                value.parse::<f32>().ok()? / 100.
            } else {
                v.parse().ok()?
            };
            n.is_finite().then_some(n.clamp(0., 1.))
        })
        .unwrap_or(1.)
}

pub(super) fn preserves_depth(css: &Css) -> bool {
    projection::prop(css, "transform-style") == Some("preserve-3d")
        && opacity(css) == 1.
        && projection::prop(css, "isolation") != Some("isolate")
        && !matches!(
            projection::prop(css, "overflow"),
            Some("hidden" | "scroll" | "auto")
        )
}

#[derive(Clone, Debug)]
struct Step {
    id: usize,
    z: i32,
    depth: [f32; 3],
    opacity: f32,
}
impl Step {
    fn at(&self, x: f32, y: f32) -> f32 {
        self.depth[0] * x + self.depth[1] * y + self.depth[2]
    }
}
#[derive(Clone, Debug, Default)]
pub(super) struct Layer {
    path: Vec<Step>,
    context: bool,
    pub preserve: bool,
    extends_depth: bool,
    pub hidden: bool,
    pass_through: bool,
}

impl Layer {
    pub fn new(id: usize, css: &Css, parent: Option<&Self>, matrix: Matrix) -> Self {
        let z = css.get("z-index").and_then(|v| v.parse::<i32>().ok());
        let alpha = opacity(css);
        let preserve = preserves_depth(css);
        let isolated = projection::prop(css, "isolation") == Some("isolate");
        let context = preserve
            || z.is_some()
            || alpha < 1.
            || isolated
            || ["transform", "perspective"]
                .iter()
                .any(|k| projection::prop(css, k).is_some_and(|v| v != "none"));
        let mut path = parent.map_or_else(Vec::new, |p| p.path.clone());
        // A positioned z-index:auto wrapper does not trap its descendants.
        // Nested preserve-3d containers share the outer depth space.
        // A flat container instead composites its descendants as a unit.
        let in_depth = parent.is_some_and(|p| p.preserve);
        if parent.is_some_and(|p| !p.context || p.extends_depth) {
            path.pop();
        }
        let depth = if in_depth {
            matrix.depth().unwrap_or_default()
        } else {
            [0.; 3]
        };
        path.push(Step {
            id,
            z: z.unwrap_or(0),
            depth,
            opacity: alpha,
        });
        let hidden = alpha == 0.
            || parent.is_some_and(|p| p.hidden)
            || (projection::prop(css, "backface-visibility") == Some("hidden")
                && matrix
                    .project(0., 0., 1.)
                    .is_some_and(|(_, _, _, p)| p.reflected()));
        let pass_through = css
            .get("pointer-events")
            .map_or_else(|| parent.is_some_and(|p| p.pass_through), |v| v == "none");
        Self {
            path,
            context,
            preserve,
            extends_depth: in_depth && preserve,
            hidden,
            pass_through,
        }
    }
    fn common(&self, other: &Self) -> usize {
        self.path
            .iter()
            .zip(&other.path)
            .take_while(|(a, b)| a.id == b.id)
            .count()
    }
    pub fn compare(&self, other: &Self, x: f32, y: f32) -> Ordering {
        let n = self.common(other);
        match (self.path.get(n), other.path.get(n)) {
            (Some(a), Some(b)) => a
                .at(x, y)
                .partial_cmp(&b.at(x, y))
                .unwrap_or(Ordering::Equal)
                .then(a.z.cmp(&b.z))
                .then(a.id.cmp(&b.id)),
            (None, Some(b)) => {
                if b.at(x, y) < 0. || (b.at(x, y) == 0. && b.z < 0) {
                    Ordering::Greater
                } else {
                    Ordering::Less
                }
            }
            (Some(a), None) => {
                if a.at(x, y) < 0. || (a.at(x, y) == 0. && a.z < 0) {
                    Ordering::Less
                } else {
                    Ordering::Greater
                }
            }
            _ => Ordering::Equal,
        }
    }
}

#[derive(Clone)]
pub(super) struct Scene {
    layers: Arc<[Layer]>,
    owners: Arc<[usize]>,
    pub left: f32,
    pub top: f32,
    scale: f32,
    reference: (f32, f32),
    pub image: Option<Arc<RenderImage>>,
    pub offset: (f32, f32),
}
impl Scene {
    pub fn new(
        layers: Vec<Layer>,
        owners: Vec<usize>,
        left: f32,
        top: f32,
        scale: f32,
        reference: (f32, f32),
    ) -> Self {
        Self {
            layers: layers.into(),
            owners: owners.into(),
            left,
            top,
            scale,
            reference,
            image: None,
            offset: (0., 0.),
        }
    }
    pub fn needs_composition(&self, page: &Page) -> bool {
        let mut extents = vec![
            (
                f32::INFINITY,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::NEG_INFINITY
            );
            self.layers.len()
        ];
        for (i, item) in page.items.iter().enumerate() {
            let (x, y, w, h) = page.item_bounds(item);
            let e = &mut extents[self.owners[i]];
            *e = (e.0.min(x), e.1.min(y), e.2.max(x + w), e.3.max(y + h));
        }
        for (i, a) in self.layers.iter().enumerate() {
            if a.path.iter().any(|p| p.opacity < 1.) {
                return true;
            }
            let (l, t, r, b) = extents[i];
            for (j, other) in self.layers[..i].iter().enumerate() {
                let (u, v, w, h) = extents[j];
                let (x, y, right, bottom) = (l.max(u), t.max(v), r.min(w), b.min(h));
                if x >= right || y >= bottom {
                    continue;
                }
                // Depth differences are linear, so corners bound the order
                // everywhere inside the overlap, even under perspective.
                if [(x, y), (right, y), (x, bottom), (right, bottom)]
                    .iter()
                    .any(|&(x, y)| {
                        a.compare(
                            other,
                            (x - self.left) / self.scale,
                            (y - self.top) / self.scale,
                        ) != a.compare(other, self.reference.0, self.reference.1)
                    })
                {
                    return true;
                }
            }
        }
        false
    }
}

type Pixel = [f32; 4];
enum Source {
    Bitmap(Arc<RenderImage>),
    Rule(f32, f32, f32, f32, Option<Plane>, Pixel),
}
impl Source {
    fn sample(&self, x: f32, y: f32, bounds: (f32, f32, f32, f32)) -> Option<Pixel> {
        match self {
            Self::Bitmap(image) => {
                let (l, t, w, h) = bounds;
                let size = image.size(0);
                let (sw, sh) = (size.width.0 as usize, size.height.0 as usize);
                let u = ((x - l) / w * sw as f32) as usize;
                let v = ((y - t) / h * sh as f32) as usize;
                if u >= sw || v >= sh {
                    return None;
                }
                let i = 4 * (v * sw + u);
                let bytes = image.as_bytes(0)?.get(i..i + 4)?;
                let alpha = bytes[3] as f32 / 255.;
                (alpha > 0.).then(|| {
                    [
                        bytes[0] as f32 * alpha,
                        bytes[1] as f32 * alpha,
                        bytes[2] as f32 * alpha,
                        alpha,
                    ]
                })
            }
            Self::Rule(l, t, w, h, inverse, color) => {
                let (u, v) = inverse.map_or((x - l, y - t), |p| p.map(x - l, y - t));
                (u >= 0. && v >= 0. && u < *w && v < *h).then_some(*color)
            }
        }
    }
}

impl Scene {
    // Inputs are premultiplied. Apply opacity once to the combined
    // descendants of each stacking context, including overlapping children.
    fn blend(&self, mut samples: &[(usize, Pixel)], level: usize) -> Pixel {
        let mut out = [0.; 4];
        while let Some(&(owner, mut src)) = samples.first() {
            if let Some(step) = self.layers[owner].path.get(level) {
                let n = samples
                    .iter()
                    .take_while(|(i, _)| {
                        self.layers[*i]
                            .path
                            .get(level)
                            .is_some_and(|s| s.id == step.id)
                    })
                    .count();
                if n == 1 {
                    for part in &self.layers[owner].path[level..] {
                        src = src.map(|v| v * part.opacity);
                    }
                } else {
                    src = self
                        .blend(&samples[..n], level + 1)
                        .map(|v| v * step.opacity);
                }
                samples = &samples[n..];
            } else {
                samples = &samples[1..];
            }
            out = std::array::from_fn(|i| src[i] + out[i] * (1. - src[3]));
        }
        out
    }
    pub fn compose(
        &mut self,
        page: &Page,
        chapter: &Chapter,
        color: Hsla,
        link: Hsla,
        window: &Window,
        budget: &mut usize,
    ) -> Option<()> {
        let mut sources = Vec::new();
        let (mut left, mut top, mut right, mut bottom) = (
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        );
        let mut remaining = 16_777_216usize;
        for (i, item) in page.items.iter().enumerate() {
            let bounds = page.item_bounds(item);
            let (l, t, w, h) = bounds;
            if w <= 0. || h <= 0. {
                continue;
            }
            remaining = remaining
                .checked_sub(((w.ceil() as usize) + 1).checked_mul(h.ceil() as usize + 1)?)?;
            let source = match item {
                PageItem::Image { block, asset, .. } => {
                    let Some(image) = page
                        .transforms
                        .get(&(*block, 0))
                        .and_then(|t| t.image.clone())
                        .or_else(|| asset.as_ref().map(|a| a.image.clone()))
                    else {
                        return Some(());
                    };
                    Source::Bitmap(image)
                }
                PageItem::Text {
                    block,
                    range,
                    line,
                    height,
                    math_image,
                    ..
                } => {
                    let transform = page.transforms.get(&(*block, range.start));
                    if let Some(image) = transform
                        .and_then(|t| t.image.clone())
                        .or_else(|| math_image.clone())
                    {
                        Source::Bitmap(image)
                    } else {
                        let Block::Text { spans, .. } = &chapter.blocks[*block] else {
                            return None;
                        };
                        let mut painted = Painted {
                            plane: transform.map_or(Matrix::ID.project(0., 0., 1.)?.3, |t| t.plane),
                            image: None,
                        };
                        painted.raster_line(
                            line,
                            *height,
                            |offset| {
                                let pos = range.start + offset;
                                if spans
                                    .get(spans.partition_point(|s| s.range.end <= pos))
                                    .is_some_and(|s| s.style.link.is_some())
                                {
                                    link
                                } else {
                                    color
                                }
                            },
                            window,
                            budget,
                        )?;
                        Source::Bitmap(painted.image?)
                    }
                }
                PageItem::Rule {
                    ink,
                    x,
                    y,
                    width,
                    height,
                    plane,
                    ..
                } => {
                    let c = ink.unwrap_or(color).to_rgb();
                    Source::Rule(
                        *x,
                        *y,
                        *width,
                        *height,
                        plane.map(Plane::inverse),
                        [c.b * 255. * c.a, c.g * 255. * c.a, c.r * 255. * c.a, c.a],
                    )
                }
            };
            left = left.min(l.floor());
            top = top.min(t.floor());
            right = right.max((l + w).ceil());
            bottom = bottom.max((t + h).ceil());
            sources.push((self.owners[i], bounds, source));
        }
        if sources.is_empty() {
            return Some(());
        }
        let (width, height) = ((right - left) as usize, (bottom - top) as usize);
        let area = width.checked_mul(height)?;
        if area > 4_194_304 || width.max(height) > 8192 || sources.len() > 4096 {
            return None;
        }
        let mut bytes = vec![0u8; 4 * area];
        // Keep just one scanline of fragments, independent of the page height.
        let opaque_groups = self
            .layers
            .iter()
            .all(|l| l.path.iter().all(|s| s.opacity == 1.));
        let mut row = vec![Vec::new(); width];
        for j in 0..height {
            let y = top + j as f32 + 0.5;
            let mut work = 262144usize;
            for (owner, bounds, source) in &sources {
                let (l, t, w, h) = *bounds;
                if y < t || y >= t + h {
                    continue;
                }
                let start = (l - left).floor() as usize;
                let end = (((l + w - left + 0.5).floor() as usize).min(width)).max(start);
                work = work.checked_sub(end - start)?;
                for (k, pixel) in row.get_mut(start..end)?.iter_mut().enumerate() {
                    let x = left + (k + start) as f32 + 0.5;
                    if x >= l
                        && x < l + w
                        && let Some(c) = source.sample(x, y, *bounds)
                    {
                        pixel.push((*owner, c));
                    }
                }
            }
            for (k, pixel) in row.iter_mut().enumerate() {
                if pixel.is_empty() {
                    continue;
                }
                let x = left + k as f32 + 0.5;
                pixel.sort_by(|(a, _), (b, _)| {
                    self.layers[*a].compare(
                        &self.layers[*b],
                        (x - self.left) / self.scale,
                        (y - self.top) / self.scale,
                    )
                });
                let c = if opaque_groups && pixel.last()?.1[3] == 1. {
                    pixel.last()?.1
                } else {
                    self.blend(pixel, 0)
                };
                let idx = 4 * (j * width + k);
                for n in 0..3 {
                    bytes[idx + n] = (c[n] / c[3]).round() as u8;
                }
                bytes[idx + 3] = (255. * c[3]).round() as u8;
                pixel.clear();
            }
        }
        let frame = image::Frame::new(image::RgbaImage::from_raw(
            width as u32,
            height as u32,
            bytes,
        )?);
        self.offset = (left - self.left, top - self.top);
        self.image = Some(Arc::new(RenderImage::new(vec![frame])));
        Some(())
    }
}

impl Page {
    pub fn ignores_pointer(&self, block: usize) -> bool {
        self.scene
            .as_ref()
            .is_some_and(|s| s.layers[block].pass_through)
    }
    pub fn front_at(&self, pos: Point<Pixels>) -> Option<usize> {
        let scene = self.scene.as_ref()?;
        let u = (f32::from(pos.x) - scene.left) / scene.scale;
        let v = (f32::from(pos.y) - scene.top) / scene.scale;
        self.items
            .iter()
            .filter_map(|item| {
                let (block, start, x, y, w, h) = match item {
                    PageItem::Text {
                        block,
                        range,
                        x,
                        y,
                        height,
                        line,
                        ..
                    } => (*block, range.start, *x, *y, f32::from(line.width), *height),
                    PageItem::Image {
                        block,
                        x,
                        y,
                        width,
                        height,
                        ..
                    } => (*block, 0, *x, *y, *width, *height),
                    PageItem::Rule { .. } => return None,
                };
                let local = self
                    .transforms
                    .get(&(block, start))
                    .map_or(pos, |t| t.local(pos, x, y));
                let (dx, dy) = (f32::from(local.x) - x, f32::from(local.y) - y);
                (!self.ignores_pointer(block) && dx >= 0. && dy >= 0. && dx < w && dy < h)
                    .then_some(block)
            })
            .max_by(|a, b| scene.layers[*a].compare(&scene.layers[*b], u, v))
    }
}
