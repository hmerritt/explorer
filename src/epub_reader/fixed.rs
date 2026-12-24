//! A fixed page is used only when every block fits its declared viewport.
//! Incomplete positioning falls back to the regular accessible text flow.
use super::projection::{self, Matrix};
use super::{
    book::{Block, Chapter, ContentPoint},
    pagination::{ImageSlot, Page, PageGeometry, PageItem, layout_page_with_preferences},
    state::Preferences,
};
use super::{
    stacking::{Layer, Scene},
    transform,
};
use gpui::{Hsla, Window};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug)]
pub(super) struct FixedPage {
    width: f32,
    height: f32,
    boxes: HashMap<usize, Placement>,
    frames: Vec<(usize, Placement)>,
    layers: Vec<Layer>,
    invalid: bool,
}

#[derive(Clone, Copy, Debug)]
struct Placement {
    width: f32,
    height: f32,
    font: f32,
    transform: Matrix,
    children: Matrix,
    layer: usize,
}

fn pixels(s: &str) -> Option<f32> {
    let n: f32 = s.trim().trim_end_matches("px").parse().ok()?;
    (0.0..=32768.0).contains(&n).then_some(n)
}

impl FixedPage {
    pub(super) fn parse(content: &str) -> Option<Self> {
        let mut width = None;
        let mut height = None;
        for part in content.split([',', ';']) {
            let Some((key, value)) = part.split_once('=') else {
                continue;
            };
            match key.trim() {
                "width" => width = pixels(value),
                "height" => height = pixels(value),
                _ => {}
            }
        }
        Some(Self {
            width: width.filter(|v| *v > 0.)?,
            height: height.filter(|v| *v > 0.)?,
            boxes: HashMap::new(),
            frames: vec![],
            layers: vec![],
            invalid: false,
        })
    }

    pub(super) fn place(&mut self, depth: usize, block: usize, css: &BTreeMap<String, String>) {
        while self.frames.last().is_some_and(|(level, _)| *level >= depth) {
            self.frames.pop();
        }
        if self.invalid || block >= 256 {
            return;
        }
        let absolute = css.get("position").is_some_and(|v| v == "absolute");
        if !absolute
            && ![
                "transform",
                "perspective",
                "transform-style",
                "isolation",
                "opacity",
                "z-index",
                "pointer-events",
            ]
            .iter()
            .any(|name| projection::prop(css, name).is_some())
        {
            return;
        }
        let parent = self.frames.last().map(|(_, p)| *p);
        if self.layers.len() >= 1024 {
            self.invalid = true;
            return;
        }
        if let Some(area) = self.resolve(css, parent) {
            let layer = Layer::new(
                area.layer,
                css,
                parent.map(|p| &self.layers[p.layer]),
                area.transform,
            );
            self.layers.push(layer);
            self.frames.push((depth, area));
            if absolute || parent.is_some() {
                self.boxes.insert(block, area);
            }
        } else {
            self.invalid = true;
        }
    }

