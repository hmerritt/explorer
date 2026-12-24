use super::*;
use gpui::{Modifiers, ScrollDelta, TestAppContext};

fn open_test_book(path: PathBuf, cx: &mut App) -> Result<(), String> {
    let source = normalized_source_path(&path);
    state::initialize(cx);
    open_resolved_book(path, source, None, cx)
}

#[gpui::test]
fn concurrent_opens_resolve_before_reusing_the_reader(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    fixture(&path);
    cx.update(|app| {
        open_epub_window(path.clone(), app).unwrap();
        open_epub_window(path, app).unwrap();
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1);
}

#[gpui::test]
fn repeated_epub_opens_reuse_loading_and_loaded_reader(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    fixture(&path);
    cx.update(|cx| open_test_book(path.clone(), cx).unwrap());
    let handle = cx.windows()[0].downcast::<Reader>().unwrap();
    let reader = handle.root(cx).unwrap();
    // Do not run the executor between opens: the book is still loading.
    assert!(reader.read_with(cx, |reader, _| reader.book.is_none()));
    cx.update(|cx| open_test_book(path.clone(), cx).unwrap());
    assert!(cx.windows() == vec![handle.into()]);
    assert_eq!(handle.root(cx).unwrap(), reader);

    let mut visual = gpui::VisualTestContext::from_window(handle.into(), cx);
    settle(&reader, &mut visual);
    reader.update(cx, |reader, cx| reader.turn(1, cx));
    settle(&reader, &mut visual);
    let location = reader.read_with(cx, |reader, _| {
        assert!(reader.book.is_some());
        assert_ne!(reader.anchor, ContentPoint::default());
        (reader.href.clone(), reader.anchor, reader.page_index)
    });
    cx.update(|cx| open_test_book(path, cx).unwrap());
    assert!(cx.windows() == vec![handle.into()]);
    assert_eq!(handle.root(cx).unwrap(), reader);
    reader.read_with(cx, |reader, _| {
        assert_eq!(
            (reader.href.clone(), reader.anchor, reader.page_index),
            location
        );
        assert!(reader.load_task.is_none());
    });
}

#[gpui::test]
fn distinct_epub_files_keep_separate_windows_and_focus_the_requested_file(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("book.epub");
    let copy = dir.path().join("copy.epub");
    let other = dir.path().join("other.epub");
    fixture(&first);
    std::fs::copy(&first, &copy).unwrap();
    super::super::tests::write_book(
        &other,
        "3.0",
        "",
        &[(
            "other.xhtml",
            "<html><body><p>Another book.</p></body></html>",
        )],
        &[],
    );
    // Include a non-reader window to exercise root-type filtering.
    cx.add_empty_window();
    let unrelated = cx.windows()[0];
    let mut handles = Vec::new();
    for path in [&first, &copy, &other] {
        cx.update(|cx| open_test_book(path.clone(), cx).unwrap());
        let handle = cx
            .windows()
            .into_iter()
            .find(|handle| *handle != unrelated && !handles.contains(handle))
            .unwrap();
        handles.push(handle);
    }
    assert_eq!(cx.windows().len(), 4);
    for (path, handle) in [&first, &copy, &other].into_iter().zip(handles) {
        unrelated
            .update(cx, |_, window, _| window.activate_window())
            .unwrap();
        cx.update(|cx| open_test_book(path.clone(), cx).unwrap());
        assert_eq!(cx.windows().len(), 4);
        assert!(cx.update(|cx| cx.active_window()) == Some(handle));
    }
}

#[gpui::test]
fn epub_path_aliases_reuse_the_same_window(cx: &mut TestAppContext) {
    let cwd = std::env::current_dir().unwrap();
    let dir = tempfile::tempdir_in(&cwd).unwrap();
    let path = dir.path().join("book.epub");
    fixture(&path);
    std::fs::create_dir(dir.path().join("subdir")).unwrap();
    cx.update(|cx| open_test_book(path.clone(), cx).unwrap());
    let handle = cx.windows()[0];
    for alias in [
        path.strip_prefix(&cwd).unwrap().to_path_buf(),
        dir.path().join("subdir/.././book.epub"),
        std::fs::canonicalize(&path).unwrap(),
    ] {
        cx.update(|cx| open_test_book(alias, cx).unwrap());
        assert!(cx.windows() == vec![handle]);
    }
}

#[cfg(unix)]
#[gpui::test]
fn epub_symlink_alias_reuses_the_same_window(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    let alias = dir.path().join("alias.epub");
    fixture(&path);
    std::os::unix::fs::symlink(&path, &alias).unwrap();
    cx.update(|cx| open_test_book(alias, cx).unwrap());
    let handle = cx.windows()[0];
    cx.update(|cx| open_test_book(path, cx).unwrap());
    assert!(cx.windows() == vec![handle]);
}

#[gpui::test]
fn errored_epub_reuses_its_window_and_can_reopen_after_close(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing.epub");
    cx.update(|cx| open_test_book(path.clone(), cx).unwrap());
    let handle = cx.windows()[0].downcast::<Reader>().unwrap();
    cx.run_until_parked();
    let error = handle
        .read_with(cx, |reader, _| reader.error.clone())
        .unwrap();
    assert!(error.is_some());
    cx.update(|cx| open_test_book(dir.path().join("absent/../missing.epub"), cx).unwrap());
    assert!(cx.windows() == vec![handle.into()]);
    assert_eq!(
        handle
            .read_with(cx, |reader, _| reader.error.clone())
            .unwrap(),
        error
    );
    handle
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    assert!(cx.windows().is_empty());
    cx.update(|cx| open_test_book(path, cx).unwrap());
    assert_eq!(cx.windows().len(), 1);
    assert!(cx.windows()[0] != handle.into());
}

#[gpui::test]
fn epub_windows_respect_case_sensitive_filesystems(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let lower = dir.path().join("book.epub");
    let upper = dir.path().join("BOOK.EPUB");
    fixture(&lower);
    let case_sensitive = !upper.exists();
    if case_sensitive {
        std::fs::copy(&lower, &upper).unwrap();
    }
    cx.update(|cx| {
        open_test_book(lower, cx).unwrap();
        open_test_book(upper, cx).unwrap();
    });
    assert_eq!(cx.windows().len(), if case_sensitive { 2 } else { 1 });
}

fn svg_cover(reference: &str) -> String {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="100%" height="100%" viewBox="0 0 800 1224" preserveAspectRatio="xMidYMid meet"><image width="800" height="1224" xlink:href="{reference}"/></svg>"#
    )
}

fn write_svg_cover_book(path: &std::path::Path, reference: &str, images: &[(&str, &str, &[u8])]) {
    super::super::tests::write_book_with_guide(
        path,
        "2.0",
        "",
        &[
            (
                "front/cover.xhtml",
                &format!("<html><body>{}</body></html>", svg_cover(reference)),
            ),
            ("title.xhtml", "<html><body><p>Title page</p></body></html>"),
            ("text.xhtml", "<html><body><p>Main text</p></body></html>"),
        ],
        images,
        "<guide><reference type='cover' title='Cover' href='front/cover.xhtml'/></guide>",
    );
}

fn assert_red_cover(asset: &ImageAsset) {
    assert!((asset.width / asset.height - 800.0 / 1224.0).abs() < 0.001);
    let dimensions = asset.image.size(0);
    assert!(dimensions.width.0 <= 2048 && dimensions.height.0 <= 2048);
    let pixels = asset.image.as_bytes(0).unwrap();
    let offset =
        ((dimensions.height.0 / 2 * dimensions.width.0 + dimensions.width.0 / 2) * 4) as usize;
    let center = &pixels[offset..offset + 4];
    // RenderImage stores BGRA. Checking color and opacity catches successful
    // SVG decodes whose referenced raster image was silently discarded.
    assert!(center[0] < 60 && center[1] < 60 && center[2] > 180);
    assert_eq!(center[3], 255);
}

#[test]
fn svg_wrapped_jpeg_cover_renders_pixels_and_preserves_its_location() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    let mut jpeg = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        200,
        306,
        image::Rgb([200, 40, 40]),
    ))
    .write_to(&mut jpeg, image::ImageFormat::Jpeg)
    .unwrap();
    write_svg_cover_book(
        &path,
        "../images/cover.jpg",
        &[("images/cover.jpg", "image/jpeg", jpeg.get_ref())],
    );
    let cancel = AtomicBool::new(false);
    let book = Book::open(&path, &cancel).unwrap();
    assert_eq!(book.cover_href.as_deref(), Some("/book/front/cover.xhtml"));
    assert_eq!(book.sections.len(), 3);
    assert_eq!(book.sections[1].href, "/book/title.xhtml");
    assert_eq!(
        book.toc.iter().filter(|item| item.title == "Cover").count(),
        1
    );
    let chapter = book
        .chapter(book.cover_href.as_ref().unwrap(), &cancel)
        .unwrap();
    let [Block::Image { source, .. }] = chapter.blocks.as_slice() else {
        panic!("Expected the inline SVG cover")
    };
    assert_red_cover(&decode_image(&book, source, &cancel).unwrap());
    cancel.store(true, Ordering::Relaxed);
    assert!(decode_image(&book, source, &cancel).is_err());
}

#[test]
fn svg_png_images_resolve_from_inline_and_standalone_document_locations() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    let png = super::super::tests::cover_png();
    let standalone = svg_cover("../images/cover.png#image");
    write_svg_cover_book(
        &path,
        "../images/cover.png",
        &[
            ("images/cover.png", "image/png", &png),
            ("graphics/wrapper", "image/svg+xml", standalone.as_bytes()),
        ],
    );
    let cancel = AtomicBool::new(false);
    let book = Book::open(&path, &cancel).unwrap();
    let chapter = book
        .chapter(book.cover_href.as_ref().unwrap(), &cancel)
        .unwrap();
    let Block::Image { source, .. } = &chapter.blocks[0] else {
        panic!()
    };
    assert_red_cover(&decode_image(&book, source, &cancel).unwrap());
    assert_red_cover(
        &decode_image(
            &book,
            &ImageSource::Resource("/book/graphics/wrapper#view".into()),
            &cancel,
        )
        .unwrap(),
    );
    let data_url = format!(
        "data:image/png,{}",
        percent_encoding::percent_encode(&png, percent_encoding::NON_ALPHANUMERIC)
    );
    assert_red_cover(
        &decode_image(
            &book,
            &ImageSource::Svg {
                bytes: svg_cover(&data_url).into_bytes(),
                base_href: "/book/front/cover.xhtml".into(),
            },
            &cancel,
        )
        .unwrap(),
    );
}

#[test]
fn svg_images_fail_for_missing_corrupt_and_external_resources() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    let png = super::super::tests::cover_png();
    let local_image = dir.path().join("local.png");
    std::fs::write(&local_image, &png).unwrap();
    let local_url = reqwest::Url::from_file_path(&local_image).unwrap();
    // Keep a valid PNG header and truncate the pixel data, so the parser's
    // format/dimension checks alone cannot diagnose the corruption.
    write_svg_cover_book(
        &path,
        "missing.png",
        &[("broken.png", "image/png", &png[..33])],
    );
    let cancel = AtomicBool::new(false);
    let book = Book::open(&path, &cancel).unwrap();
    for reference in [
        "missing.png",
        "../broken.png",
        "https://example.com/cover.png",
        local_url.as_str(),
        local_image.to_str().unwrap(),
    ] {
        let source = ImageSource::Svg {
            bytes: svg_cover(reference).into_bytes(),
            base_href: "/book/front/cover.xhtml".into(),
        };
        assert!(
            decode_image(&book, &source, &cancel).is_err(),
            "{reference}"
        );
    }
}

