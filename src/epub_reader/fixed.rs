//! A fixed page is used only when every block fits its declared viewport.
//! Incomplete positioning falls back to the regular accessible text flow.
use super::transform;
use super::{
    book::{Block, Chapter, ContentPoint},
    pagination::{ImageSlot, Page, PageGeometry, PageItem, layout_page_with_preferences},
    state::Preferences,
};
use gpui::{Hsla, Window};
use resvg::tiny_skia::Transform;
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug)]
pub(super) struct FixedPage {
    width: f32,
    height: f32,
    boxes: HashMap<usize, Placement>,
}

#[derive(Clone, Copy, Debug)]
struct Placement {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    font: f32,
    transform: Transform,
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
        })
    }

    pub(super) fn place(&mut self, block: usize, css: &BTreeMap<String, String>) {
        if block >= 256 || !css.get("position").is_some_and(|v| v == "absolute") {
            return;
        }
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
        let Some((x, width)) = axis("left", "right", "width", self.width) else {
            return;
        };
        let Some((y, height)) = axis("top", "bottom", "height", self.height) else {
            return;
        };
        let Some(font) = css.get("font-size").map_or(Some(16.), |s| pixels(s)) else {
            return;
        };
        if x + width <= self.width && y + height <= self.height && width > 0. && height > 0. {
            let Some(transform) = transform::parse(css, width, height) else {
                return;
            };
            self.boxes.insert(
                block,
                Placement {
                    x,
                    y,
                    width,
                    height,
                    font,
                    transform,
                },
            );
        }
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
        if count == 0 || count > 256 {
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
        };
        let mut raster_budget = 4_194_304;
        for (i, block) in chapter.blocks.iter().enumerate() {
            let area = match self.boxes.get(&i) {
                Some(area) => *area,
                None if count == 1 && matches!(block, Block::Image { .. }) => Placement {
                    x: 0.,
                    y: 0.,
                    width: self.width,
                    height: self.height,
                    font: 0.,
                    transform: Transform::identity(),
                },
                None => return None,
            };
            let start = page.items.len();
            let t = area.transform;
            let dx = left + (area.x + t.tx) * scale;
            let dy = top + (area.y + t.ty) * scale;
            let matrix = Transform {
                tx: 0.,
                ty: 0.,
                ..t
            };
            let mut painted = transform::Painted {
                matrix,
                image: None,
            };
            let width = area.width * scale;
            let height = area.height * scale;
            match block {
                Block::Image { .. } => {
                    let slot = images.get(&i);
                    if slot.is_none_or(|slot| !slot.failed && slot.asset.is_none()) {
                        page.pending_images.push(i);
                    }
                    if !matrix.is_identity()
                        && let Some(asset) = slot.and_then(|s| s.asset.as_ref())
                    {
                        painted.raster(&asset.image, width, height, &mut raster_budget)?;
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
                Block::Text { kind, text, .. }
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
                            height: h,
                            ..
                        } = item
                        {
                            if *y + *h > height + 0.5 || *x + f32::from(line.width) > width + 0.5 {
                                return None;
                            }
                            *block = i;
                            let (u, v) = transform::map(matrix, *x, *y);
                            *x = dx + u;
                            *y = dy + v;
                        } else if let PageItem::Rule { x, y, .. } = item {
                            if !matrix.is_identity() {
                                return None;
                            }
                            *x += dx;
                            *y += dy;
                        }
                    }
                    page.items.extend(positioned.items);
                }
                _ => return None,
            }
            if !matrix.is_identity() {
                page.transforms.insert(i, painted);
            }
            // A transform must never move readable content outside the viewport.
            if !t.is_identity()
                && page.items[start..].iter().any(|item| {
                    let (x, y, w, h) = page.item_bounds(item);
                    x < left - 0.5
                        || y < top - 0.5
                        || x + w > left + self.width * scale + 0.5
                        || y + h > top + self.height * scale + 0.5
                })
            {
                return None;
            }
        }
        Some(page)
    }
}