    fn resolve(
        &self,
        css: &BTreeMap<String, String>,
        parent: Option<Placement>,
    ) -> Option<Placement> {
        let axis = |start: &str, end: &str, length: &str, full: f32| -> Option<(f32, f32)> {
            let value = |key: &str, default: f32| {
                css.get(key).map_or(Some(default), |s| {
                    if let Some(p) = s.strip_suffix('%') {
                        Some(pixels(p)? * full / 100.)
                    } else {
                        pixels(s)
                    }
                })
            };
            let inset = value(end, 0.)?;
            let mut pos = value(start, 0.)?;
            let len = value(length, full - pos - inset)?;
            if !css.contains_key(start) && css.contains_key(end) {
                pos = full - inset - len;
            }
            (pos >= 0.).then_some((pos, len))
        };
        let (x, width) = axis(
            "left",
            "right",
            "width",
            parent.map_or(self.width, |a| a.width),
        )?;
        let (y, height) = axis(
            "top",
            "bottom",
            "height",
            parent.map_or(self.height, |a| a.height),
        )?;
        let font = css
            .get("font-size")
            .map_or(Some(parent.map_or(16., |a| a.font)), |s| pixels(s))?;
        if width <= 0. || height <= 0. || width > 32768. || height > 32768. {
            return None;
        }
        let local = Matrix::shift(x, y, 0.) * projection::parse(css, width, height)?;
        let mut transform = parent.map_or(Matrix::ID, |p| p.children) * local;
        if super::stacking::preserves_depth(css)
            && parent.is_some_and(|p| !self.layers[p.layer].preserve)
        {
            transform = transform.with_local_depth(local);
        }
        let children = transform * projection::children(css, width, height)?;
        Some(Placement {
            width,
            height,
            font,
            transform,
            children,
            layer: self.layers.len(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn layout(
        &self,
        chapter: &Chapter,
        geometry: PageGeometry,
        family: &str,
        color: Hsla,
        link: Hsla,
        images: &HashMap<usize, ImageSlot>,
        prefs: &Preferences,
        window: &mut Window,
    ) -> Option<Page> {
        let count = chapter.blocks.len();
        if self.invalid || count == 0 || count > 256 {
            return None;
        }
        let scale = (geometry.width / self.width).min(geometry.height / self.height);
        let left = (geometry.width - self.width * scale) / 2.;
        let top = (geometry.height - self.height * scale) / 2.;
        let mut page = Page {
            start: ContentPoint::default(),
            end: ContentPoint {
                block: count,
                offset: 0,
            },
            items: vec![],
            pending_images: vec![],
            transforms: HashMap::new(),
            scene: None,
        };
        let mut raster_budget = 4_194_304;
        let mut order = Vec::new();
        for (i, block) in chapter.blocks.iter().enumerate() {
            let area = match self.boxes.get(&i) {
                Some(area) => *area,
                None if count == 1 && matches!(block, Block::Image { .. }) => Placement {
                    width: self.width,
                    height: self.height,
                    font: 0.,
                    transform: Matrix::ID,
                    children: Matrix::ID,
                    layer: usize::MAX,
                },
                None => return None,
            };
            let layer = self.layers.get(area.layer).cloned().unwrap_or_default();
            if !layer.hidden {
                order.push((layer, i, area));
            }
        }
        order.sort_by(|a, b| a.0.compare(&b.0, self.width / 2., self.height / 2.));
        let mut owners = Vec::new();
        let mut layers = vec![Layer::default(); count];
        for (layer, i, area) in order {
            layers[i] = layer;
            let block = &chapter.blocks[i];
            let start = page.items.len();
            let t = area.transform;
            let (u, v, _, plane) = t.project(0., 0., scale)?;
            let (dx, dy) = (left + u, top + v);
            let width = area.width * scale;
            let height = area.height * scale;
            match block {
                Block::Image { .. } => {
                    let slot = images.get(&i);
                    if slot.is_none_or(|slot| !slot.failed && slot.asset.is_none()) {
                        page.pending_images.push(i);
                    }
                    if !plane.visible(width, height) {
                        return None;
                    }
                    let mut painted = transform::Painted { plane, image: None };
                    if !plane.identity()
                        && let Some(asset) = slot.and_then(|s| s.asset.as_ref())
                    {
                        painted.raster(&asset.image, width, height, &mut raster_budget)?;
                    }
                    if !plane.identity() {
                        page.transforms.insert((i, 0), painted);
                    }
                    page.items.push(PageItem::Image {
                        block: i,
                        asset: slot.and_then(|s| s.asset.clone()),
                        x: dx,
                        y: dy,
                        width,
                        height,
                    });
                }
                Block::Text { kind, text, spans }
                    if kind.table_row.is_none() && text.len() < 65536 =>
                {
                    let size = area.font * scale;
                    if !(8.0..=128.).contains(&size) || width < size || height < size {
                        return None;
                    }
                    let mut block = block.clone();
                    // The viewport already scaled this block's declared size.
                    if let Block::Text { kind, .. } = &mut block {
                        kind.font_scale = Some(1000);
                    }
                    let line = Chapter {
                        blocks: vec![block],
                        ..Default::default()
                    };
                    let mut positioned = layout_page_with_preferences(
                        &line,
                        ContentPoint::default(),
                        PageGeometry {
                            width,
                            height,
                            margin_x: 0.,
                            margin_y: 0.,
                        },
                        family,
                        size,
                        color,
                        link,
                        images,
                        prefs,
                        window,
                    )
                    .ok()?;
                    if positioned.end.block == 0 {
                        return None;
                    }
                    for item in &mut positioned.items {
                        if let PageItem::Text {
                            block,
                            x,
                            y,
                            line,
                            range,
                            height: h,
                            math_image,
                            ..
                        } = item
                        {
                            if *y + *h > height + 0.5 || *x + f32::from(line.width) > width + 0.5 {
                                return None;
                            }
                            *block = i;
                            let (u, v, _, plane) = t.project(*x, *y, scale)?;
                            if !plane.visible(f32::from(line.width), *h) {
                                return None;
                            }
                            *x = left + u;
                            *y = top + v;
                            if !plane.identity() {
                                let mut painted = transform::Painted { plane, image: None };
                                if let Some(image) = math_image {
                                    painted.raster(
                                        image,
                                        f32::from(line.width),
                                        *h,
                                        &mut raster_budget,
                                    )?;
                                } else if !plane.affine() {
                                    painted.raster_line(
                                        line,
                                        *h,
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
                                        &mut raster_budget,
                                    )?;
                                }
                                page.transforms.insert((i, range.start), painted);
                            }
                        } else if let PageItem::Rule {
                            x,
                            y,
                            width,
                            height,
                            plane,
                            ..
                        } = item
                        {
                            let (u, v, _, p) = t.project(*x, *y, scale)?;
                            if !p.visible(*width, *height) {
                                return None;
                            }
                            *x = left + u;
                            *y = top + v;
                            *plane = (!p.identity()).then_some(p);
                        }
                    }
                    page.items.extend(positioned.items);
                }
                _ => return None,
            }
            owners.resize(page.items.len(), i);
            // A transform must never move readable content outside the viewport.
            if page.items[start..].iter().any(|item| {
                let (x, y, w, h) = page.item_bounds(item);
                x < left - 0.5
                    || y < top - 0.5
                    || x + w > left + self.width * scale + 0.5
                    || y + h > top + self.height * scale + 0.5
            }) {
                return None;
            }
        }
        let mut scene = Scene::new(
            layers,
            owners,
            left,
            top,
            scale,
            (self.width / 2., self.height / 2.),
        );
        if scene.needs_composition(&page) && page.pending_images.is_empty() {
            scene.compose(&page, chapter, color, link, window, &mut raster_budget)?;
        }
        page.scene = Some(scene);
        Some(page)
    }
}