#[test]
fn svg_images_use_manifest_types_and_allow_fragment_identifiers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    super::super::tests::write_book(
            &path,
            "3.0",
            "",
            &[("c.xhtml", "<html><body><img src='diagram#view'/></body></html>")],
            &[("diagram", "image/svg+xml", br#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20"/></svg>"#)],
        );
    let cancel = AtomicBool::new(false);
    let book = Book::open(&path, &cancel).unwrap();
    let asset = decode_image(
        &book,
        &ImageSource::Resource("/book/diagram#view".into()),
        &cancel,
    )
    .unwrap();
    assert_eq!(asset.width / asset.height, 2.0);
    assert!(
        decode_image(
            &book,
            &ImageSource::Resource("/book/missing.png".into()),
            &cancel
        )
        .is_err()
    );
}

fn settle(reader: &gpui::Entity<Reader>, cx: &mut gpui::VisualTestContext) {
    // The test platform has no native frame callback. Draw the successive
    // frames used for incremental layout and transitions through empty sections.
    for _ in 0..256 {
        cx.run_until_parked();
        let ready = reader.update(cx, |reader, _| {
            reader.request.is_none()
                && reader.chapter_task.is_none()
                && reader.load_task.is_none()
                && reader.image_task.is_none()
                && !reader.flow.waiting
        });
        if ready {
            return;
        }
        cx.update(|window, app| {
            window.refresh();
            let _ = window.draw(app);
        });
    }
    panic!("Reader did not finish navigation");
}

fn fixture(path: &std::path::Path) {
    let first = format!(
        "<html><body><p>{}</p><p id='finish'>Chapter end</p></body></html>",
        "A readable sentence with café and 字. ".repeat(800)
    );
    let second = format!(
        "<html><body><p>{}</p></body></html>",
        "Second chapter text. ".repeat(200)
    );
    super::super::tests::write_book(
        path,
        "3.0",
        "",
        &[
            ("first.xhtml", &first),
            ("empty.xhtml", "<html><body/></html>"),
            ("second.xhtml", &second),
        ],
        &[(
            "notes.xhtml",
            "application/xhtml+xml",
            b"<html><body><p id='note'>A note</p></body></html>",
        )],
    );
}

fn finish_page_count(reader: &Entity<Reader>, cx: &mut gpui::VisualTestContext) -> usize {
    for _ in 0..512 {
        settle(reader, cx);
        let total = reader.update(cx, |reader, _| {
            assert!(reader.error.is_none(), "{:?}", reader.error);
            reader
                .layouts
                .get(&reader.href)
                .filter(|layout| layout.complete)
                .map(|layout| layout.starts.len())
        });
        if let Some(total) = total {
            return total;
        }
        cx.update(|window, app| {
            window.refresh();
            let _ = window.draw(app);
        });
    }
    panic!("Chapter page count did not finish");
}

#[gpui::test]
fn toolbar_panels_toggle_on_full_clicks_and_keyboard_actions(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    fixture(&path);
    let (reader, visual) =
        cx.add_window_view(|window, cx| Reader::new(path, "Panels".into(), window, cx));
    settle(&reader, visual);
    assert!(visual.debug_bounds("epub-back").is_some());
    assert!(visual.debug_bounds("epub-forward").is_some());
    let panels = [
        ("epub-chapters", "epub-chapter-popup"),
        ("epub-settings", "epub-reading-settings"),
        ("epub-find", "epub-search-panel"),
        ("epub-bookmark", "epub-bookmark-panel"),
    ];
    for (index, (button, panel)) in panels.into_iter().enumerate() {
        let position = visual.debug_bounds(button).unwrap().center();
        visual.simulate_click(position, Modifiers::default());
        reader.update(visual, |reader, _| {
            assert!(
                [
                    reader.active == Panel::Contents,
                    reader.active == Panel::Settings,
                    reader.active == Panel::Search,
                    reader.active == Panel::Bookmark
                ][index]
            );
        });
        assert!(visual.debug_bounds(panel).is_some(), "{button} should open");
        visual.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
        assert!(
            visual.debug_bounds(panel).is_some(),
            "{button} must stay open on mouse down"
        );
        visual.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
        reader.update(visual, |reader, _| {
            assert!(
                reader.active != Panel::Contents
                    && reader.active != Panel::Settings
                    && reader.active != Panel::Search
                    && reader.active != Panel::Bookmark,
                "{button} state should close"
            )
        });
    }
    for (index, (button, _)) in panels.into_iter().enumerate() {
        let position = visual.debug_bounds(button).unwrap().center();
        visual.simulate_click(position, Modifiers::default());
        reader.update(visual, |reader, _| {
            let open = [
                reader.active == Panel::Contents,
                reader.active == Panel::Settings,
                reader.active == Panel::Search,
                reader.active == Panel::Bookmark,
            ];
            assert!(open[index]);
            assert_eq!(open.into_iter().filter(|open| *open).count(), 1);
        });
    }
    let body = visual.debug_bounds("epub-body").unwrap();
    visual.simulate_click(
        body.top_right() + point(px(-16.0), px(16.0)),
        Modifiers::default(),
    );
    reader.update(visual, |reader, _| {
        assert!(reader.active != Panel::Bookmark)
    });
    // The same actions used by keyboard shortcuts must toggle both ways,
    // including actions dispatched while an input owns focus.
    for _ in 0..2 {
        visual.dispatch_action(EpubContents);
    }
    for _ in 0..2 {
        visual.dispatch_action(EpubSettings);
    }
    for _ in 0..2 {
        visual.dispatch_action(EpubFind);
    }
    for _ in 0..2 {
        visual.dispatch_action(EpubBookmark);
    }
    reader.update(visual, |reader, _| {
        assert!(
            reader.active != Panel::Contents
                && reader.active != Panel::Settings
                && reader.active != Panel::Search
                && reader.active != Panel::Bookmark
        );
    });
    let previous = visual.debug_bounds("epub-previous").unwrap();
    let next = visual.debug_bounds("epub-next").unwrap();
    let pages = visual.debug_bounds("epub-progress-pages").unwrap();
    assert!(previous.right() < pages.left());
    assert!(pages.right() < next.left());
    assert_eq!(previous.center().y, pages.center().y);
    assert_eq!(pages.center().y, next.center().y);
}

#[gpui::test]
fn reading_controls_fit_narrow_windows_and_keep_panel_triggers_working(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("controls.epub");
    fixture(&path);
    let (reader, visual) =
        cx.add_window_view(|window, cx| Reader::new(path, "Controls".into(), window, cx));
    settle(&reader, visual);
    for (width, height, light, fullscreen) in [
        (900.0, 820.0, false, false),
        (360.0, 240.0, true, false),
        (360.0, 600.0, false, true),
    ] {
        reader.update(visual, |reader, cx| {
            reader.preferences.light = light;
            reader.fullscreen = fullscreen;
            reader.controls_revealed = true;
            cx.notify();
        });
        visual.simulate_resize(size(px(width), px(height)));
        settle(&reader, visual);
        let toolbar = visual.debug_bounds("epub-toolbar").unwrap();
        let body = visual.debug_bounds("epub-body").unwrap();
        assert!(body.size.height > px(0.0));
        for id in [
            "epub-previous",
            "epub-next",
            "epub-chapters",
            "epub-settings",
            "epub-find",
            "epub-bookmark",
            "epub-fullscreen",
        ] {
            let bounds = visual.debug_bounds(id).unwrap();
            assert!(
                bounds.left() >= toolbar.left() && bounds.right() <= toolbar.right(),
                "{id}: {bounds:?} {toolbar:?}"
            );
            assert!(
                bounds.top() >= toolbar.top() && bounds.bottom() <= toolbar.bottom(),
                "{id}: {bounds:?} {toolbar:?}"
            );
            assert!(bounds.size.width >= px(32.0) && bounds.size.height >= px(32.0));
        }
        let position = visual.debug_bounds("epub-chapters").unwrap().center();
        visual.simulate_click(position, Modifiers::default());
        let close = visual.debug_bounds("epub-contents-close").unwrap().center();
        visual.simulate_click(close, Modifiers::default());
        reader.update(visual, |reader, _| {
            assert!(reader.active != Panel::Contents)
        });
        // The grouped tools must still prevent outside-click dismissal on
        // mouse down, so a second click on the trigger closes the panel.
        let position = visual.debug_bounds("epub-settings").unwrap().center();
        visual.simulate_click(position, Modifiers::default());
        visual.simulate_click(position, Modifiers::default());
        reader.update(visual, |reader, _| {
            assert!(reader.active != Panel::Settings)
        });
    }
}

#[gpui::test]
fn menus_share_insets_and_toolbar_keeps_tools_left_and_navigation_right(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    cx.update(|cx| cx.bind_keys(crate::app::platform_key_bindings()));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("menus.epub");
    fixture(&path);
    let (reader, visual) =
        cx.add_window_view(|window, cx| Reader::new(path, "Menus".into(), window, cx));
    settle(&reader, visual);
    for (width, height, fullscreen) in [
        (900.0, 820.0, false),
        (360.0, 240.0, false),
        (360.0, 600.0, true),
    ] {
        reader.update(visual, |reader, cx| {
            reader.fullscreen = fullscreen;
            reader.controls_revealed = true;
            cx.notify();
        });
        visual.simulate_resize(size(px(width), px(height)));
        settle(&reader, visual);
        let toolbar = visual.debug_bounds("epub-toolbar").unwrap();
        let contents = visual.debug_bounds("epub-chapters").unwrap();
        let next = visual.debug_bounds("epub-next").unwrap();
        assert_eq!(contents.left(), toolbar.left() + px(PANEL_INSET));
        assert_eq!(
            next.right(),
            toolbar.right() - px(PANEL_INSET),
            "tools={:?} navigation={:?} next={next:?}",
            visual.debug_bounds("epub-reading-tools"),
            visual.debug_bounds("epub-page-controls")
        );
        let ids = [
            "epub-chapters",
            "epub-settings",
            "epub-find",
            "epub-bookmark",
            "epub-fullscreen",
        ];
        let mut previous = None;
        for id in ids {
            let bounds = visual.debug_bounds(id).unwrap();
            if let Some(previous) = previous {
                let previous: Bounds<Pixels> = previous;
                assert!(bounds.top() > previous.top() || bounds.left() > previous.left());
            }
            previous = Some(bounds);
        }
        let fullscreen_bounds = visual.debug_bounds("epub-fullscreen").unwrap();
        reader.update(visual, |reader, _| {
            assert_eq!(reader.panel_trigger_bounds.len(), 4);
            assert!(
                !reader
                    .panel_trigger_bounds
                    .iter()
                    .any(|bounds| bounds.contains(&fullscreen_bounds.center()))
            );
        });
        for (action, selector) in [
            (Control::Chapters, "epub-chapter-popup"),
            (Control::Settings, "epub-reading-settings"),
            (Control::Find, "epub-search-panel"),
            (Control::Bookmark, "epub-bookmark-panel"),
        ] {
            visual.update(|window, cx| {
                reader.update(cx, |reader, cx| reader.control(action, window, cx))
            });
            let panel = visual.debug_bounds(selector).unwrap();
            let body = visual.debug_bounds("epub-body").unwrap();
            assert_eq!(panel.left() - body.left(), px(PANEL_INSET));
            assert_eq!(
                body.bottom().min(toolbar.top()) - panel.bottom(),
                px(PANEL_INSET)
            );
            assert!(panel.top() >= body.top() + px(PANEL_INSET) - px(0.01));
            assert!(panel.right() <= body.right() - px(PANEL_INSET));
            assert!(panel.size.width <= px(PANEL_WIDTH));
            visual.dispatch_action(EpubDismiss);
        }
    }
    visual.simulate_keystrokes("tab enter");
    reader.update(visual, |reader, _| {
        assert!(reader.active == Panel::Contents)
    });
}

#[gpui::test]
fn completed_pagination_notifies_and_updates_the_rendered_label_without_input(
    cx: &mut TestAppContext,
) {
    cx.update(state::initialize);
    // Exercise completion in both the visible page and background warming.
    for long in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("total.epub");
        if long {
            fixture(&path);
        } else {
            super::super::tests::write_book(
                &path,
                "3.0",
                "",
                &[("c.xhtml", "<html><body><p>One page.</p></body></html>")],
                &[],
            );
        }
        let (reader, visual) =
            cx.add_window_view(|window, cx| Reader::new(path, "Total".into(), window, cx));
        let expected_total = finish_page_count(&reader, visual);
        assert_eq!(expected_total > 1, long);
        let notifications = std::rc::Rc::new(std::cell::Cell::new(0));
        let observed = notifications.clone();
        visual.update(|_, cx| {
            cx.observe(&reader, move |_, _| observed.set(observed.get() + 1))
                .detach();
        });
        reader.update(visual, |reader, cx| {
            let layout = reader.layouts.get_mut(&reader.href).unwrap();
            layout.complete = false;
            // Keep the requested page boundary known. Discovering it can
            // exceed the 4 ms budget and yield to a native frame callback,
            // which the test platform does not provide. Background warming
            // still has to discover the remaining boundaries and completion.
            layout.starts.truncate(if long { 2 } else { 1 });
            layout.pages.clear();
            // The long chapter's second-page label has never been drawn,
            // so stale debug bounds cannot satisfy the rendered-label check.
            reader.request = Some(PageRequest::Index(if long { 1 } else { 0 }));
            cx.notify(); // Start one normal frame; completion must schedule its own follow-up.
        });
        visual.run_until_parked();
        assert!(
            notifications.get() >= 2,
            "completion must notify after prepaint"
        );
        let selector = Box::leak(
            format!(
                "epub-page-label: Page {} of {expected_total}",
                if long { 2 } else { 1 }
            )
            .into_boxed_str(),
        );
        assert!(visual.debug_bounds(selector).is_some());
        reader.update(visual, |reader, _| {
            assert!(!reader.loading_visible && reader.loading_delay_task.is_none())
        });
        let count = notifications.get();
        visual.run_until_parked();
        assert_eq!(
            notifications.get(),
            count,
            "completed pagination must become idle"
        );
    }
}

