use super::*;
pub(super) fn image_dimensions(
    book: &Book,
    source: &ImageSource,
    cancel: &AtomicBool,
) -> Result<(f32, f32), String> {
    crate::epub_reader::book::check_cancel(cancel)?;
    let (bytes, svg) = match source {
        ImageSource::Resource(href) => book.image_data(href)?,
        ImageSource::Svg { bytes, .. } => (bytes.clone(), true),
    };
    if svg {
        // Ignore linked images when measuring the outer SVG viewport.
        let resolvers = usvg::Resolvers {
            image_href: usvg::ImageHrefResolver {
                resolve_data: Box::new(|_, _, _, _| None),
                resolve_string: Box::new(|_, _, _| None),
            },
            font: &*crate::image_viewer::SVG_FONTS,
        };
        let tree = usvg::Tree::from_data(&bytes, &usvg::Options::default(), &resolvers)
            .map_err(|e| e.to_string())?;
        Ok((tree.size().width(), tree.size().height()))
    } else {
        let (w, h) = raster_reader(&bytes)?
            .into_dimensions()
            .map_err(|e| e.to_string())?;
        Ok((w as f32, h as f32))
    }
}

pub(crate) fn raster_reader(
    bytes: &[u8],
) -> Result<image::ImageReader<std::io::Cursor<&[u8]>>, String> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    Ok(reader)
}

pub(super) fn decode_image(
    book: &Book,
    source: &ImageSource,
    cancel: &AtomicBool,
) -> Result<ImageAsset, String> {
    decode_sized(book, source, cancel, 2048)
}
pub(super) fn decode_sized(
    book: &Book,
    source: &ImageSource,
    cancel: &AtomicBool,
    target: u32,
) -> Result<ImageAsset, String> {
    crate::epub_reader::book::check_cancel(cancel)?;
    let (bytes, svg, base_href) = match source {
        ImageSource::Resource(href) => {
            let (bytes, svg) = book.image_data(href)?;
            (bytes, svg, href.as_str())
        }
        ImageSource::Svg { bytes, base_href } => (bytes.clone(), true, base_href.as_str()),
    };
    let (rgba, width, height) = if svg {
        // Raster resolution is independent of the SVG's intended display size.
        let tree = decode_svg_tree(book, &bytes, base_href, cancel)?;
        let width = tree.size().width();
        let height = tree.size().height();
        let raster_size = if target > 2048 {
            target
        } else {
            width.max(height).ceil().clamp(1.0, target as f32) as u32
        };
        (
            crate::explorer::load_svg_rgba_from_tree(&tree, raster_size, cancel)?,
            width,
            height,
        )
    } else {
        let image = raster_reader(&bytes)?.decode().map_err(|e| e.to_string())?;
        let width = image.width() as f32;
        let height = image.height() as f32;
        (image.thumbnail(target, target).into_rgba8(), width, height)
    };
    crate::epub_reader::book::check_cancel(cancel)?;
    Ok(ImageAsset {
        width,
        height,
        image: crate::image_viewer::render_image_from_rgba(rgba),
    })
}

fn decode_svg_tree(
    book: &Book,
    bytes: &[u8],
    base_href: &str,
    cancel: &AtomicBool,
) -> Result<usvg::Tree, String> {
    // usvg normally treats image hrefs as local filesystem paths. EPUB images
    // must instead be resolved inside the archive, relative to this document.
    let failure = std::sync::Mutex::new(None);
    let resolve_data =
        |mime: &str, data: Arc<Vec<u8>>, options: &usvg::Options, resolvers: &usvg::Resolvers| {
            let result = (|| {
                crate::epub_reader::book::check_cancel(cancel)?;
                let kind = usvg::ImageHrefResolver::default_data_resolver()(
                    mime, data, options, resolvers,
                )
                .ok_or_else(|| "Unsupported SVG image resource.".to_owned())?;
                // usvg can discard broken images without failing the whole SVG.
                // Validate raster bytes so a broken cover reaches the reader's
                // existing fallback rather than becoming a successful blank image.
                match &kind {
                    usvg::ImageKind::JPEG(data)
                    | usvg::ImageKind::PNG(data)
                    | usvg::ImageKind::GIF(data)
                    | usvg::ImageKind::WEBP(data) => {
                        raster_reader(data)?
                            .decode()
                            .map_err(|error| error.to_string())?;
                    }
                    usvg::ImageKind::SVG(_) => {}
                }
                crate::epub_reader::book::check_cancel(cancel)?;
                Ok::<_, String>(kind)
            })();
            match result {
                Ok(kind) => Some(kind),
                Err(error) => {
                    *failure.lock().unwrap() = Some(error);
                    None
                }
            }
        };
    let resolvers = usvg::Resolvers {
        image_href: usvg::ImageHrefResolver {
            resolve_data: Box::new(&resolve_data),
            resolve_string: Box::new(|reference, options, resolvers| {
                let result = crate::epub_reader::book::resolve_href(base_href, reference)
                    .ok_or_else(|| "SVG image reference is outside the EPUB.".to_owned())
                    .and_then(|href| book.image_data(&href));
                match result {
                    Ok((bytes, svg)) => resolve_data(
                        if svg { "image/svg+xml" } else { "text/plain" },
                        Arc::new(bytes),
                        options,
                        resolvers,
                    ),
                    Err(error) => {
                        *failure.lock().unwrap() = Some(error);
                        None
                    }
                }
            }),
        },
        font: &*crate::image_viewer::SVG_FONTS,
    };
    let tree = usvg::Tree::from_data(bytes, &usvg::Options::default(), &resolvers)
        .map_err(|error| error.to_string())?;
    crate::epub_reader::book::check_cancel(cancel)?;
    if let Some(error) = failure.lock().unwrap().take() {
        return Err(error);
    }
    Ok(tree)
}