#[gpui::test]
fn loading_feedback_waits_for_200ms_and_spans_book_and_chapter_loading(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("delayed.epub");
    fixture(&path);
    let (reader, visual) =
        cx.add_window_view(|window, cx| Reader::new(path, "Loading".into(), window, cx));
    settle(&reader, visual);
    reader.update(visual, |reader, cx| {
        reader.chapters.clear();
        reader.current_page = None;
        reader.request = None;
        reader.load_task = Some(cx.spawn(async |_, _| futures::future::pending::<()>().await));
        reader.sync_loading_feedback(cx);
        cx.notify();
    });
    visual.run_until_parked();
    visual
        .background_executor
        .advance_clock(Duration::from_millis(100));
    reader.update(visual, |reader, cx| {
        let generation = reader.loading_generation;
        reader.load_task = None;
        reader.chapter_task = Some(cx.spawn(async |_, _| futures::future::pending::<()>().await));
        reader.sync_loading_feedback(cx);
        assert_eq!(reader.loading_generation, generation);
        cx.notify();
    });
    visual
        .background_executor
        .advance_clock(Duration::from_millis(99));
    visual.run_until_parked();
    reader.update(visual, |reader, _| assert!(!reader.loading_visible));
    assert!(visual.debug_bounds("epub-loading").is_none());
    assert!(visual.debug_bounds("epub-loading-message").is_none());
    visual
        .background_executor
        .advance_clock(Duration::from_millis(2));
    visual.run_until_parked();
    reader.update(visual, |reader, _| assert!(reader.loading_visible));
    assert!(visual.debug_bounds("epub-loading").is_some());
    assert!(visual.debug_bounds("epub-loading-message").is_some());
    reader.update(visual, |reader, cx| {
        reader.error = Some("Loading failed".into());
        reader.sync_loading_feedback(cx);
        assert!(!reader.loading_visible && reader.loading_delay_task.is_none());
        cx.notify();
    });
    // Debug selectors can retain old bounds after nodes disappear; the
    // presentation gate and cancellation state verify feedback removal.
    reader.update(visual, |reader, _| assert!(!reader.page_pending()));
}

#[gpui::test]
fn quick_loads_cancel_feedback_and_successive_requests_get_a_fresh_delay(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("quick.epub");
    fixture(&path);
    let (reader, visual) =
        cx.add_window_view(|window, cx| Reader::new(path, "Quick".into(), window, cx));
    settle(&reader, visual);
    reader.update(visual, |reader, cx| {
        reader.chapters.clear();
        reader.current_page = None;
        reader.request = Some(PageRequest::Index(0));
        reader.sync_loading_feedback(cx);
        cx.notify();
    });
    visual.run_until_parked();
    visual
        .background_executor
        .advance_clock(Duration::from_millis(100));
    let old_generation = reader.update(visual, |reader, cx| {
        let generation = reader.loading_generation;
        reader.request = None;
        reader.sync_loading_feedback(cx);
        assert!(!reader.loading_visible && reader.loading_delay_task.is_none());
        reader.request = Some(PageRequest::Index(1));
        reader.sync_loading_feedback(cx);
        assert_ne!(reader.loading_generation, generation);
        cx.notify();
        generation
    });
    visual.run_until_parked();
    visual
        .background_executor
        .advance_clock(Duration::from_millis(101));
    visual.run_until_parked();
    reader.update(visual, |reader, _| {
        assert!(!reader.loading_visible);
        assert_ne!(reader.loading_generation, old_generation);
    });
    visual
        .background_executor
        .advance_clock(Duration::from_millis(100));
    visual.run_until_parked();
    reader.update(visual, |reader, cx| {
        assert!(reader.loading_visible);
        reader.request = None;
        reader.sync_loading_feedback(cx);
        assert!(!reader.loading_visible && reader.loading_delay_task.is_none());
        cx.notify();
    });
    visual
        .background_executor
        .advance_clock(Duration::from_secs(1));
    visual.run_until_parked();
    reader.update(visual, |reader, _| assert!(!reader.loading_visible));
}

#[gpui::test]
fn contents_bookmarks_precede_chapters_and_keep_navigation_and_deletion(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    fixture(&path);
    let (reader, visual) =
        cx.add_window_view(|window, cx| Reader::new(path, "Bookmarks".into(), window, cx));
    settle(&reader, visual);
    reader.update(visual, |reader, cx| {
        let mut location = reader.location();
        location.href = "/book/second.xhtml".into();
        location.point = ContentPoint::default();
        state::set_bookmarks(
            cx,
            &reader.key,
            vec![Bookmark {
                name: "Saved passage".into(),
                location,
            }],
        );
    });
    visual.dispatch_action(EpubContents);
    let bookmark = visual.debug_bounds("epub-bookmark-row-0").unwrap();
    let separator = visual.debug_bounds("epub-contents-separator").unwrap();
    let chapter = visual.debug_bounds("epub-toc-0").unwrap();
    assert!(bookmark.bottom() < separator.top());
    assert!(separator.bottom() < chapter.top());
    let popup = visual.debug_bounds("epub-chapter-popup").unwrap();
    let body = visual.debug_bounds("epub-body").unwrap();
    assert!(
        popup.size.height < body.size.height - px(16.0),
        "short contents should retain natural height"
    );
    visual.simulate_click(
        bookmark.origin + point(px(20.0), px(10.0)),
        Modifiers::default(),
    );
    settle(&reader, visual);
    reader.update(visual, |reader, _| {
        assert_eq!(reader.href, "/book/second.xhtml")
    });
    visual.dispatch_action(EpubContents);
    let delete = visual
        .debug_bounds("epub-delete-bookmark-0")
        .unwrap()
        .center();
    visual.simulate_click(delete, Modifiers::default());
    reader.update(visual, |reader, cx| {
        assert!(
            state::bookmarks(cx, &reader.key).is_empty(),
            "delete should remove bookmark"
        )
    });
    reader.update(visual, |reader, cx| {
        assert!(reader.active == Panel::Contents);
        assert!(state::bookmarks(cx, &reader.key).is_empty());
        // GPUI keeps old debug selectors after removing nodes; inspect the
        // actual scroll children to check that the heading and divider left.
        assert_eq!(
            reader.contents_scroll.children_count(),
            reader.book.as_ref().unwrap().toc.len()
        );
    });
}

#[gpui::test]
fn long_contents_fill_the_reading_area_above_wrapped_and_fullscreen_toolbars(
    cx: &mut TestAppContext,
) {
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    let links = (0..80)
        .map(|index| format!("<li><a href='c.xhtml#p{index}'>Chapter {index}</a></li>"))
        .collect::<String>();
    let nav = format!(
        "<html xmlns:epub='http://www.idpf.org/2007/ops'><body><nav epub:type='toc'><ol>{links}</ol></nav></body></html>"
    );
    super::super::tests::write_book(
        &path,
        "3.0",
        "",
        &[("c.xhtml", "<html><body><p>Readable</p></body></html>")],
        &[("nav.xhtml", "application/xhtml+xml", nav.as_bytes())],
    );
    let (reader, visual) =
        cx.add_window_view(|window, cx| Reader::new(path, "Contents".into(), window, cx));
    settle(&reader, visual);
    reader.update(visual, |reader, cx| {
        state::set_bookmarks(
            cx,
            &reader.key,
            vec![Bookmark {
                name: "Saved".into(),
                location: reader.location(),
            }],
        );
    });
    visual.dispatch_action(EpubContents);
    for (width, height, fullscreen) in [
        (900.0, 820.0, false),
        (360.0, 240.0, false),
        (360.0, 600.0, false),
        (900.0, 820.0, true),
    ] {
        reader.update(visual, |reader, cx| {
            reader.fullscreen = fullscreen;
            cx.notify();
        });
        visual.simulate_resize(size(px(width), px(height)));
        settle(&reader, visual);
        let popup = visual.debug_bounds("epub-chapter-popup").unwrap();
        let body = visual.debug_bounds("epub-body").unwrap();
        let toolbar = visual.debug_bounds("epub-toolbar").unwrap();
        assert!(
            popup.top() >= body.top() + px(PANEL_INSET - 1.0),
            "{popup:?} {body:?}"
        );
        assert!(popup.bottom() <= toolbar.top() - px(PANEL_INSET - 1.0));
        assert!(
            (f32::from(popup.size.height) - f32::from(toolbar.top() - body.top())
                + PANEL_INSET * 2.0)
                .abs()
                < 1.0,
            "{width}x{height} fullscreen={fullscreen} popup={popup:?}, toolbar={toolbar:?}, body={body:?}"
        );
        if height == 820.0 {
            assert!(popup.size.height > px(320.0));
        }
    }
    // The bookmark heading, bookmark, and separator precede TOC index 79.
    reader.update(visual, |reader, cx| {
        reader.contents_cursor = 79;
        reader.scroll_to_contents_cursor(cx);
        cx.notify();
    });
    visual.run_until_parked();
    visual.update(|window, app| {
        window.refresh();
        let _ = window.draw(app);
    });
    let chapter = visual.debug_bounds("epub-toc-79").unwrap();
    let popup = visual.debug_bounds("epub-chapter-popup").unwrap();
    // ScrollHandle includes the panel border in its viewport calculation.
    assert!(
        chapter.top() >= popup.top() && chapter.bottom() <= popup.bottom() + px(1.0),
        "{chapter:?} {popup:?}"
    );
}

#[gpui::test]
fn chapter_totals_finish_without_turning_and_recalculate_after_reflow(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    fixture(&path);
    let (reader, visual) =
        cx.add_window_view(|window, cx| Reader::new(path, "Page counts".into(), window, cx));
    settle(&reader, visual);
    let selection = (
        ContentPoint::default(),
        ContentPoint {
            block: 0,
            offset: 8,
        },
    );
    reader.update(visual, |reader, _| {
        reader.selection = Some(reader.local_selection(&reader.href, selection.0, selection.1))
    });
    let total = finish_page_count(&reader, visual);
    assert!(total > 2);
    reader.update(visual, |reader, _| {
        assert_eq!(reader.page_index, 0);
        assert_eq!(reader.anchor, ContentPoint::default());
        assert_eq!(
            reader
                .selection
                .as_ref()
                .map(|s| (s.anchor.point, s.focus.point)),
            Some(selection)
        );
        assert_eq!(reader.page_label(), format!("Page 1 of {total}"));
        assert!(reader.layouts[&reader.href].pages.len() <= PAGE_CACHE_SIZE);
    });
    visual.simulate_resize(size(px(500.0), px(400.0)));
    let resized_total = finish_page_count(&reader, visual);
    assert!(resized_total > total);
    visual.update(|window, cx| {
        reader.update(cx, |reader, cx| reader.control(Control::Larger, window, cx))
    });
    let larger_total = finish_page_count(&reader, visual);
    assert!(larger_total > resized_total);
    // Restart counting and navigate while the layout is incomplete.
    reader.update(visual, |reader, cx| {
        let layout = reader.layouts.get_mut(&reader.href).unwrap();
        layout.starts.truncate(1);
        layout.complete = false;
        layout.pages.clear();
        assert_eq!(reader.page_label(), "Page 1 of …");
        reader.turn(1, cx);
    });
    assert_eq!(finish_page_count(&reader, visual), larger_total);
    reader.update(visual, |reader, _| {
        assert_eq!(reader.page_index, 1);
        assert_eq!(reader.page_label(), format!("Page 2 of {larger_total}"));
        assert!(reader.layouts[&reader.href].pages.len() <= PAGE_CACHE_SIZE);
    });
}

#[gpui::test]
fn counting_resolves_images_beyond_the_reading_page(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    let text = format!(
        "<html><body><p>{}</p>{}</body></html>",
        "A readable sentence. ".repeat(800),
        "<img src='tall.png'/><p>After image</p>".repeat(24)
    );
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        80,
        800,
        image::Rgb([40, 80, 120]),
    ))
    .write_to(&mut png, image::ImageFormat::Png)
    .unwrap();
    super::super::tests::write_book(
        &path,
        "3.0",
        "",
        &[("c.xhtml", &text)],
        &[("tall.png", "image/png", png.get_ref())],
    );
    let (reader, visual) =
        cx.add_window_view(|window, cx| Reader::new(path, "Images".into(), window, cx));
    let total = finish_page_count(&reader, visual);
    assert!(total > 2);
    reader.update(visual, |reader, _| {
        assert_eq!(reader.page_index, 0);
        assert_eq!(reader.anchor, ContentPoint::default());
        let chapter = &reader.chapters[&reader.href];
        let image = chapter
            .blocks
            .iter()
            .position(|block| matches!(block, Block::Image { .. }))
            .unwrap();
        let slot = &reader.images[&reader.href][&image];
        assert_eq!(slot.width, 80.0);
        assert_eq!(slot.height, 800.0);
        assert_eq!(reader.images[&reader.href].len(), 24);
        assert!(
            reader.images[&reader.href]
                .values()
                .all(|s| s.asset.is_none())
        );
        assert!(!slot.failed);
    });
}

#[gpui::test]
fn empty_edge_sections_do_not_add_blank_pages(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    super::super::tests::write_book(
        &path,
        "3.0",
        "",
        &[
            ("first.xhtml", "<html><body/></html>"),
            (
                "c.xhtml",
                "<html><body><p>The only readable page.</p></body></html>",
            ),
            ("last.xhtml", "<html><body/></html>"),
        ],
        &[],
    );
    let (reader, cx) =
        cx.add_window_view(|window, cx| Reader::new(path, "fixture".into(), window, cx));
    settle(&reader, cx);
    let location = reader.update(cx, |reader, _| {
        assert_eq!(reader.href, "/book/c.xhtml");
        reader.selection = Some(reader.local_selection(
            &reader.href,
            ContentPoint::default(),
            ContentPoint {
                block: 0,
                offset: 3,
            },
        ));
        reader.anchor
    });
    cx.dispatch_action(EpubPrevious);
    settle(&reader, cx);
    cx.dispatch_action(EpubNext);
    settle(&reader, cx);
    reader.update(cx, |reader, _| {
        assert_eq!(reader.href, "/book/c.xhtml");
        assert_eq!(reader.anchor, location);
        assert!(reader.selection.is_some());
    });
    cx.dispatch_action(EpubEnd);
    settle(&reader, cx);
    reader.update(cx, |reader, _| assert_eq!(reader.href, "/book/c.xhtml"));
    cx.dispatch_action(EpubBeginning);
    settle(&reader, cx);
    reader.update(cx, |reader, _| assert_eq!(reader.href, "/book/c.xhtml"));
}

#[gpui::test]
fn window_wheel_paging_clamps_boundaries_and_skips_empty_sections(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    fixture(&path);
    let (reader, cx) =
        cx.add_window_view(|window, cx| Reader::new(path, "fixture".into(), window, cx));
    // Incremental navigation may need successive frames, which the test
    // platform does not schedule through run_until_parked alone.
    settle(&reader, cx);
    assert_eq!(
        cx.window_title().as_deref(),
        Some("Reader fixture — Explorer")
    );
    let body = cx.debug_bounds("epub-body").unwrap();
    let start = reader.update(cx, |reader, _| {
        assert!(reader.error.is_none(), "{:?}", reader.error);
        reader.anchor
    });
    cx.simulate_event(ScrollWheelEvent {
        position: body.center(),
        delta: ScrollDelta::Lines(point(0.0, -ordinary_lines_per_notch())),
        ..Default::default()
    });
    settle(&reader, cx);
    reader.update(cx, |reader, _| {
        assert_eq!(reader.page_index, 1);
        assert!(reader.anchor > start);
    });
    reader.update(cx, |reader, cx| {
        reader.active = Panel::Contents;
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, app| {
        window.refresh();
        let _ = window.draw(app);
    });
    let popup = cx.debug_bounds("epub-chapter-popup").unwrap();
    cx.simulate_event(ScrollWheelEvent {
        position: popup.center(),
        delta: ScrollDelta::Lines(point(0.0, -ordinary_lines_per_notch())),
        ..Default::default()
    });
    settle(&reader, cx);
    reader.update(cx, |reader, _| assert_eq!(reader.page_index, 1));
    cx.simulate_event(ScrollWheelEvent {
        position: body.origin + point(body.size.width - px(20.0), px(20.0)),
        delta: ScrollDelta::Lines(point(0.0, -ordinary_lines_per_notch())),
        ..Default::default()
    });
    settle(&reader, cx);
    reader.update(cx, |reader, cx| {
        assert_eq!(reader.page_index, 2);
        if reader.active == Panel::Contents {
            reader.active = Panel::None;
        }
        cx.notify();
    });
    cx.dispatch_action(EpubBeginning);
    settle(&reader, cx);
    reader.update(cx, |reader, _| {
        assert_eq!(reader.page_index, 0);
        reader.selection = Some(reader.local_selection(
            &reader.href,
            ContentPoint::default(),
            ContentPoint {
                block: 0,
                offset: 4,
            },
        ));
    });
    cx.dispatch_action(EpubPrevious);
    settle(&reader, cx);
    reader.update(cx, |reader, _| {
        assert_eq!(reader.anchor, start);
        assert!(reader.selection.is_some(), "boundary must do nothing");
    });
    cx.dispatch_action(EpubEnd);
    settle(&reader, cx);
    let last = reader.update(cx, |reader, _| {
        assert_eq!(reader.href, "/book/second.xhtml");
        let page = reader.current_page.as_ref().unwrap();
        assert_eq!(page.end.block, reader.chapters[&reader.href].blocks.len());
        reader.anchor
    });
    cx.dispatch_action(EpubNext);
    settle(&reader, cx);
    reader.update(cx, |reader, _| assert_eq!(reader.anchor, last));
    reader.update(cx, |reader, cx| {
        reader.open_section("/book/second.xhtml".into(), PageRequest::Index(0), None, cx)
    });
    settle(&reader, cx);
    reader.update(cx, |reader, cx| reader.turn(-3, cx));
    settle(&reader, cx);
    reader.update(cx, |reader, _| {
        assert_eq!(reader.href, "/book/first.xhtml");
        let count = reader.layouts[&reader.href].starts.len();
        assert_eq!(reader.page_index, count - 3);
    });
}

#[gpui::test]
fn links_reflow_themes_and_cached_page_turns_preserve_locations(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    fixture(&path);
    let (reader, cx) =
        cx.add_window_view(|window, cx| Reader::new(path, "fixture".into(), window, cx));
    // Incremental pagination can span native frames, which the test platform
    // does not schedule. Finish each operation before inspecting its page.
    settle(&reader, cx);
    cx.dispatch_action(EpubNext);
    settle(&reader, cx);
    let location = reader.update(cx, |reader, _| Location {
        href: reader.href.clone(),
        point: reader.anchor,
        ..Location::default()
    });
    reader.update(cx, |reader, cx| {
        reader.follow_link("/book/notes.xhtml#note".into(), cx)
    });
    settle(&reader, cx);
    reader.update(cx, |reader, _| assert_eq!(reader.href, "/book/notes.xhtml"));
    cx.dispatch_action(EpubBack);
    settle(&reader, cx);
    reader.update(cx, |reader, _| {
        assert_eq!(reader.href, location.href);
        assert_eq!(reader.anchor, location.point);
    });
    reader.update(cx, |reader, cx| reader.change_font(2, cx));
    settle(&reader, cx);
    reader.update(cx, |reader, _| assert_eq!(reader.anchor, location.point));
    cx.simulate_resize(size(px(480.0), px(400.0)));
    settle(&reader, cx);
    reader.update(cx, |reader, _| assert_eq!(reader.anchor, location.point));
    cx.simulate_resize(size(px(1200.0), px(900.0)));
    settle(&reader, cx);
    reader.update(cx, |reader, _| assert_eq!(reader.anchor, location.point));
    let old_page = reader.update(cx, |reader, cx| {
        assert!(reader.error.is_none(), "{:?}", reader.error);
        assert!(reader.request.is_none());
        let page = reader.current_page.clone().unwrap();
        let layout = &reader.layouts[&reader.href];
        assert_eq!(layout.preferences, reader.preferences);
        assert_eq!(layout.starts[reader.page_index], page.start);
        reader.toggle_theme(cx);
        page
    });
    settle(&reader, cx);
    reader.update(cx, |reader, _| {
        assert_eq!(reader.current_page.as_ref().unwrap().start, old_page.start);
        assert_eq!(reader.current_page.as_ref().unwrap().end, old_page.end);
    });
    // A page turn must work after the archive is removed: no file read or
    // chapter parse is needed for cached content.
    std::fs::remove_file(dir.path().join("book.epub")).unwrap_or(());
    cx.dispatch_action(EpubNext);
    settle(&reader, cx);
    reader.update(cx, |reader, _| {
        assert!(reader.error.is_none());
        assert_eq!(reader.current_page.as_ref().unwrap().start, old_page.end);
    });
}

#[gpui::test]
fn reopening_and_multiple_windows_share_saved_positions_and_preferences(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    fixture(&path);
    let other_path = dir.path().join("other.epub");
    super::super::tests::write_book(
        &other_path,
        "3.0",
        "",
        &[(
            "other.xhtml",
            "<html><body><p>A different book.</p></body></html>",
        )],
        &[],
    );
    let location = {
        let (reader, visual_cx) = cx
            .add_window_view(|window, cx| Reader::new(path.clone(), "fixture".into(), window, cx));
        visual_cx.dispatch_action(EpubNext);
        settle(&reader, visual_cx);
        reader.update(visual_cx, |reader, cx| {
            reader.change_font(2, cx);
            reader.toggle_theme(cx);
        });
        settle(&reader, visual_cx);
        let location = reader.update(visual_cx, |reader, _| Location {
            href: reader.href.clone(),
            point: reader.anchor,
            ..Location::default()
        });
        visual_cx.update(|window, _| window.remove_window());
        location
    };
    {
        let (reader, visual_cx) =
            cx.add_window_view(|window, cx| Reader::new(other_path, "other".into(), window, cx));
        settle(&reader, visual_cx);
        reader.update(visual_cx, |reader, _| {
            assert_eq!(reader.anchor, ContentPoint::default());
            assert_eq!(reader.preferences.font_size, 22);
            assert!(reader.preferences.light);
        });
        visual_cx.dispatch_action(EpubEnd);
        settle(&reader, visual_cx);
    }
    let (reader, visual_cx) =
        cx.add_window_view(|window, cx| Reader::new(path, "reopened".into(), window, cx));
    visual_cx.simulate_resize(size(px(480.0), px(400.0)));
    settle(&reader, visual_cx);
    reader.update(visual_cx, |reader, _| {
        assert_eq!(reader.href, location.href);
        assert_eq!(reader.anchor, location.point);
        assert_eq!(reader.preferences.font_size, 22);
        assert!(reader.preferences.light);
    });
}

#[gpui::test]
fn dragging_selects_visible_text_and_copy_uses_the_clipboard(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    fixture(&path);
    let (reader, cx) =
        cx.add_window_view(|window, cx| Reader::new(path, "fixture".into(), window, cx));
    let bounds = cx.debug_bounds("epub-body").unwrap();
    let geometry = PageGeometry::with_width(
        f32::from(bounds.size.width),
        f32::from(bounds.size.height),
        900.0,
    );
    let (a, b) = reader.update(cx, |reader, _| {
        let PageItem::Text { line, x, y, .. } = &reader.current_page.as_ref().unwrap().items[0]
        else {
            panic!()
        };
        let origin =
            bounds.origin + point(px(geometry.margin_x + x), px(geometry.margin_y + y + 8.0));
        (origin, origin + point(line.x_for_index(10), px(0.0)))
    });
    cx.simulate_mouse_down(a, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(b, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(b, MouseButton::Left, Modifiers::default());
    cx.dispatch_action(EpubCopy);
    cx.run_until_parked();
    assert_eq!(
        cx.read_from_clipboard().unwrap().text().as_deref(),
        Some("A readable")
    );
    cx.dispatch_action(EpubNext);
    cx.run_until_parked();
    reader.update(cx, |reader, _| assert!(reader.selection.is_none()));
}

#[gpui::test]
fn cover_pages_fit_navigate_and_resume_without_skipping_front_matter(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    for (name, mime, bytes) in [
        (
            "cover.svg",
            "image/svg+xml",
            super::super::tests::COVER_SVG.to_vec(),
        ),
        ("cover.png", "image/png", super::super::tests::cover_png()),
    ] {
        let path = dir.path().join(format!("{name}.epub"));
        super::super::tests::write_book(
            &path,
            "3.0",
            "",
            &[
                ("title.xhtml", "<html><body><p>Title page</p></body></html>"),
                ("text.xhtml", "<html><body><p>Main text</p></body></html>"),
            ],
            &[(name, mime, &bytes)],
        );
        {
            let (reader, visual_cx) = cx.add_window_view(|window, cx| {
                Reader::new(path.clone(), "cover".into(), window, cx)
            });
            visual_cx.simulate_resize(size(px(1600.0), px(900.0)));
            settle(&reader, visual_cx);
            let body = visual_cx.debug_bounds("epub-body").unwrap();
            let geometry =
                PageGeometry::new(f32::from(body.size.width), f32::from(body.size.height));
            reader.update(visual_cx, |reader, _| {
                assert_eq!(reader.href, "explorer:epub-cover");
                assert!(reader.at_boundary(false));
                assert!(!reader.at_boundary(true));
                let PageItem::Image {
                    x,
                    y,
                    width,
                    height,
                    asset,
                    ..
                } = &reader.current_page.as_ref().unwrap().items[0]
                else {
                    panic!()
                };
                assert!(asset.is_some());
                assert!((*width / *height - 2.0 / 3.0).abs() < 0.001);
                assert_eq!(*width, 400.0);
                assert_eq!(*height, 600.0);
                assert_eq!(*x, (geometry.width - width) * 0.5);
                assert_eq!(*y, (geometry.height - height) * 0.5);
            });
            visual_cx.update(|window, _| window.remove_window());
        }
        {
            let (reader, visual_cx) = cx.add_window_view(|window, cx| {
                Reader::new(path.clone(), "reopened".into(), window, cx)
            });
            settle(&reader, visual_cx);
            reader.update(visual_cx, |reader, _| {
                assert_eq!(reader.href, "explorer:epub-cover")
            });
            let body = visual_cx.debug_bounds("epub-body").unwrap();
            visual_cx.simulate_event(ScrollWheelEvent {
                position: body.center(),
                delta: ScrollDelta::Lines(point(0.0, -ordinary_lines_per_notch())),
                ..Default::default()
            });
            settle(&reader, visual_cx);
            reader.update(visual_cx, |reader, _| {
                assert_eq!(reader.href, "/book/title.xhtml")
            });
            visual_cx.dispatch_action(EpubPrevious);
            settle(&reader, visual_cx);
            reader.update(visual_cx, |reader, _| {
                assert_eq!(reader.href, "explorer:epub-cover")
            });
            visual_cx.dispatch_action(EpubNext);
            settle(&reader, visual_cx);
            visual_cx.dispatch_action(EpubNext);
            settle(&reader, visual_cx);
            reader.update(visual_cx, |reader, _| {
                assert_eq!(reader.href, "/book/text.xhtml")
            });
            visual_cx.dispatch_action(EpubBeginning);
            settle(&reader, visual_cx);
            reader.update(visual_cx, |reader, _| {
                assert_eq!(reader.href, "explorer:epub-cover")
            });
            visual_cx.dispatch_action(EpubEnd);
            settle(&reader, visual_cx);
            reader.update(visual_cx, |reader, cx| {
                assert_eq!(reader.href, "/book/text.xhtml");
                let href = reader.book.as_ref().unwrap().toc[0].target.clone().unwrap();
                reader.follow_link(href, cx);
            });
            settle(&reader, visual_cx);
            reader.update(visual_cx, |reader, _| {
                assert_eq!(reader.href, "explorer:epub-cover")
            });
            visual_cx.dispatch_action(EpubBack);
            settle(&reader, visual_cx);
            reader.update(visual_cx, |reader, _| {
                assert_eq!(reader.href, "/book/text.xhtml")
            });
            visual_cx.update(|window, _| window.remove_window());
        }
        let (reader, visual_cx) =
            cx.add_window_view(|window, cx| Reader::new(path, "resumed".into(), window, cx));
        settle(&reader, visual_cx);
        reader.update(visual_cx, |reader, _| {
            assert_eq!(reader.href, "/book/text.xhtml")
        });
        visual_cx.update(|window, _| window.remove_window());
    }
}

#[gpui::test]
fn svg_wrapped_covers_fit_resize_navigate_and_resume(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    let png = super::super::tests::cover_png();
    write_svg_cover_book(
        &path,
        "../images/cover.png",
        &[("images/cover.png", "image/png", &png)],
    );
    let (reader, visual_cx) =
        cx.add_window_view(|window, cx| Reader::new(path.clone(), "SVG cover".into(), window, cx));
    for dimensions in [size(px(1600.0), px(900.0)), size(px(480.0), px(400.0))] {
        visual_cx.simulate_resize(dimensions);
        settle(&reader, visual_cx);
        let body = visual_cx.debug_bounds("epub-body").unwrap();
        let geometry = PageGeometry::new(f32::from(body.size.width), f32::from(body.size.height));
        reader.update(visual_cx, |reader, _| {
            assert_eq!(reader.href, "/book/front/cover.xhtml");
            let PageItem::Image {
                width,
                height,
                asset,
                ..
            } = &reader.current_page.as_ref().unwrap().items[0]
            else {
                panic!()
            };
            assert!(
                *width <= geometry.width && *height <= geometry.height,
                "image {width}x{height}, geometry {geometry:?}, cached {:?}",
                reader
                    .layouts
                    .get(&reader.href)
                    .map(|layout| layout.geometry)
            );
            assert!((*width / *height - 800.0 / 1224.0).abs() < 0.001);
            assert_red_cover(asset.as_ref().unwrap());
        });
    }
    visual_cx.dispatch_action(EpubNext);
    settle(&reader, visual_cx);
    reader.update(visual_cx, |reader, _| {
        assert_eq!(reader.href, "/book/title.xhtml")
    });
    visual_cx.dispatch_action(EpubPrevious);
    settle(&reader, visual_cx);
    reader.update(visual_cx, |reader, _| {
        assert_eq!(reader.href, "/book/front/cover.xhtml")
    });
    visual_cx.dispatch_action(EpubNext);
    settle(&reader, visual_cx);
    visual_cx.update(|window, _| window.remove_window());
    let (reader, visual_cx) =
        cx.add_window_view(|window, cx| Reader::new(path, "Resumed SVG cover".into(), window, cx));
    settle(&reader, visual_cx);
    reader.update(visual_cx, |reader, _| {
        assert_eq!(reader.href, "/book/title.xhtml")
    });
    visual_cx.dispatch_action(EpubBeginning);
    settle(&reader, visual_cx);
    reader.update(visual_cx, |reader, _| {
        assert_eq!(reader.href, "/book/front/cover.xhtml")
    });
    visual_cx.update(|window, _| window.remove_window());
}

#[gpui::test]
fn broken_cover_images_fall_through_to_text_and_home_stays_usable(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    let missing = svg_cover("missing.png");
    let corrupt = svg_cover("broken.png");
    let png = super::super::tests::cover_png();
    for (name, mime, bytes) in [
        ("cover.png", "image/png", b"broken image".as_slice()),
        ("cover.svg", "image/svg+xml", b"broken image".as_slice()),
        ("cover.svg", "image/svg+xml", missing.as_bytes()),
        ("cover.svg", "image/svg+xml", corrupt.as_bytes()),
    ] {
        let path = dir.path().join(format!("{name}.epub"));
        super::super::tests::write_book(
            &path,
            "3.0",
            "",
            &[("text.xhtml", "<html><body><p>Main text</p></body></html>")],
            &[(name, mime, bytes), ("broken.png", "image/png", &png[..33])],
        );
        let (reader, visual_cx) =
            cx.add_window_view(|window, cx| Reader::new(path, "broken cover".into(), window, cx));
        settle(&reader, visual_cx);
        reader.update(visual_cx, |reader, _| {
            assert_eq!(reader.href, "/book/text.xhtml");
            assert!(reader.error.is_none());
            assert!(reader.at_boundary(false));
        });
        visual_cx.dispatch_action(EpubBeginning);
        settle(&reader, visual_cx);
        reader.update(visual_cx, |reader, cx| {
            assert_eq!(reader.href, "/book/text.xhtml");
            reader.follow_link("explorer:epub-cover".into(), cx);
        });
        settle(&reader, visual_cx);
        reader.update(visual_cx, |reader, _| {
            assert_eq!(reader.href, "/book/text.xhtml");
            assert!(reader.error.is_none());
        });
        visual_cx.update(|window, _| window.remove_window());
    }
}

#[gpui::test]
fn justified_selection_and_links_follow_expanded_glyph_positions(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    let prose = format!(
        "<html><body><p>café <b>bold</b> <a href='notes.xhtml#note'>linked words</a> {}</p></body></html>",
        "More readable prose. ".repeat(100)
    );
    super::super::tests::write_book(
        &path,
        "3.0",
        "",
        &[("text.xhtml", &prose)],
        &[(
            "notes.xhtml",
            "application/xhtml+xml",
            b"<html><body><p id='note'>A note</p></body></html>",
        )],
    );
    let (reader, visual_cx) =
        cx.add_window_view(|window, cx| Reader::new(path, "justified".into(), window, cx));
    visual_cx.simulate_resize(size(px(1600.0), px(900.0)));
    settle(&reader, visual_cx);
    let bounds = visual_cx.debug_bounds("epub-body").unwrap();
    let geometry = PageGeometry::with_width(
        f32::from(bounds.size.width),
        f32::from(bounds.size.height),
        900.0,
    );
    let (a, b, link) = reader.update(visual_cx, |reader, _| {
        let page = reader.current_page.as_ref().unwrap();
        let PageItem::Text { line, x, y, .. } = &page.items[0] else {
            panic!()
        };
        assert_eq!(line.width, px(900.0));
        let origin =
            bounds.origin + point(px(geometry.margin_x + x), px(geometry.margin_y + y + 8.0));
        let end = "café bold linked words".len();
        let link = origin + point(line.x_for_index("café bold ".len()) + px(1.0), px(0.0));
        assert_eq!(
            link_at(
                page,
                &reader.chapters[&reader.href],
                link - bounds.origin - point(px(geometry.margin_x), px(geometry.margin_y))
            ),
            Some("/book/notes.xhtml#note".into())
        );
        (origin, origin + point(line.x_for_index(end), px(0.0)), link)
    });
    visual_cx.simulate_mouse_down(a, MouseButton::Left, Modifiers::default());
    visual_cx.simulate_mouse_move(b, MouseButton::Left, Modifiers::default());
    visual_cx.simulate_mouse_up(b, MouseButton::Left, Modifiers::default());
    visual_cx.dispatch_action(EpubCopy);
    visual_cx.run_until_parked();
    assert_eq!(
        visual_cx.read_from_clipboard().unwrap().text().as_deref(),
        Some("café bold linked words")
    );
    visual_cx.simulate_click(link, Modifiers::default());
    settle(&reader, visual_cx);
    reader.update(visual_cx, |reader, _| {
        assert_eq!(reader.href, "/book/notes.xhtml")
    });
}

#[gpui::test]
fn settings_and_keyboard_contents_preserve_reading_positions(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    cx.update(|cx| cx.bind_keys(crate::app::platform_key_bindings()));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    fixture(&path);
    let (reader, visual) =
        cx.add_window_view(|window, cx| Reader::new(path, "Settings".into(), window, cx));
    settle(&reader, visual);
    visual.dispatch_action(EpubNext);
    settle(&reader, visual);
    let original = reader.update(visual, |reader, _| reader.anchor);
    visual.update(|window, cx| {
        reader.update(cx, |reader, cx| {
            reader.control(Control::Sans, window, cx);
            reader.control(Control::Spacing(2), window, cx);
            reader.control(Control::Width(-200), window, cx);
            reader.control(Control::Alignment, window, cx);
        })
    });
    settle(&reader, visual);
    reader.update(visual, |reader, _| {
        assert_eq!(reader.anchor, original);
        assert!(!reader.preferences.sans);
        assert_eq!(reader.preferences.line_spacing, 18);
        assert_eq!(reader.preferences.reading_width, 700);
        assert!(!reader.preferences.justify);
    });
    visual.dispatch_action(EpubContents);
    visual.run_until_parked();
    assert!(visual.debug_bounds("epub-chapter-popup").is_some());
    visual.simulate_keystrokes("down enter");
    settle(&reader, visual);
    reader.update(visual, |reader, _| {
        assert!(reader.active != Panel::Contents);
        assert!(!reader.history.is_empty());
    });
    visual.dispatch_action(EpubBack);
    settle(&reader, visual);
    reader.update(visual, |reader, _| assert_eq!(reader.anchor, original));
    visual.dispatch_action(EpubSettings);
    visual.simulate_resize(size(px(360.0), px(240.0)));
    settle(&reader, visual);
    let popup = visual.debug_bounds("epub-reading-settings").unwrap();
    assert!(popup.top() >= px(0.0));
    assert!(popup.left() >= px(0.0));
    assert!(popup.right() <= px(360.0));
    visual.dispatch_action(EpubDismiss);
    reader.update(visual, |reader, _| {
        assert!(reader.active != Panel::Settings)
    });
}

#[gpui::test]
fn native_search_input_results_and_return_keep_the_original_passage(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    cx.update(|cx| cx.bind_keys(crate::app::platform_key_bindings()));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("search.epub");
    super::super::tests::write_book(
        &path,
        "3.0",
        "",
        &[
            (
                "a.xhtml",
                "<html><body><p>Original passage.</p></body></html>",
            ),
            (
                "b.xhtml",
                "<html><body><p>A café in a different chapter.</p></body></html>",
            ),
        ],
        &[],
    );
    let (reader, visual) =
        cx.add_window_view(|window, cx| Reader::new(path, "Search".into(), window, cx));
    settle(&reader, visual);
    visual.run_until_parked();
    let original = reader.update(visual, |reader, _| reader.location());
    visual.dispatch_action(EpubFind);
    visual.simulate_input("CAFÉ");
    visual.run_until_parked();
    visual
        .executor()
        .advance_clock(std::time::Duration::from_millis(150));
    visual.run_until_parked();
    reader.update(visual, |reader, cx| {
        assert_eq!(reader.input.read(cx).text.content, "CAFÉ");
    });
    reader.update(visual, |reader, _| {
        assert_eq!(reader.search_results.len(), 1)
    });
    visual.simulate_keystrokes("enter");
    settle(&reader, visual);
    reader.update(visual, |reader, _| {
        assert_eq!(reader.href, "/book/b.xhtml");
        assert!(reader.search_highlight.is_some());
    });
    visual.update(|window, cx| {
        reader.update(cx, |reader, cx| reader.control(Control::Return, window, cx))
    });
    settle(&reader, visual);
    reader.update(visual, |reader, _| {
        assert_eq!(reader.href, original.href);
        assert_eq!(reader.anchor, original.point);
        assert!(reader.search_highlight.is_none());
    });
}

#[gpui::test]
fn named_bookmarks_and_note_previews_keep_the_reader_at_its_passage(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    cx.update(|cx| cx.bind_keys(crate::app::platform_key_bindings()));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.epub");
    super::super::tests::write_book(&path,"3.0","",&[("c.xhtml",r##"<html xmlns:epub="http://www.idpf.org/2007/ops"><body><p>Read <a epub:type="noteref" href="notes.xhtml#n">1</a> here.</p><p>More prose.</p></body></html>"##)],&[("notes.xhtml","application/xhtml+xml",br#"<html xmlns:epub="http://www.idpf.org/2007/ops"><body><aside epub:type="footnote" id="n" style="display:none"><p>The full note.</p><p>Second paragraph.</p></aside></body></html>"#)]);
    let (reader, visual) =
        cx.add_window_view(|window, cx| Reader::new(path.clone(), "Notes".into(), window, cx));
    settle(&reader, visual);
    let original = reader.update(visual, |reader, _| reader.location());
    visual.dispatch_action(EpubBookmark);
    visual.simulate_input("My passage");
    visual.simulate_keystrokes("enter");
    reader.update(visual, |reader, cx| {
        let bookmarks = state::bookmarks(cx, &reader.key);
        assert_eq!(bookmarks.len(), 1);
        assert_eq!(bookmarks[0].name, "My passage");
        assert!(!bookmarks[0].location.quote.is_empty());
    });
    visual.run_until_parked();
    let bounds = visual.debug_bounds("epub-body").unwrap();
    let link = reader.update(visual, |reader, _| {
        let geometry = reader.layouts[&reader.href].geometry;
        let PageItem::Text { line, x, y, .. } = &reader.current_page.as_ref().unwrap().items[0]
        else {
            panic!()
        };
        bounds.origin
            + point(
                px(geometry.margin_x + x) + line.x_for_index(5) + px(1.0),
                px(geometry.margin_y + y + 8.0),
            )
    });
    visual.simulate_click(link, Modifiers::default());
    visual.run_until_parked();
    reader.update(visual, |reader, _| {
        assert_eq!(reader.href, original.href);
        assert_eq!(reader.anchor, original.point);
        let text = &reader.note.as_ref().unwrap().1;
        assert!(text.contains("The full note.") && text.contains("Second paragraph."));
    });
    visual.dispatch_action(EpubDismiss);
    visual.update(|window, _| window.remove_window());
    let (reopened, visual) =
        cx.add_window_view(|window, cx| Reader::new(path, "Reopened".into(), window, cx));
    settle(&reopened, visual);
    reopened.update(visual, |reader, cx| {
        assert_eq!(state::bookmarks(cx, &reader.key).len(), 1);
        assert_eq!(reader.anchor, original.point);
    });
}

#[test]
fn double_click_selection_handles_unicode_and_word_boundaries() {
    let chapter = super::super::book::parse_chapter(
        "<html><body><p>one café two</p></body></html>",
        "c",
        &AtomicBool::new(false),
    )
    .unwrap();
    let (a, b) = word_selection(
        &chapter,
        ContentPoint {
            block: 0,
            offset: 6,
        },
    )
    .unwrap();
    assert_eq!(selected_text(&chapter, a, b), "café");
}
#[gpui::test]
fn tab_enter_and_space_activate_controls_without_turning_twice(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    cx.update(|cx| cx.bind_keys(crate::app::platform_key_bindings()));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("keyboard.epub");
    fixture(&path);
    let (reader, visual) =
        cx.add_window_view(|window, cx| Reader::new(path, "Keyboard".into(), window, cx));
    settle(&reader, visual);
    visual.simulate_keystrokes("tab tab tab tab tab tab enter");
    settle(&reader, visual);
    reader.update(visual, |reader, _| assert_eq!(reader.page_index, 1));
    visual.simulate_keystrokes("space");
    settle(&reader, visual);
    reader.update(visual, |reader, _| assert_eq!(reader.page_index, 2));
    visual.update(|window, cx| reader.update(cx, |reader, _| reader.focus_handle.focus(window)));
    visual.dispatch_action(EpubFullscreen);
    visual.run_until_parked();
    reader.update(visual, |reader, _| assert!(reader.fullscreen));
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    reader.update(visual, |reader, _| assert!(!reader.fullscreen));
}

#[gpui::test]
fn broken_sections_can_retry_skip_and_return_to_reading(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("broken.epub");
    super::super::tests::write_book(
        &path,
        "3.0",
        "",
        &[
            ("a.xhtml", "<html><body><p>Before</p></body></html>"),
            ("b.xhtml", "<html><body><p>Broken"),
            ("c.xhtml", "<html><body><p>After</p></body></html>"),
        ],
        &[],
    );
    let (reader, visual) =
        cx.add_window_view(|window, cx| Reader::new(path, "Recovery".into(), window, cx));
    settle(&reader, visual);
    reader.update(visual, |reader, cx| {
        reader.follow_link("/book/b.xhtml".into(), cx)
    });
    visual.run_until_parked();
    reader.update(visual, |reader, _| {
        assert!(reader.error.is_some());
        assert_eq!(reader.heading(), "Section 2");
    });
    visual.update(|window, cx| {
        reader.update(cx, |reader, cx| {
            reader.control(Control::Retry, window, cx);
            assert!(reader.error.is_none());
        })
    });
    visual.run_until_parked();
    reader.update(visual, |reader, _| assert!(reader.error.is_some()));
    visual.update(|window, cx| {
        reader.update(cx, |reader, cx| reader.control(Control::Skip, window, cx))
    });
    settle(&reader, visual);
    reader.update(visual, |reader, _| {
        assert_eq!(reader.href, "/book/c.xhtml");
        assert!(reader.error.is_none());
    });
    visual.update(|window, cx| {
        reader.update(cx, |reader, cx| reader.control(Control::Back, window, cx))
    });
    settle(&reader, visual);
    reader.update(visual, |reader, _| {
        assert_eq!(reader.href, "/book/a.xhtml");
        assert!(reader.error.is_none());
    });
}

#[gpui::test]
fn table_hit_testing_uses_both_axes(cx: &mut TestAppContext) {
    let ch = super::super::book::parse_chapter(
        "<table><tr><td>first</td><td>second</td></tr></table>",
        "c",
        &AtomicBool::new(false),
    )
    .unwrap();
    cx.add_empty_window().update(|window, _| {
        let p = super::super::pagination::layout_page(
            &ch,
            ContentPoint::default(),
            PageGeometry::new(600., 400.),
            "Arial",
            20.,
            rgb(0).into(),
            rgb(0).into(),
            &HashMap::new(),
            window,
        )
        .unwrap();
        let PageItem::Text { x, y, .. } = &p.items[1] else {
            panic!()
        };
        assert_eq!(
            hit_point(&p, point(px(*x + 1.), px(*y + 5.)))
                .unwrap()
                .block,
            1
        );
    });
}

#[gpui::test]
fn cancelled_search_forward_go_and_highlights(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    cx.update(|cx| cx.bind_keys(crate::app::platform_key_bindings()));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("go.epub");
    fixture(&path);
    let (reader, visual) = cx.add_window_view(|w, cx| Reader::new(path, "Go".into(), w, cx));
    assert!(finish_page_count(&reader, visual) > 2);
    visual.dispatch_action(EpubFind);
    visual.dispatch_action(EpubDismiss);
    visual.dispatch_action(EpubNext);
    settle(&reader, visual);
    reader.update(visual, |r, _| {
        assert!(r.search_return.is_none());
        assert_eq!(r.page_index, 1);
    });
    visual.dispatch_action(super::super::EpubGo);
    visual.simulate_input("3");
    visual.simulate_keystrokes("enter");
    settle(&reader, visual);
    reader.update(visual, |r, _| assert_eq!(r.page_index, 2));
    visual.dispatch_action(EpubBack);
    settle(&reader, visual);
    reader.update(visual, |r, _| assert_eq!(r.page_index, 1));
    visual.dispatch_action(super::super::EpubForward);
    settle(&reader, visual);
    visual.update(|w, cx| {
        reader.update(cx, |r, cx| {
            assert_eq!(r.page_index, 2);
            r.extend_selection(true, cx);
            r.tool(Tool::Annotate, w, cx);
        })
    });
    visual.simulate_input("Example note");
    visual.simulate_keystrokes("enter");
    settle(&reader, visual);
    reader.update(visual, |r, cx| {
        assert_eq!(
            state::data(cx, &r.key).unwrap().annotations[0].note,
            "Example note"
        );
        assert_eq!(r.marks(&r.href, cx).len(), 1);
    });
}

#[gpui::test]
fn spread_scroll_and_theme_reuse_semantic_positions(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("modes.epub");
    fixture(&path);
    let (reader, visual) = cx.add_window_view(|w, cx| Reader::new(path, "Modes".into(), w, cx));
    visual.simulate_resize(size(px(1100.), px(740.)));
    let total = finish_page_count(&reader, visual);
    reader.update(visual, |r, cx| {
        r.toggle_theme(cx);
        assert_eq!(r.layouts[&r.href].starts.len(), total);
        r.preferences.mode = ReadingMode::Spread;
        r.apply_preferences(cx);
    });
    finish_page_count(&reader, visual);
    reader.update(visual, |r, cx| {
        assert!(r.spread);
        assert_eq!(
            r.current_page.as_ref().unwrap().end,
            r.layouts[&r.href].starts[2]
        );
        r.turn(1, cx);
    });
    settle(&reader, visual);
    let anchor = reader.update(visual, |r, cx| {
        assert_eq!(r.page_index, 2);
        r.preferences.mode = ReadingMode::Continuous;
        r.apply_preferences(cx);
        r.anchor
    });
    finish_page_count(&reader, visual);
    reader.update(visual, |r, cx| {
        assert_eq!(r.anchor, anchor);
        r.scroll(ScrollDelta::Pixels(point(px(0.), px(-33.))), cx);
        assert!(r.scroll_y >= 33.);
    });
    settle(&reader, visual);
    reader.update(visual, |r, _| {
        assert!(
            r.current_page
                .as_ref()
                .unwrap()
                .items
                .iter()
                .any(|it| matches!(it,PageItem::Text{y,..} if *y<0.))
        )
    });
    reader.update(visual, |r, cx| {
        r.scroll(ScrollDelta::Pixels(point(px(0.), px(-180.))), cx)
    });
    settle(&reader, visual);
    let top = reader.update(visual, |r, cx| {
        assert!(r.anchor > anchor);
        let top = r.anchor;
        r.preferences.mode = ReadingMode::Paged;
        r.apply_preferences(cx);
        top
    });
    settle(&reader, visual);
    reader.update(visual, |r, _| {
        let p = r.current_page.as_ref().unwrap();
        assert!(p.start <= top && top < p.end);
    });
}

#[gpui::test]
fn large_contents_jump_and_scrub_do_not_reset_the_passage(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    cx.update(|cx| cx.bind_keys(crate::app::platform_key_bindings()));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("toc.epub");
    let names = (0..250).map(|i| format!("c{i}.xhtml")).collect::<Vec<_>>();
    let chapters = names
        .iter()
        .map(|n| (n.as_str(), "<html><body><p>One line.</p></body></html>"))
        .collect::<Vec<_>>();
    super::super::tests::write_book(&path, "3.0", "", &chapters, &[]);
    let (reader, visual) = cx.add_window_view(|w, cx| Reader::new(path, "Long".into(), w, cx));
    settle(&reader, visual);
    visual.dispatch_action(EpubContents);
    visual.dispatch_action(EpubEnd);
    visual.run_until_parked();
    assert!(visual.debug_bounds("epub-toc-249").is_some());
    visual.simulate_keystrokes("enter");
    settle(&reader, visual);
    reader.update(visual, |r, _| assert!(r.href.ends_with("c249.xhtml")));
    visual.dispatch_action(super::super::EpubGo);
    visual.simulate_input("50%");
    visual.simulate_keystrokes("enter");
    settle(&reader, visual);
    reader.update(visual, |r, _| {
        assert_eq!(
            r.index.as_ref().unwrap().progress(&r.href, r.anchor),
            Some(50)
        )
    });
}

#[gpui::test]
fn rapid_resizing_and_panel_switches_preserve_the_target(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    cx.update(|cx| cx.bind_keys(crate::app::platform_key_bindings()));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("switching.epub");
    fixture(&path);
    let (reader, visual) = cx.add_window_view(|w, cx| Reader::new(path, "Switching".into(), w, cx));
    settle(&reader, visual);
    reader.update(visual, |r, cx| r.turn(2, cx));
    settle(&reader, visual);
    let anchor = reader.update(visual, |r, _| r.anchor);
    for i in 0..12 {
        visual.simulate_resize(size(px(410. + (i % 4) as f32 * 180.), px(600.)));
        reader.update(visual, |r, cx| {
            r.preferences.font_size = 16 + i;
            r.apply_preferences(cx);
        });
        visual.dispatch_action(EpubFind);
        visual.dispatch_action(EpubBookmark);
        visual.dispatch_action(EpubContents);
        visual.dispatch_action(EpubDismiss);
    }
    settle(&reader, visual);
    reader.update(visual, |r, _| {
        assert!(r.active == Panel::None);
        let page = r.current_page.as_ref().unwrap();
        assert!(page.start <= anchor && anchor < page.end);
        assert!(r.error.is_none());
    });
}

#[gpui::test]
#[ignore = "measure GPUI frame work separately from package and index timing"]
fn benchmark_epub_navigation(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("navigation.epub");
    fixture(&path);
    let start = Instant::now();
    let (reader, visual) =
        cx.add_window_view(|w, cx| Reader::new(path, "Navigation".into(), w, cx));
    settle(&reader, visual);
    let open = start.elapsed();
    let count = finish_page_count(&reader, visual);
    assert!(count > 3);
    let mut samples = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    for i in 0..21 {
        for (kind, times) in samples.iter_mut().enumerate() {
            let next = reader.update(visual, |r, _| {
                let next = if r.page_index == 0 { 1 } else { 0 };
                let layout = r.layouts.get_mut(&r.href).unwrap();
                if kind == 1 {
                    layout.pages.clear();
                }
                if kind == 0 {
                    assert!(layout.pages.iter().any(|(index, _)| *index == next));
                }
                next
            });
            let started = Instant::now();
            reader.update(visual, |r, cx| match kind {
                0 | 1 => r.turn(if next == 1 { 1 } else { -1 }, cx),
                2 => r.toggle_theme(cx),
                _ => {
                    let target =
                        r.layouts[&r.href].starts[if i % 2 == 0 { count - 2 } else { count - 1 }];
                    r.layouts.clear();
                    r.request = Some(PageRequest::Anchor(target));
                    cx.notify();
                }
            });
            settle(&reader, visual);
            times.push(started.elapsed());
            if kind == 3 {
                reader.update(visual, |r, cx| {
                    r.request = Some(PageRequest::Index(0));
                    cx.notify();
                });
                finish_page_count(&reader, visual);
            }
        }
    }
    eprintln!("GPUI test window to settled page {open:?}, {count} pages");
    for (label, mut times) in ["cached", "uncached", "theme", "restore"]
        .into_iter()
        .zip(samples)
    {
        times.sort();
        eprintln!("{label} median {:?} p95 {:?}", times[10], times[19]);
    }
}

#[gpui::test]
fn dismiss_cancels_a_pending_jump_between_search_batches(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    cx.update(|cx| cx.bind_keys(crate::app::platform_key_bindings()));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("batches.epub");
    fixture(&path);
    let (reader, visual) = cx.add_window_view(|w, cx| Reader::new(path, "Search".into(), w, cx));
    finish_page_count(&reader, visual);
    visual.dispatch_action(EpubFind);
    visual.simulate_input("readable");
    visual.run_until_parked();
    visual.executor().advance_clock(Duration::from_millis(150));
    visual.run_until_parked();
    reader.update(visual, |r, _| {
        assert_eq!(r.total_matches, 800);
        r.match_cursor = Some(199);
    });
    visual.dispatch_action(super::super::EpubFindNext);
    reader.update(visual, |r, _| assert_eq!(r.pending_match, Some(0)));
    visual.dispatch_action(EpubDismiss);
    visual.run_until_parked();
    visual.executor().advance_clock(Duration::from_millis(150));
    settle(&reader, visual);
    reader.update(visual, |r, _| {
        assert_eq!(r.anchor, ContentPoint::default());
        assert!(r.search_highlight.is_none() && r.search_return.is_none());
        assert_eq!(r.search_options.offset, 200);
        assert_eq!(r.search_results.len(), 200);
    });
}

#[gpui::test]
fn continuous_scroll_keeps_both_sides_of_chapter_seams_interactive(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("seams.epub");
    let long = format!(
        "<html><body><p>{}</p></body></html>",
        "Farther down. ".repeat(500)
    );
    super::super::tests::write_book(
        &path,
        "3.0",
        "",
        &[
            ("one.xhtml", "<html><body><p>First.</p></body></html>"),
            ("empty.xhtml", "<html><body/></html>"),
            (
                "two.xhtml",
                "<html><body><p><a href='one.xhtml'>Second.</a></p></body></html>",
            ),
            ("three.xhtml", &long),
        ],
        &[],
    );
    let (reader, v) = cx.add_window_view(|w, cx| Reader::new(path, "Flow".into(), w, cx));
    v.simulate_resize(size(px(720.), px(550.)));
    settle(&reader, v);
    reader.update(v, |r, cx| {
        r.preferences.mode = ReadingMode::Continuous;
        r.apply_preferences(cx);
    });
    settle(&reader, v);
    v.run_until_parked();
    let seam = v.update(|w, cx| {
        reader.update(cx, |r, cx| {
            assert_eq!(r.href, "/book/one.xhtml");
            assert_eq!(r.flow.after.len(), 2);
            let second = &r.flow.after[0];
            assert_eq!(second.href, "/book/two.xhtml");
            let PageItem::Text { x, y, .. } = &second.page.items[0] else {
                panic!()
            };
            let pos = point(px(x + 1.), px(y + 1.));
            let (href, page) = r.surface_at(pos).unwrap();
            assert_eq!(href, second.href);
            assert_eq!(
                link_at(page, &r.chapters[href], pos).as_deref(),
                Some("/book/one.xhtml")
            );
            let y = *y;
            assert!((20.0..140.0).contains(&y));
            r.selection = Some(r.local_selection(
                href,
                ContentPoint::default(),
                ContentPoint {
                    block: 0,
                    offset: 6,
                },
            ));
            r.use_selection(None, w, cx);
            assert_eq!(cx.read_from_clipboard().unwrap().text().unwrap(), "Second");
            assert!(r.marks(&r.href, cx).is_empty());
            assert_eq!(r.marks("/book/two.xhtml", cx).len(), 1);
            r.scroll(ScrollDelta::Pixels(point(px(0.), px(-y - 9.))), cx);
            y
        })
    });
    settle(&reader, v);
    reader.update(v, |r, cx| {
        assert_eq!(r.href, "/book/two.xhtml");
        assert_eq!(r.scroll_y, 9.);
        assert!(r.history.is_empty());
        assert!(
            matches!(&r.current_page.as_ref().unwrap().items[0], PageItem::Text{y,..} if *y == -9.)
        );
        r.scroll(ScrollDelta::Pixels(point(px(0.), px(15.))), cx);
    });
    settle(&reader, v);
    reader.update(v, |r, cx| {
        assert_eq!(r.href, "/book/one.xhtml");
        assert_eq!(r.scroll_y, seam - 6.);
        assert!(matches!(&r.flow.after[0].page.items[0],PageItem::Text{y,..} if *y==6.));
        r.scroll(ScrollDelta::Pixels(point(px(0.), px(-200.))), cx);
    });
    settle(&reader, v);
    reader.update(v, |r, _| {
        assert_eq!(r.href, "/book/three.xhtml");
        assert!(r.anchor.offset > 0);
    });
}

#[gpui::test]
fn continuous_scrolling_rebuilds_previous_tail_and_stops_at_the_book_edges(
    cx: &mut TestAppContext,
) {
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("reverse.epub");
    fixture(&path);
    let (reader, v) = cx.add_window_view(|w, cx| Reader::new(path, "Reverse".into(), w, cx));
    settle(&reader, v);
    reader.update(v, |r, cx| {
        r.preferences.mode = ReadingMode::Continuous;
        r.apply_preferences(cx);
        r.open_section("/book/second.xhtml".into(), PageRequest::Index(0), None, cx);
    });
    settle(&reader, v);
    reader.update(v, |r, cx| {
        r.layouts.remove("/book/first.xhtml");
        r.scroll(ScrollDelta::Pixels(point(px(0.), px(28.))), cx);
    });
    settle(&reader, v);
    reader.update(v, |r, cx| {
        assert_eq!(r.href, "/book/first.xhtml");
        assert_eq!(r.page_index + 1, r.layouts[&r.href].starts.len());
        assert_eq!(r.flow.after[0].href, "/book/second.xhtml");
        assert!(matches!(&r.flow.after[0].page.items[0],PageItem::Text{y,..} if *y==28.));
        r.scroll(ScrollDelta::Pixels(point(px(0.), px(-28.))), cx);
    });
    settle(&reader, v);
    reader.update(v, |r, _| {
        assert_eq!(r.href, "/book/second.xhtml");
        assert_eq!(r.scroll_y, 0.);
    });
    for _ in 0..12 {
        reader.update(v, |r, cx| r.turn(1, cx));
        settle(&reader, v);
    }
    reader.update(v, |r, cx| {
        assert!(r.at_boundary(true));
        assert!(state::data(cx, &r.key).unwrap().finished);
        r.boundary(false, cx);
    });
    settle(&reader, v);
    reader.update(v, |r, cx| r.turn(-1, cx));
    settle(&reader, v);
    reader.update(v, |r, _| {
        assert_eq!(r.scroll_y, 0.);
        assert!(r.at_boundary(false));
    });
}

#[gpui::test]
#[ignore = "measure continuous chapter transitions in a GPUI test window"]
fn benchmark_epub_continuous_chapters(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scroll.epub");
    let names = (0..48)
        .map(|i| format!("chapter{i}.xhtml"))
        .collect::<Vec<_>>();
    let chapters = names
        .iter()
        .map(|n| {
            (
                n.as_str(),
                "<html><body><p>One short chapter.</p></body></html>",
            )
        })
        .collect::<Vec<_>>();
    super::super::tests::write_book(&path, "3.0", "", &chapters, &[]);
    let (reader, v) = cx.add_window_view(|w, cx| Reader::new(path, "Scroll".into(), w, cx));
    v.simulate_resize(size(px(800.), px(600.)));
    settle(&reader, v);
    reader.update(v, |r, cx| {
        r.preferences.mode = ReadingMode::Continuous;
        r.apply_preferences(cx);
    });
    settle(&reader, v);
    let stride = reader.update(v, |r, _| {
        let PageItem::Text { y, .. } = &r.flow.after[0].page.items[0] else {
            panic!()
        };
        *y
    });
    for forward in [true, false] {
        let mut times = Vec::new();
        for i in 0..30 {
            let start = Instant::now();
            reader.update(v, |r, cx| {
                r.scroll(
                    ScrollDelta::Pixels(point(px(0.), px(if forward { -stride } else { stride }))),
                    cx,
                )
            });
            settle(&reader, v);
            times.push(start.elapsed());
            reader.update(v, |r, _| {
                let expected = if forward { i + 1 } else { 29 - i };
                assert_eq!(r.href, format!("/book/chapter{expected}.xhtml"));
                assert!(r.chapters.len() <= r.flow.after.len() + 3);
            });
        }
        times.sort();
        eprintln!(
            "{} chapter transition median {:?} p95 {:?}",
            if forward { "Forward" } else { "Reverse" },
            times[15],
            times[28]
        );
    }
}

#[gpui::test]
fn continuous_lookahead_loads_images_under_their_own_chapter(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("illustrated.epub");
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(120, 80)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    super::super::tests::write_book(
        &path,
        "3.0",
        "",
        &[
            (
                "start.xhtml",
                "<html><body><p>Introduction</p></body></html>",
            ),
            (
                "diagram.xhtml",
                "<html><body><img src='diagram.png' alt='Map'/></body></html>",
            ),
        ],
        &[("diagram.png", "image/png", png.get_ref())],
    );
    let (reader, v) = cx.add_window_view(|w, cx| Reader::new(path, "Illustrated".into(), w, cx));
    settle(&reader, v);
    reader.update(v, |r, cx| {
        r.preferences.mode = ReadingMode::Continuous;
        r.apply_preferences(cx);
    });
    settle(&reader, v);
    reader.update(v,|r,_|{
        assert_eq!(r.href,"/book/start.xhtml");
        assert!(r.images[&r.href].is_empty());
        let diagram=&r.flow.after[0];
        assert!(r.images[&diagram.href][&0].asset.is_some());
        assert!(matches!(&diagram.page.items[0],PageItem::Image{asset:Some(_),width,height,..} if *width==120. && *height==80.));
        assert!(r.at_boundary(true));
    });
}

#[gpui::test]
fn reverse_drag_copy_and_save_one_note_across_chapters(cx: &mut TestAppContext) {
    cx.update(|cx| cx.bind_keys(crate::app::platform_key_bindings()));
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("range.epub");
    super::super::tests::write_book(
        &path,
        "3.0",
        "",
        &[
            ("z.xhtml", "<html><body><p>First.</p></body></html>"),
            ("empty.xhtml", "<html><body/></html>"),
            ("m.xhtml", "<html><body><p>Middle.</p></body></html>"),
            ("a.xhtml", "<html><body><p>Last.</p></body></html>"),
        ],
        &[],
    );
    let (reader, v) = cx.add_window_view(|w, cx| Reader::new(path, "Range".into(), w, cx));
    v.simulate_resize(size(px(720.), px(550.)));
    settle(&reader, v);
    reader.update(v, |r, cx| {
        r.preferences.mode = ReadingMode::Continuous;
        r.apply_preferences(cx);
    });
    settle(&reader, v);
    v.run_until_parked();
    let bounds = v.debug_bounds("epub-body").unwrap();
    let (first, last) = reader.update(v, |r, _| {
        let (g, _) = r.geometry(bounds);
        let pos = |p: &Page| {
            let PageItem::Text { line, x, y, .. } = &p.items[0] else {
                panic!()
            };
            bounds.origin
                + point(
                    px(g.margin_x + x) + line.x_for_index(2),
                    px(g.margin_y + y + 8.),
                )
        };
        (
            pos(r.current_page.as_ref().unwrap()),
            pos(&r.flow.after[1].page),
        )
    });
    v.simulate_mouse_down(last, MouseButton::Left, Modifiers::default());
    v.simulate_mouse_move(first, MouseButton::Left, Modifiers::default());
    v.simulate_mouse_up(first, MouseButton::Left, Modifiers::default());
    v.dispatch_action(EpubCopy);
    v.run_until_parked();
    let quote = "rst.\n\nMiddle.\n\nLa";
    assert_eq!(
        v.read_from_clipboard().unwrap().text().as_deref(),
        Some(quote)
    );
    v.update(|w, cx| {
        reader.update(cx, |r, cx| {
            // Force the asynchronous path used when a long drag has evicted
            // a middle chapter, then restore the visible test viewport.
            let middle = r.chapters.remove("/book/m.xhtml").unwrap();
            r.tool(Tool::Annotate, w, cx);
            assert!(r.draft.is_none());
            r.chapters.insert("/book/m.xhtml".into(), middle);
        })
    });
    v.run_until_parked();
    v.simulate_input("Across");
    v.simulate_keystrokes("enter");
    settle(&reader, v);
    reader.update(v, |r, cx| {
        let notes = &state::data(cx, &r.key).unwrap().annotations;
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].quote, quote);
        assert_eq!(notes[0].note, "Across");
        assert_eq!(notes[0].start.href, "/book/z.xhtml");
        assert_eq!(notes[0].end.href, "/book/a.xhtml");
        for h in ["/book/z.xhtml", "/book/m.xhtml", "/book/a.xhtml"] {
            assert_eq!(r.marks(h, cx).len(), 1);
        }
        let end = ContentPoint {
            block: 0,
            offset: 6,
        };
        r.selection = Some(r.local_selection(&r.href, end, end));
        r.extend_selection(true, cx);
        let s = r.selection.as_ref().unwrap();
        assert_eq!(s.focus.href, "/book/m.xhtml");
        assert_eq!(s.focus.point.offset, 1);
        r.extend_selection(false, cx);
        r.extend_selection(false, cx);
        let s = r.selection.as_ref().unwrap();
        assert_eq!(s.focus.href, "/book/z.xhtml");
        assert_eq!(s.focus.point.offset, 5);
    });
    v.update(|w, cx| {
        reader.update(cx, |r, cx| {
            r.clear_selection();
            r.tool(Tool::Edit(0), w, cx);
            r.tool(Tool::Color(2), w, cx);
            r.tool(Tool::Submit, w, cx);
            let notes = &state::data(cx, &r.key).unwrap().annotations;
            assert_eq!(notes.len(), 1);
            assert_eq!(notes[0].color, 2);
            assert_eq!(notes[0].quote, quote);
            r.tool(Tool::Delete(0), w, cx);
            for h in ["/book/z.xhtml", "/book/m.xhtml", "/book/a.xhtml"] {
                assert!(r.marks(h, cx).is_empty());
            }
        })
    });
}

#[gpui::test]
fn holding_the_page_edge_extends_across_chapters_and_stops_on_release(cx: &mut TestAppContext) {
    cx.update(state::initialize);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("drag.epub");
    super::super::tests::write_book(
        &path,
        "3.0",
        "",
        &[
            ("one.xhtml", "<html><body><p>Start</p></body></html>"),
            ("two.xhtml", "<html><body><p>Next page</p></body></html>"),
            ("three.xhtml", "<html><body><p>End</p></body></html>"),
        ],
        &[],
    );
    let (reader, v) = cx.add_window_view(|w, cx| Reader::new(path, "Drag".into(), w, cx));
    settle(&reader, v);
    let bounds = v.debug_bounds("epub-body").unwrap();
    let start = reader.update(v, |r, _| {
        let (g, _) = r.geometry(bounds);
        bounds.origin + point(px(g.margin_x), px(g.margin_y + 5.))
    });
    let edge = bounds.bottom_right() - point(px(4.), px(3.));
    v.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    v.simulate_mouse_move(edge, MouseButton::Left, Modifiers::default());
    v.run_until_parked();
    v.executor().advance_clock(Duration::from_millis(270));
    settle(&reader, v);
    v.simulate_mouse_up(edge, MouseButton::Left, Modifiers::default());
    v.executor().advance_clock(Duration::from_secs(1));
    settle(&reader, v);
    reader.update(v, |r, _| assert_eq!(r.href, "/book/two.xhtml"));
    v.dispatch_action(EpubCopy);
    v.run_until_parked();
    assert_eq!(
        v.read_from_clipboard().unwrap().text().as_deref(),
        Some("Start\n\nNext page")
    );
}

#[gpui::test]
fn fixed_css_rotation_moves_links_and_selection_with_text(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rotated.epub");
    let xml = r#"<html><head><meta name="viewport" content="width=600,height=400"/></head><body>
    <p style="position:absolute;left:200px;top:30px;width:240px;height:90px;font-size:24px;transform-origin:top left;transform:translate(10px,20px) rotate(90deg)"><a href="two.xhtml">Rotate me</a></p></body></html>"#;
    super::super::tests::write_book(
        &path,
        "3.0",
        r#"<meta property="rendition:layout">pre-paginated</meta>"#,
        &[
            ("one.xhtml", xml),
            ("two.xhtml", "<html><body>Next</body></html>"),
        ],
        &[],
    );
    let cancel = AtomicBool::new(false);
    let book = Book::open(&path, &cancel).unwrap();
    let chapter = book.chapter(&book.sections[0].href, &cancel).unwrap();
    cx.add_empty_window().update(|w, _| {
        let mut page = layout_page_with_preferences(
            &chapter,
            ContentPoint::default(),
            PageGeometry {
                width: 600.,
                height: 400.,
                margin_x: 0.,
                margin_y: 0.,
            },
            "Arial",
            20.,
            rgb(0).into(),
            rgb(0).into(),
            &HashMap::new(),
            &Preferences {
                publisher_styles: true,
                ..Default::default()
            },
            w,
        )
        .unwrap();
        assert_eq!(page.transforms.len(), 1);
        let PageItem::Text { line, x, y, .. } = &page.items[0] else {
            panic!()
        };
        assert_eq!((*x, *y), (210., 50.));
        let pos = point(px(200.), px(50.) + line.x_for_index(4));
        assert_eq!(hit_point(&page, pos).unwrap().offset, 4);
        assert_eq!(
            link_at(&page, &chapter, pos).as_deref(),
            Some("/book/two.xhtml")
        );
        reading::shift(&mut page, 0., -24.);
        assert_eq!(
            hit_point(&page, pos - point(px(0.), px(24.)))
                .unwrap()
                .offset,
            4
        );
    });
}

#[gpui::test]
fn nested_fixed_page_projects_links_sorts_depth_and_hides_backfaces(cx: &mut TestAppContext) {
    let xml = r#"<html><head><meta name="viewport" content="width=800,height=600"/></head><body>
    <div style="position:absolute;left:50px;top:60px;width:600px;height:400px;transform:translateX(20px);perspective:800px;perspective-origin:left top;transform-style:preserve-3d">
    <p style="position:absolute;left:10%;top:20px;width:260px;height:100px;transform-origin:left top;transform:translateZ(80px) rotateY(25deg)"><a href="two.xhtml">Tilted link</a></p>
    <p style="position:absolute;left:0;top:200px;width:200px;height:100px">Farther</p>
    <p style="position:absolute;transform:rotateX(180deg);backface-visibility:hidden">Hidden</p>
    </div><p style="position:absolute;left:10px;top:500px;width:200px;height:80px">Sibling</p></body></html>"#;
    let chapter =
        super::super::book::parse_chapter(xml, "/book/one.xhtml", &AtomicBool::new(false)).unwrap();
    cx.add_empty_window().update(|w, _| {
        let page = layout_page_with_preferences(
            &chapter,
            ContentPoint::default(),
            PageGeometry {
                width: 800.,
                height: 600.,
                margin_x: 0.,
                margin_y: 0.,
            },
            "Arial",
            20.,
            rgb(0).into(),
            rgb(0).into(),
            &HashMap::new(),
            &Preferences {
                publisher_styles: true,
                ..Default::default()
            },
            w,
        )
        .unwrap();
        assert_eq!(page.items.len(), 3);
        assert!(matches!(&page.items[2],PageItem::Text{block:3,x,y,..} if *x==10. && *y==500.));
        let PageItem::Text {
            block: 0,
            line,
            x,
            y,
            ..
        } = page
            .items
            .iter()
            .find(|item| matches!(item, PageItem::Text { block: 0, .. }))
            .unwrap()
        else {
            panic!()
        };
        assert!((*x - (70. + 60. / 0.9)).abs() < 0.01);
        let t = &page.transforms[&(0, 0)];
        assert!(!t.plane.affine());
        assert!(t.image.is_some());
        let (dx, dy) = t.plane.map(f32::from(line.x_for_index(3)), 8.);
        let pos = point(px(*x + dx), px(*y + dy));
        assert_eq!(hit_point(&page, pos).unwrap().offset, 3);
        assert_eq!(
            link_at(&page, &chapter, pos).as_deref(),
            Some("/book/two.xhtml")
        );
    });
}
