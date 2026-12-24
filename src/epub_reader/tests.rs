use std::{
    collections::HashMap,
    fs::File,
    io::Write,
    path::Path,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

use gpui::{ScrollDelta, TestAppContext, point, px, rgb};
use zip::{ZipWriter, write::SimpleFileOptions};

use super::{book::*, pagination::*, state::*, *};

pub(crate) fn write_book(
    path: &Path,
    version: &str,
    metadata: &str,
    chapters: &[(&str, &str)],
    extra: &[(&str, &str, &[u8])],
) {
    write_book_with_guide(path, version, metadata, chapters, extra, "");
}

pub(crate) fn write_book_with_guide(
    path: &Path,
    version: &str,
    metadata: &str,
    chapters: &[(&str, &str)],
    extra: &[(&str, &str, &[u8])],
    guide: &str,
) {
    write_custom_book(path, version, metadata, chapters, extra, guide, |opf| opf);
}

fn write_custom_book(
    path: &Path,
    version: &str,
    metadata: &str,
    chapters: &[(&str, &str)],
    extra: &[(&str, &str, &[u8])],
    guide: &str,
    customize: impl FnOnce(String) -> String,
) {
    let mut zip = ZipWriter::new(File::create(path).unwrap());
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let mut write = |name: &str, bytes: &[u8]| {
        zip.start_file(name, options).unwrap();
        zip.write_all(bytes).unwrap();
    };
    write("mimetype", b"application/epub+zip");
    write("META-INF/container.xml", br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="book/package.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#);
    let manifest = chapters
        .iter()
        .enumerate()
        .map(|(index, (name, _))| {
            format!(r#"<item id="c{index}" href="{name}" media-type="application/xhtml+xml"/>"#)
        })
        .collect::<String>();
    let resources = extra
        .iter()
        .enumerate()
        .filter(|(_, (name, _, _))| !name.starts_with("META-INF/"))
        .map(|(index, (name, mime, _))| {
            let properties = if *name == "nav.xhtml" {
                " properties=\"nav\""
            } else if version == "3.0" && matches!(*name, "cover.png" | "cover.svg") {
                " properties=\"cover-image\""
            } else {
                ""
            };
            format!(r#"<item id="r{index}" href="{name}" media-type="{mime}"{properties}/>"#)
        })
        .collect::<String>();
    let spine = chapters
        .iter()
        .enumerate()
        .map(|(index, _)| format!(r#"<itemref idref="c{index}"/>"#))
        .collect::<String>();
    let ncx = extra
        .iter()
        .position(|(_, mime, _)| *mime == "application/x-dtbncx+xml")
        .map(|index| format!(" toc=\"r{index}\""))
        .unwrap_or_default();
    let opf = format!(
        r#"<package xmlns="http://www.idpf.org/2007/opf" version="{version}" unique-identifier="id"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="id">urn:test:reader</dc:identifier><dc:title>Reader fixture</dc:title><dc:language>en</dc:language>{metadata}</metadata><manifest>{manifest}{resources}</manifest><spine{ncx}>{spine}</spine>{guide}</package>"#
    );
    write("book/package.opf", customize(opf).as_bytes());
    for (name, text) in chapters {
        write(&format!("book/{name}"), text.as_bytes());
    }
    for (name, _, bytes) in extra {
        write(
            &if name.starts_with("META-INF/") {
                name.to_string()
            } else {
                format!("book/{name}")
            },
            bytes,
        );
    }
    zip.finish().unwrap();
}

fn chapter(body: &str) -> Chapter {
    parse_chapter(&format!("<html><head><title>Ignored</title><style>Ignored</style></head><body>{body}</body></html>"), "/book/chapter.xhtml", &AtomicBool::new(false)).unwrap()
}

#[test]
fn publisher_styles_preserve_scene_breaks_poetry_notes_and_hidden_content() {
    let chapter = parse_chapter(r##"<html xmlns:epub="http://www.idpf.org/2007/ops"><head><style>.poem {white-space:pre-wrap; text-align:center; text-indent:2em; margin-top:1em; break-before:page} .hidden {display:none}</style></head><body><p class="hidden">Invisible</p><p hidden="hidden">Also invisible</p><div class="hidden"><p>Hidden descendant</p></div><p class="poem">First line
  Second line</p><hr/><p>x<sup>2</sup> H<sub>2</sub>O <code>code</code><a epub:type="noteref" href="#note">1</a></p><aside epub:type="footnote" id="note"><p>A note</p><p>Second note paragraph</p></aside><pre>  code
    indented</pre></body></html>"##, "/book/c.xhtml", &AtomicBool::new(false)).unwrap();
    let text = all_text(&chapter);
    assert!(
        !text.contains("Invisible")
            && !text.contains("invisible")
            && !text.contains("Hidden descendant")
    );
    assert!(text.contains("First line\n  Second line"));
    assert!(
        chapter
            .blocks
            .iter()
            .any(|block| matches!(block, Block::Rule))
    );
    let Block::Text { kind, .. } = &chapter.blocks[0] else {
        panic!()
    };
    assert_eq!(kind.alignment, Some(Alignment::Center));
    assert_eq!(kind.text_indent, Some(2000));
    assert!(kind.break_before);
    let Block::Text { spans, .. } = &chapter.blocks[2] else {
        panic!()
    };
    assert!(spans.iter().any(|span| span.style.baseline == -1));
    assert!(spans.iter().any(|span| span.style.baseline == 1));
    assert!(spans.iter().any(|span| span.style.monospace));
    assert!(spans.iter().any(|span| span.style.noteref));
    let note = chapter.notes.get("note").unwrap();
    assert_eq!(note.len(), 2);
    assert!(matches!(chapter.blocks.last(),Some(Block::Text {kind,..}) if kind.monospace));
}

#[test]
fn linked_stylesheets_are_read_from_archive_and_tables_preserve_empty_and_spanned_cells() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("styled.epub");
    write_book(
        &path,
        "3.0",
        "",
        &[(
            "c.xhtml",
            r#"<html><head><link rel="stylesheet" href="layout.css"/></head><body><p class="poetry">Verse</p><table><tr><th>A</th><th>B</th><th>C</th></tr><tr><td colspan="2"><p>Wide</p><p>Second paragraph</p></td><td></td></tr></table></body></html>"#,
        )],
        &[(
            "layout.css",
            "text/css",
            b".poetry {text-align:right; margin-bottom:2em}",
        )],
    );
    let chapter = Book::open(&path, &AtomicBool::new(false))
        .unwrap()
        .chapter("/book/c.xhtml", &AtomicBool::new(false))
        .unwrap();
    assert!(
        matches!(&chapter.blocks[0],Block::Text {kind,..} if kind.alignment == Some(Alignment::Right) && kind.margin_after == Some(2000))
    );
    let cells: Vec<_> = chapter
        .blocks
        .iter()
        .filter_map(|block| match block {
            Block::Text { text, kind, .. } if kind.table_row.is_some() => Some((text, kind)),
            _ => None,
        })
        .collect();
    assert_eq!(cells.len(), 5);
    assert!(cells.iter().all(|(_, kind)| kind.table_columns == 3));
    assert_eq!(cells[3].1.table_span, 2);
    assert!(cells[4].0.is_empty());
    assert_eq!(cells[4].1.table_column, 2);
    assert_eq!(cells[3].0, "Wide\nSecond paragraph");
}

#[test]
fn content_identity_survives_moves_and_timestamps_and_legacy_migration_is_guarded() {
    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("book.epub");
    let moved = dir.path().join("renamed.epub");
    std::fs::write(&original, b"book content").unwrap();
    let fingerprint = Fingerprint::for_path(&original).unwrap();
    let legacy = book_key(&original);
    let key = content_key(&original, &AtomicBool::new(false)).unwrap();
    let mut store = Store::default();
    let location = Location {
        href: "chapter".into(),
        point: ContentPoint {
            block: 2,
            offset: 7,
        },
        ..Location::default()
    };
    store.remember(legacy.clone(), fingerprint.clone(), location.clone());
    store.migrate(
        &key,
        &legacy,
        &Fingerprint {
            size: 99,
            ..fingerprint.clone()
        },
    );
    assert!(store.resume(&key, &fingerprint).is_none());
    store.migrate(&key, &legacy, &fingerprint);
    std::fs::rename(&original, &moved).unwrap();
    filetime::set_file_mtime(&moved, filetime::FileTime::from_unix_time(42, 0)).unwrap();
    assert_eq!(content_key(&moved, &AtomicBool::new(false)).unwrap(), key);
    assert_eq!(
        store.resume(&key, &Fingerprint::for_path(&moved).unwrap()),
        Some(location)
    );
    std::fs::write(&moved, b"changed book").unwrap();
    assert_ne!(content_key(&moved, &AtomicBool::new(false)).unwrap(), key);
    assert!(content_key(&moved, &AtomicBool::new(true)).is_err());
}

#[test]
fn passage_context_recovers_after_parser_changes_and_old_preferences_keep_defaults() {
    let original = chapter("<p>Before</p><p>The café passage to remember.</p>");
    let location = Location::at(
        "c".into(),
        ContentPoint {
            block: 1,
            offset: 4,
        },
        Some(&original),
    );
    let changed = chapter("<hr/><p>Before</p><p>The café passage to remember.</p>");
    assert_eq!(
        location.recover(&changed),
        ContentPoint {
            block: 2,
            offset: 4
        }
    );
    let preferences: Preferences =
        serde_json::from_str(r#"{"font_size":22,"light":true}"#).unwrap();
    assert_eq!(preferences.line_spacing, 16);
    assert_eq!(preferences.reading_width, 900);
    assert!(preferences.justify && preferences.sans);
    assert!(!preferences.publisher_styles);
    let old: Location =
        serde_json::from_str(r#"{"href":"c","point":{"block":1,"offset":4}}"#).unwrap();
    assert!(old.quote.is_empty());
}

#[test]
fn reader_defaults_and_legacy_preferences_preserve_explicit_choices() {
    let defaults = Preferences::default();
    assert_eq!(defaults.font_size, 20);
    assert!(defaults.sans && defaults.justify);
    assert_eq!(defaults.line_spacing, 16);
    assert_eq!(defaults.reading_width, 900);
    assert!(!defaults.publisher_styles && !defaults.light);
    assert_eq!(serde_json::from_str::<Preferences>("{}").unwrap(), defaults);

    let saved = r#"{"font_size":24,"light":true,"sans":false,"line_spacing":18,"reading_width":700,"justify":false,"publisher_styles":true,"reduce_motion":true}"#;
    let preferences: Preferences = serde_json::from_str(saved).unwrap();
    assert_eq!(
        preferences,
        Preferences {
            font_size: 24,
            light: true,
            sans: false,
            line_spacing: 18,
            reading_width: 700,
            justify: false,
            publisher_styles: true,
            ..Preferences::default()
        }
    );
    let persisted = serde_json::to_value(preferences).unwrap();
    assert!(persisted.get("reduce_motion").is_none());
    assert_eq!(
        serde_json::from_value::<Preferences>(persisted).unwrap(),
        preferences
    );
}

fn all_text(chapter: &Chapter) -> String {
    chapter
        .blocks
        .iter()
        .filter_map(|block| match block {
            Block::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[test]
fn epub2_and_epub3_read_spine_order_and_fallback_chapters_without_reading_all_resources() {
    let dir = tempfile::tempdir().unwrap();
    for version in ["2.0", "3.0"] {
        let path = dir.path().join("book.epub");
        write_book(
            &path,
            version,
            "",
            &[
                ("first.xhtml", "<html><body><p>First</p></body></html>"),
                ("second.xhtml", "<html><body><p>Second</p></body></html>"),
                ("later.xhtml", "this chapter is deliberately not valid XML"),
            ],
            &[],
        );
        let book = Book::open(&path, &AtomicBool::new(false)).unwrap();
        assert_eq!(book.sections.len(), 3);
        assert_eq!(book.toc.len(), 3);
        assert_eq!(
            all_text(
                &book
                    .chapter(&book.sections[0].href, &AtomicBool::new(false))
                    .unwrap()
            ),
            "First"
        );
        assert_eq!(
            all_text(
                &book
                    .chapter(&book.sections[1].href, &AtomicBool::new(false))
                    .unwrap()
            ),
            "Second"
        );
    }
}

#[test]
fn fixed_layout_has_readable_fallback_and_drm_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    let chapters = [("c.xhtml", "<html><body><p>Readable</p></body></html>")];
    write_book(
        &path,
        "3.0",
        r#"<meta property="rendition:layout">pre-paginated</meta>"#,
        &chapters,
        &[],
    );
    let book = Book::open(&path, &AtomicBool::new(false)).unwrap();
    assert!(book.fixed);
    assert_eq!(
        all_text(
            &book
                .chapter(&book.sections[0].href, &AtomicBool::new(false))
                .unwrap()
        )
        .trim(),
        "Readable"
    );
    drop(book);
    for (algorithm, allowed) in [
        ("http://www.idpf.org/2008/embedding", true),
        ("http://www.w3.org/2001/04/xmlenc#aes128-cbc", false),
    ] {
        let encryption =
            format!(r#"<encryption><EncryptionMethod Algorithm="{algorithm}"/></encryption>"#);
        write_book(
            &path,
            "3.0",
            "",
            &chapters,
            &[(
                "META-INF/encryption.xml",
                "application/xml",
                encryption.as_bytes(),
            )],
        );
        assert_eq!(Book::open(&path, &AtomicBool::new(false)).is_ok(), allowed);
    }
}

#[test]
fn semantic_styles_entities_anchors_and_relative_links_are_preserved() {
    let chapter = chapter(
        "<h2 id='start'>Heading</h2><p>A <strong>bold <em>word</em></strong> &amp; café&nbsp;字 <a href='../notes.xhtml#n'>note</a>.</p><ul><li>One</li><li>Two</li></ul><blockquote>Quote</blockquote><table><tr><td>A</td><td>B</td></tr></table><script>Ignored</script>",
    );
    let text = all_text(&chapter);
    assert!(text.contains("A bold word & café\u{a0}字 note."));
    assert!(text.contains("• One\n\n• Two"));
    assert!(text.contains("A\n\nB"));
    let cells: Vec<_> = chapter
        .blocks
        .iter()
        .filter_map(|block| match block {
            Block::Text { kind, .. } if kind.table_row.is_some() => Some(kind),
            _ => None,
        })
        .collect();
    assert_eq!(cells.len(), 2);
    assert_eq!(cells[0].table_columns, 2);
    assert_eq!(cells[1].table_column, 1);
    assert!(!text.contains("Ignored"));
    assert_eq!(chapter.anchors["start"], ContentPoint::default());
    let Block::Text { spans, .. } = &chapter.blocks[1] else {
        panic!()
    };
    assert!(
        spans
            .iter()
            .any(|span| span.style.bold && span.style.italic)
    );
    assert!(
        spans
            .iter()
            .any(|span| span.style.link.as_deref() == Some("/notes.xhtml#n"))
    );
}

#[test]
fn images_inline_svg_and_empty_chapters_are_semantic_blocks() {
    let chapter = chapter(
        "<p>Before<img src='images/cover.png' alt='Cover'/>After</p><svg xmlns='http://www.w3.org/2000/svg' width='20' height='10'><rect width='20' height='10'/></svg>",
    );
    assert_eq!(all_text(&chapter), "Before\n\nAfter");
    assert!(
        matches!(&chapter.blocks[1], Block::Image { source: ImageSource::Resource(href), alt } if href == "/book/images/cover.png" && alt == "Cover")
    );
    assert!(
        matches!(&chapter.blocks[3], Block::Image { source: ImageSource::Svg { bytes, base_href }, .. } if bytes.starts_with(b"<svg") && base_href == "/book/chapter.xhtml")
    );
    assert!(self::chapter("<p> </p>").blocks.is_empty());
}

#[test]
fn unusable_table_of_contents_falls_back_to_spine_entries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    write_book(&path, "3.0", "", &[("c.xhtml", "<html><body><p>Readable</p></body></html>")], &[("nav.xhtml", "application/xhtml+xml", br#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><body><nav epub:type="toc"><ol><li><a href="missing.xhtml">Broken</a></li></ol></nav></body></html>"#)]);
    let book = Book::open(&path, &AtomicBool::new(false)).unwrap();
    assert_eq!(book.toc.len(), 1);
    assert_eq!(book.toc[0].target.as_deref(), Some("/book/c.xhtml"));
}

#[test]
fn epub_navigation_preserves_hierarchy_and_fragment_targets() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    let nav = br##"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><body><nav epub:type="toc"><h1>Contents</h1><ol><li><a href="c.xhtml">Part</a><ol><li><a href="c.xhtml#middle">Middle</a></li></ol></li></ol></nav></body></html>"##;
    let ncx = br##"<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1"><head/><docTitle><text>Fixture</text></docTitle><navMap><navPoint id="part" playOrder="1"><navLabel><text>Part</text></navLabel><content src="c.xhtml"/><navPoint id="middle" playOrder="2"><navLabel><text>Middle</text></navLabel><content src="c.xhtml#middle"/></navPoint></navPoint></navMap></ncx>"##;
    for (version, name, mime, bytes) in [
        ("3.0", "nav.xhtml", "application/xhtml+xml", nav.as_slice()),
        ("2.0", "nav.ncx", "application/x-dtbncx+xml", ncx.as_slice()),
    ] {
        write_book(
            &path,
            version,
            "",
            &[(
                "c.xhtml",
                "<html><body><p>Start</p><p id='middle'>Middle</p></body></html>",
            )],
            &[(name, mime, bytes)],
        );
        let book = Book::open(&path, &AtomicBool::new(false)).unwrap();
        assert_eq!(book.toc.len(), 2);
        assert_eq!(book.toc[0].title, "Part");
        assert_eq!(book.toc[0].depth, 0);
        assert_eq!(book.toc[1].title, "Middle");
        assert_eq!(book.toc[1].depth, 1);
        assert_eq!(book.toc[1].target.as_deref(), Some("/book/c.xhtml#middle"));
    }
}

#[test]
fn invalid_chapters_and_cancelled_reads_report_errors() {
    assert!(
        parse_chapter(
            "<html><body><p>Unclosed",
            "/c.xhtml",
            &AtomicBool::new(false)
        )
        .is_err()
    );
    assert!(parse_chapter("<html/>", "/c.xhtml", &AtomicBool::new(true)).is_err());
    assert_eq!(
        resolve_href("/book/a.xhtml", "../notes/café.xhtml#note"),
        Some("/notes/caf%C3%A9.xhtml#note".into())
    );
    assert!(resolve_href("/book/a.xhtml", "file:///etc/passwd").is_none());
}

#[test]
fn wheel_notches_trackpad_threshold_rate_limit_reversal_and_idle() {
    let mut wheel = WheelPager::default();
    let now = Instant::now();
    let lines = |y| ScrollDelta::Lines(point(0.0, y));
    let pixels = |y| ScrollDelta::Pixels(point(px(0.0), px(y)));
    assert_eq!(wheel.turn(lines(-3.0), 3.0, now), 1);
    assert_eq!(wheel.turn(lines(6.0), 3.0, now), -2);
    assert_eq!(wheel.turn(lines(-1.5), 3.0, now), 0);
    assert_eq!(wheel.turn(lines(-1.5), 3.0, now), 1);
    assert_eq!(wheel.turn(pixels(-40.0), 3.0, now), 0);
    assert_eq!(wheel.turn(pixels(-40.0), 3.0, now), 1);
    assert_eq!(
        wheel.turn(pixels(-240.0), 3.0, now + Duration::from_millis(50)),
        0
    );
    assert_eq!(
        wheel.turn(pixels(-1.0), 3.0, now + Duration::from_millis(150)),
        0
    );
    assert_eq!(
        wheel.turn(pixels(80.0), 3.0, now + Duration::from_millis(151)),
        -1
    );
    assert_eq!(
        wheel.turn(pixels(-40.0), 3.0, now + Duration::from_millis(400)),
        0
    );
    assert_eq!(
        wheel.turn(pixels(-40.0), 3.0, now + Duration::from_millis(601)),
        0
    );
    assert_eq!(
        wheel.turn(pixels(-40.0), 3.0, now + Duration::from_millis(602)),
        1
    );
}

#[test]
fn copying_preserves_paragraph_breaks_and_utf8_and_handles_reverse_selections() {
    let chapter = chapter("<p>café 字</p><p>second</p>");
    let a = ContentPoint {
        block: 0,
        offset: 0,
    };
    let b = ContentPoint {
        block: 1,
        offset: 3,
    };
    assert_eq!(selected_text(&chapter, a, b), "café 字\n\nsec");
    assert_eq!(selected_text(&chapter, b, a), "café 字\n\nsec");
    assert_eq!(
        normalize_point(
            &chapter,
            ContentPoint {
                block: 0,
                offset: 4
            }
        )
        .offset,
        3
    );
}

#[test]
fn saved_state_round_trips_multiple_books_invalidates_changes_and_tolerates_corruption() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    let stamp = Fingerprint {
        size: 20,
        modified: 123,
        nanos: 4,
    };
    let location = Location {
        href: "/book/c.xhtml".into(),
        point: ContentPoint {
            block: 3,
            offset: 24,
        },
        ..Location::default()
    };
    let mut store = Store::default();
    store.remember("first".into(), stamp.clone(), location.clone());
    store.remember("second".into(), stamp.clone(), Location::default());
    save_store(&path, &store).unwrap();
    save_store(&path, &store).unwrap(); // atomic replacement also works on Windows
    let loaded = Store::load(&path);
    assert_eq!(loaded.resume("first", &stamp), Some(location));
    assert_eq!(loaded.resume("second", &stamp), Some(Location::default()));
    assert!(
        loaded
            .resume("first", &Fingerprint { size: 21, ..stamp })
            .is_none()
    );
    std::fs::write(&path, "{").unwrap();
    let recovered = Store::load(&path);
    assert_eq!(
        recovered.resume("first", &stamp),
        loaded.resume("first", &stamp)
    );
    assert!(save_store(&path, &recovered).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{");
}

#[test]
fn epub_launch_detection_handles_debug_flags_uppercase_and_missing_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("café book.EPUB");
    std::fs::write(&path, "fixture").unwrap();
    assert_eq!(
        startup_epub_path([
            "explorer".into(),
            "--debug".into(),
            "timings".into(),
            path.clone().into_os_string()
        ]),
        Some(path.clone())
    );
    assert!(!epub_existing_file(dir.path()));
    assert!(!epub_existing_file(&dir.path().join("missing.epub")));
}

#[gpui::test]
fn measured_pagination_preserves_text_and_reflows_at_content_offsets(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let chapter = chapter(&format!(
        "<h1>Heading</h1><p>{}</p><p>End</p>",
        "café 字 long paragraph with emphasized text. ".repeat(700)
    ));
    let mut cursor = ContentPoint::default();
    let mut copied = vec![String::new(); chapter.blocks.len()];
    let mut starts = Vec::new();
    cx.update(|window, _| {
        for _ in 0..2000 {
            starts.push(cursor);
            let page = layout_page(
                &chapter,
                cursor,
                PageGeometry::new(360.0, 280.0),
                "Arial",
                20.0,
                rgb(0x202020).into(),
                rgb(0x0759b5).into(),
                &HashMap::new(),
                window,
            )
            .unwrap();
            for item in &page.items {
                if let PageItem::Text { block, range, .. } = item {
                    if let Block::Text { text, .. } = &chapter.blocks[*block] {
                        copied[*block].push_str(&text[range.clone()]);
                    }
                }
            }
            if page.end.block >= chapter.blocks.len() {
                break;
            }
            assert!(page.end > cursor);
            cursor = page.end;
        }
        assert!(starts.len() > 10);
        for (index, block) in chapter.blocks.iter().enumerate() {
            if let Block::Text { text, .. } = block {
                assert_eq!(copied[index], *text);
            }
        }
        let anchor = starts[5];
        let page = layout_page(
            &chapter,
            anchor,
            PageGeometry::new(1200.0, 900.0),
            "Arial",
            28.0,
            rgb(0x202020).into(),
            rgb(0x0759b5).into(),
            &HashMap::new(),
            window,
        )
        .unwrap();
        assert_eq!(page.start, anchor);
        assert!(page.end > anchor);
    });
}

#[test]
fn margins_and_image_fit_use_the_available_page_without_upscaling() {
    let geometry = PageGeometry::new(1024.0, 750.0);
    assert_eq!(geometry.width, 900.0);
    assert_eq!(geometry.margin_x, 62.0);
    assert_eq!(geometry.height, 686.0);
    assert_eq!(fit_image(2000.0, 1000.0, geometry), (900.0, 450.0));
    assert_eq!(fit_image(20.0, 10.0, geometry), (20.0, 10.0));
    let small = PageGeometry::new(360.0, 200.0);
    assert_eq!(small.margin_x, 16.0);
    assert_eq!(small.margin_y, 16.0);
}

#[test]
fn reading_column_caps_at_900_and_keeps_responsive_padding() {
    for (width, content, margin) in [
        (360.0, 328.0, 16.0),
        (400.0, 304.0, 48.0),
        (995.0, 899.0, 48.0),
        (996.0, 900.0, 48.0),
        (1600.0, 900.0, 350.0),
    ] {
        let geometry = PageGeometry::new(width, 750.0);
        assert_eq!(geometry.width, content);
        assert_eq!(geometry.margin_x, margin);
        assert_eq!(geometry.height, 686.0);
    }
    assert_eq!(PageGeometry::new(1.0, 1.0).width, 1.0);
    assert_eq!(PageGeometry::new(1.0, 1.0).height, 1.0);
}

#[gpui::test]
fn justification_expands_word_spaces_without_mutating_cached_shapes(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    cx.update(|window, _| {
        let text = "café bold 字 end";
        let run = gpui::TextRun {
            len: text.len(),
            font: gpui::font("Arial"),
            color: rgb(0x202020).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let natural = window
            .text_system()
            .shape_line(text.into(), px(20.0), &[run.clone()], None);
        let mut justified = natural.clone();
        justify_line(&mut justified, f32::from(natural.width) + 30.0);
        assert_eq!(justified.width, natural.width + px(30.0));
        assert_eq!(justified.text, natural.text);
        for (word, expansion) in [("bold", 10.0), ("字", 20.0), ("end", 30.0)] {
            let index = text.find(word).unwrap();
            let x = justified.x_for_index(index);
            assert!((f32::from(x - natural.x_for_index(index)) - expansion).abs() < 0.01);
            assert_eq!(justified.index_for_x(x + px(0.01)), Some(index));
            assert_eq!(justified.closest_index_for_x(x), index);
        }
        let cached = window
            .text_system()
            .shape_line(text.into(), px(20.0), &[run], None);
        assert_eq!(cached.width, natural.width);
        let mut excessive = natural.clone();
        justify_line(&mut excessive, f32::from(natural.width) + 120.0);
        assert_eq!(excessive.width, natural.width);
        assert_eq!(
            cached.x_for_index(text.find("end").unwrap()),
            natural.x_for_index(text.find("end").unwrap())
        );
        for text in ["singleword", "no\u{a0}break", "  word  "] {
            let run = gpui::TextRun {
                len: text.len(),
                font: gpui::font("Arial"),
                color: rgb(0x202020).into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let mut line = window
                .text_system()
                .shape_line(text.into(), px(20.0), &[run], None);
            let width = line.width;
            justify_line(&mut line, 900.0);
            assert_eq!(line.width, width);
        }
    });
}

#[gpui::test]
fn body_justification_respects_paragraphs_breaks_indents_and_shaping_chunks(
    cx: &mut TestAppContext,
) {
    let cx = cx.add_empty_window();
    let chapter = chapter(&format!(
        "<h1>Natural heading</h1><pre>Natural preformatted line</pre><p>{}<br/>Explicit break<br/>{}</p><blockquote>{}</blockquote><ul><li>{}</li></ul><p>Short final paragraph</p>",
        "café <b>bold</b> <a href='notes.xhtml'>linked words</a> 字 prose. ".repeat(700),
        "Continued prose after a break. ".repeat(20),
        "Indented quoted prose. ".repeat(20),
        "Indented list prose. ".repeat(20),
    ));
    let geometry = PageGeometry::new(1200.0, 900.0);
    let mut cursor = ContentPoint::default();
    let mut justified_count = 0;
    let mut natural_count = 0;
    let mut seen = vec![String::new(); chapter.blocks.len()];
    cx.update(|window, _| {
        for _ in 0..1000 {
            let page = layout_page(
                &chapter,
                cursor,
                geometry,
                "Arial",
                20.0,
                rgb(0x202020).into(),
                rgb(0x0759b5).into(),
                &HashMap::new(),
                window,
            )
            .unwrap();
            for item in &page.items {
                if let PageItem::Text {
                    block,
                    range,
                    line,
                    x,
                    ..
                } = item
                {
                    let Block::Text { text, kind, .. } = &chapter.blocks[*block] else {
                        panic!()
                    };
                    seen[*block].push_str(&text[range.clone()]);
                    let continuation =
                        range.end < text.len() && !text[range.end..].starts_with('\n');
                    if kind.heading == 0
                        && !kind.pre
                        && continuation
                        && line.text.trim().contains(' ')
                    {
                        assert!(f32::from(line.width) <= geometry.width - x + 0.01);
                        if (f32::from(line.width) - (geometry.width - x)).abs() < 0.01 {
                            justified_count += 1;
                        } else {
                            natural_count += 1;
                        }
                    } else {
                        assert!(f32::from(line.width) < geometry.width - x);
                        natural_count += 1;
                    }
                }
            }
            if page.end.block == chapter.blocks.len() {
                break;
            }
            assert!(page.end > cursor);
            cursor = page.end;
        }
    });
    assert!(justified_count > 100);
    assert!(natural_count >= 8);
    for (index, block) in chapter.blocks.iter().enumerate() {
        if let Block::Text { text, .. } = block {
            // Explicit breaks have no glyphs; copying still uses the source.
            assert_eq!(seen[index], text.replace('\n', ""));
        }
    }
}

pub(crate) const COVER_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="400" height="600"><rect width="400" height="600" fill="red"/></svg>"#;

pub(crate) fn cover_png() -> Vec<u8> {
    let image = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        400,
        600,
        image::Rgb([200, 40, 40]),
    ));
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    bytes.into_inner()
}

#[test]
fn declared_epub2_and_epub3_images_add_stable_cover_locations() {
    let dir = tempfile::tempdir().unwrap();
    for version in ["2.0", "3.0"] {
        for (name, mime, bytes) in [
            ("cover.png", "image/png", cover_png()),
            ("cover.svg", "image/svg+xml", COVER_SVG.to_vec()),
        ] {
            let path = dir.path().join("book.epub");
            let metadata = if version == "2.0" {
                "<meta name='cover' content='r0'/>"
            } else {
                ""
            };
            write_book(
                &path,
                version,
                metadata,
                &[
                    ("title.xhtml", "<html><body><p>Title page</p></body></html>"),
                    ("text.xhtml", "<html><body><p>Main text</p></body></html>"),
                ],
                &[(name, mime, &bytes)],
            );
            let book = Book::open(&path, &AtomicBool::new(false)).unwrap();
            assert_eq!(book.sections.len(), 3);
            let href = book.cover_href.as_ref().unwrap();
            assert_eq!(href, "explorer:epub-cover");
            assert_eq!(book.sections[0].href, *href);
            assert_eq!(book.toc[0].title, "Cover");
            assert!(book.readable_location(href));
            let chapter = book.chapter(href, &AtomicBool::new(false)).unwrap();
            assert!(chapter.is_cover);
            assert!(matches!(
                chapter.blocks.as_slice(),
                [Block::Image {
                    source: ImageSource::Resource(_),
                    ..
                }]
            ));
            assert_eq!(
                Book::open(&path, &AtomicBool::new(false))
                    .unwrap()
                    .cover_href,
                book.cover_href
            );
        }
    }
}

#[test]
fn cover_documents_use_guides_and_landmarks_without_duplicate_opening_images() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    for version in ["2.0", "3.0"] {
        let guide = if version == "2.0" {
            "<guide><reference type='cover' title='Cover' href='cover.xhtml'/></guide>"
        } else {
            ""
        };
        let nav = br#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><body><nav epub:type="landmarks"><ol><li><a epub:type="cover" href="cover.xhtml">Cover</a></li></ol></nav></body></html>"#;
        write_book_with_guide(
            &path,
            version,
            if version == "2.0" {
                "<meta name='cover' content='r0'/>"
            } else {
                ""
            },
            &[
                (
                    "opening.xhtml",
                    "<html><body><img src='cover.svg'/></body></html>",
                ),
                ("text.xhtml", "<html><body><p>Main text</p></body></html>"),
            ],
            &[
                ("cover.svg", "image/svg+xml", COVER_SVG),
                (
                    "cover.xhtml",
                    "application/xhtml+xml",
                    b"<html><body><img src='cover.svg'/></body></html>",
                ),
                ("nav.xhtml", "application/xhtml+xml", nav),
            ],
            guide,
        );
        let book = Book::open(&path, &AtomicBool::new(false)).unwrap();
        assert_eq!(book.cover_href.as_deref(), Some("/book/cover.xhtml"));
        assert_eq!(book.sections.len(), 2);
        assert_eq!(book.sections[1].href, "/book/text.xhtml");
        assert_eq!(
            book.reading_href("/book/opening.xhtml"),
            "/book/cover.xhtml"
        );
        assert_eq!(
            book.toc.iter().filter(|item| item.title == "Cover").count(),
            1
        );
    }
    write_book(
        &path,
        "3.0",
        "",
        &[
            (
                "opening.xhtml",
                "<html><body><img src='cover.svg'/></body></html>",
            ),
            ("text.xhtml", "<html><body><p>Main text</p></body></html>"),
        ],
        &[("cover.svg", "image/svg+xml", COVER_SVG)],
    );
    let book = Book::open(&path, &AtomicBool::new(false)).unwrap();
    assert_eq!(book.cover_href.as_deref(), Some("/book/opening.xhtml"));
    assert_eq!(book.sections.len(), 2);
}

#[test]
fn absent_or_unreadable_cover_documents_leave_main_text_readable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    for guide in [
        "",
        "<guide><reference type='cover' title='Cover' href='missing.xhtml'/></guide>",
        "<guide><reference type='cover' title='Cover' href='broken.xhtml'/></guide>",
    ] {
        write_book_with_guide(
            &path,
            "2.0",
            "",
            &[
                ("broken.xhtml", "<html><body><p>"),
                ("text.xhtml", "<html><body><p>Main text</p></body></html>"),
            ],
            &[],
            guide,
        );
        let book = Book::open(&path, &AtomicBool::new(false)).unwrap();
        assert!(book.cover_href.is_none());
        assert_eq!(
            all_text(
                &book
                    .chapter("/book/text.xhtml", &AtomicBool::new(false))
                    .unwrap()
            ),
            "Main text"
        );
        if guide.contains("broken.xhtml") {
            assert_eq!(book.sections.len(), 1);
        }
    }
}

#[gpui::test]
fn publisher_indentation_and_page_breaks_preserve_every_byte(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let prose = "Readable café prose and 字. ".repeat(80);
    let chapter = chapter(&format!(
        "<p style='text-indent:2em;text-align:left'>{prose}</p><p style='break-before:page'>Next page</p><p style='break-after:page'>End page</p><p>Final page</p>"
    ));
    cx.update(|window, _| {
        let geometry = PageGeometry::new(500.0, 400.0);
        let mut cursor = ContentPoint::default();
        let mut collected = vec![String::new(); chapter.blocks.len()];
        let mut checked_indent = false;
        let mut next_page = false;
        let mut final_page = false;
        for _ in 0..100 {
            let page = layout_page_with_preferences(
                &chapter,
                cursor,
                geometry,
                "Arial",
                20.0,
                rgb(0x202020).into(),
                rgb(0x0759b5).into(),
                &HashMap::new(),
                &Preferences {
                    publisher_styles: true,
                    ..Preferences::default()
                },
                window,
            )
            .unwrap();
            let mut first = true;
            for item in &page.items {
                if let PageItem::Text {
                    block, range, x, ..
                } = item
                {
                    if *block == 0 {
                        assert_eq!(*x, if range.start == 0 { 40.0 } else { 0.0 });
                        checked_indent = true;
                    }
                    if *block == 1 {
                        assert!(first);
                        next_page = true;
                    }
                    if *block == 3 {
                        assert!(first);
                        final_page = true;
                    }
                    let Block::Text { text, .. } = &chapter.blocks[*block] else {
                        panic!()
                    };
                    collected[*block].push_str(&text[range.clone()]);
                }
                first = false;
            }
            assert!(page.end > cursor);
            cursor = page.end;
            if cursor.block == chapter.blocks.len() {
                break;
            }
        }
        assert!(checked_indent && next_page && final_page);
        for (index, block) in chapter.blocks.iter().enumerate() {
            if let Block::Text { text, .. } = block {
                assert_eq!(&collected[index], text);
            }
        }
    });
}

#[gpui::test]
fn table_rows_keep_cell_geometry_and_oversized_cells_flow_without_loss(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let chapter = chapter(&format!(
        "<table><tr><th>A</th><th>B</th></tr><tr><td></td><td>Small cell</td></tr><tr><td>{}</td><td>Final cell</td></tr></table>",
        "Long café cell. ".repeat(250)
    ));
    cx.update(|window, _| {
        let mut cursor = ContentPoint::default();
        let geometry = PageGeometry::new(480.0, 300.0);
        let mut collected = vec![String::new(); chapter.blocks.len()];
        let mut grid = false;
        for _ in 0..200 {
            let page = layout_page(
                &chapter,
                cursor,
                geometry,
                "Arial",
                20.0,
                rgb(0x202020).into(),
                rgb(0x0759b5).into(),
                &HashMap::new(),
                window,
            )
            .unwrap();
            if cursor.block == 0 {
                let cells: Vec<_> = page
                    .items
                    .iter()
                    .filter_map(|item| {
                        if let PageItem::Text { block, x, y, .. } = item {
                            (*block < 2).then_some((*x, *y))
                        } else {
                            None
                        }
                    })
                    .collect();
                assert_eq!(cells.len(), 2);
                assert_eq!(cells[0].1, cells[1].1);
                assert!(cells[1].0 > cells[0].0);
                grid = page.items.iter().any(
                    |item| matches!(item,PageItem::Rule {width,..} if *width == geometry.width),
                );
            }
            for item in page.items {
                if let PageItem::Text { block, range, .. } = item {
                    let Block::Text { text, .. } = &chapter.blocks[block] else {
                        panic!()
                    };
                    collected[block].push_str(&text[range]);
                }
            }
            assert!(page.end > cursor);
            cursor = page.end;
            if cursor.block >= chapter.blocks.len() {
                break;
            }
        }
        assert!(grid);
        assert_eq!(cursor.block, chapter.blocks.len());
        for (index, block) in chapter.blocks.iter().enumerate() {
            if let Block::Text { text, .. } = block {
                assert_eq!(&collected[index], text);
            }
        }
    });
}

#[test]
fn salvage_individual_records_and_protect_future_state() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("state.json");
    let stamp = Fingerprint {
        size: 1,
        modified: 42,
        nanos: 0,
    };
    let mut store = Store::default();
    store.remember("intact".into(), stamp.clone(), Location::default());
    save_store(&file, &store).unwrap();
    let mut json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    json["books"]["invalid"] = serde_json::json!({"location":"bad"});
    std::fs::write(&file, json.to_string()).unwrap();
    let recovered = Store::load(&file);
    assert!(recovered.resume("intact", &stamp).is_some());
    assert!(save_store(&file, &recovered).is_err());
    json["version"] = serde_json::json!(500);
    std::fs::write(&file, json.to_string()).unwrap();
    assert!(save_store(&file, &Store::default()).is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), json.to_string());
}

#[test]
fn nested_chapter_and_oversized_resource_have_controlled_errors() {
    let cancel = AtomicBool::new(false);
    let xml = format!("{}a{}", "<div>".repeat(512), "</div>".repeat(512));
    assert!(
        parse_chapter(&xml, "c", &cancel)
            .unwrap_err()
            .contains("limits")
    );
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("size.epub");
    write_book(
        &file,
        "3.0",
        "",
        &[("c.xhtml", "<html><body>hello</body></html>")],
        &[],
    );
    let book = Book::open(&file, &cancel).unwrap();
    let item = book
        .epub
        .manifest()
        .by_href(&book.sections[0].href)
        .unwrap();
    assert!(resource_bytes(&item, 10).is_err());
}

#[gpui::test]
fn indented_explicit_break_advances_and_preserves_following_text(cx: &mut TestAppContext) {
    let chapter = chapter("<p style='text-indent:1em'><br/>Still readable</p><p>Last</p>");
    let cx = cx.add_empty_window();
    cx.update(|window, _| {
        let prefs = Preferences {
            publisher_styles: true,
            ..Preferences::default()
        };
        let mut start = ContentPoint::default();
        let mut seen = String::new();
        for _ in 0..10 {
            let p = layout_page_with_preferences(
                &chapter,
                start,
                PageGeometry::new(400., 140.),
                "Arial",
                20.,
                rgb(0).into(),
                rgb(0).into(),
                &HashMap::new(),
                &prefs,
                window,
            )
            .unwrap();
            assert!(p.end > start);
            for item in p.items {
                if let PageItem::Text { line, .. } = item {
                    seen.push_str(&line.text);
                }
            }
            start = p.end;
            if start.block == chapter.blocks.len() {
                break;
            }
        }
        assert_eq!(seen, "Still readableLast");
    });
}

#[test]
fn searchable_normalized_ranges_and_batches_and_semantic_export() {
    use super::search::{BookIndex, SearchOptions};
    let cancel = AtomicBool::new(false);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("search.epub");
    let xml = format!(
        "<html><body><h1>Heading</h1><p>CAFE\u{301} café caféine &lt;script&gt;</p><p>{}</p><table><tr><th>Year</th><td>2026</td></tr></table></body></html>",
        "word ".repeat(501)
    );
    write_book(&file, "3.0", "", &[("c.xhtml", &xml)], &[]);
    let book = Book::open(&file, &cancel).unwrap();
    let index = BookIndex::build(&book, &cancel).unwrap();
    let (results, count) = index
        .find(
            "café",
            SearchOptions {
                whole_word: true,
                ..Default::default()
            },
            &cancel,
        )
        .unwrap();
    assert_eq!(count, 2);
    let hit = &results[0];
    assert_eq!(
        &index.chapters[0].blocks[hit.start.block][hit.start.offset..hit.end.offset],
        "CAFE\u{301}"
    );
    assert_eq!(
        index
            .find(
                "café",
                SearchOptions {
                    case_sensitive: true,
                    whole_word: true,
                    offset: 0
                },
                &cancel
            )
            .unwrap()
            .1,
        1
    );
    let (batch, count) = index
        .find(
            "word",
            SearchOptions {
                offset: 400,
                ..Default::default()
            },
            &cancel,
        )
        .unwrap();
    assert_eq!((batch.len(), count), (101, 501));
    for n in [0, 25, 50, 75, 100] {
        let (href, point) = index.at_percent(n).unwrap();
        assert!(index.progress(&href, point).unwrap().abs_diff(n) <= 1);
    }
    let mut html = vec![];
    accessible::write_book(&book, &mut html, &cancel).unwrap();
    let html = String::from_utf8(html).unwrap();
    assert!(html.contains("<table>") && html.contains("<th ") && html.contains("<h1 "));
    assert!(!html.contains("<script>"));
}

#[test]
#[ignore = "release-mode performance fixture"]
fn benchmark_epub_index_open_and_query() {
    use std::time::Instant;
    let cancel = AtomicBool::new(false);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("large.epub");
    for count in [1, 1000] {
        let xml = format!(
            "<html><body><p>{}</p></body></html>",
            "A story with café and 字. ".repeat(250000 / count)
        );
        let names = (0..count)
            .map(|i| format!("ch{i}.xhtml"))
            .collect::<Vec<_>>();
        let entries = names
            .iter()
            .map(|n| (n.as_str(), xml.as_str()))
            .collect::<Vec<_>>();
        write_book(&file, "3.0", "", &entries, &[]);
        let started = Instant::now();
        let book = Book::open(&file, &cancel).unwrap();
        let open = started.elapsed();
        let now = Instant::now();
        let index = search::BookIndex::build(&book, &cancel).unwrap();
        let build = now.elapsed();
        let now = Instant::now();
        let (_, total) = index.find("café", Default::default(), &cancel).unwrap();
        assert_eq!(total, 250000);
        eprintln!(
            "{count} sections, package {open:?}, index {build:?}, query {:?}",
            now.elapsed()
        );
    }
}

#[gpui::test]
fn publisher_vertical_columns_preserve_graphemes_and_math_and_row_positions(
    cx: &mut TestAppContext,
) {
    let chapter = chapter(
        "<p style='writing-mode:vertical-rl'>日本語e\u{301}🎉</p><p><math><mfrac><mn>5</mn><mn>8</mn></mfrac></math></p><table><tr><th rowspan='2'>A</th><td>B</td></tr><tr><td>C</td></tr></table>",
    );
    assert!(all_text(&chapter).contains("(5/8)"));
    let Block::Text { kind, .. } = chapter.blocks.last().unwrap() else {
        panic!()
    };
    assert_eq!(kind.table_column, 1);
    cx.add_empty_window().update(|w, _| {
        let prefs = Preferences {
            publisher_styles: true,
            ..Default::default()
        };
        let page = layout_page_with_preferences(
            &chapter,
            ContentPoint::default(),
            PageGeometry::new(500., 500.),
            "Arial",
            20.,
            rgb(0).into(),
            rgb(0).into(),
            &HashMap::new(),
            &prefs,
            w,
        )
        .unwrap();
        assert_eq!(page.items.len(), 5);
        let PageItem::Text { range, .. } = &page.items[3] else {
            panic!()
        };
        assert_eq!(range.len(), "e\u{301}".len());
        assert_eq!(page.end.block, 1);
    });
}

#[gpui::test]
fn fixed_page_scales_coordinates_and_falls_back_without_clipping(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixed.epub");
    let xml = r#"<html><head><meta name="viewport" content="width=800, height=600"/></head>
        <body><p style="position:absolute;left:100px;top:50px;font-size:32px">Top</p>
        <p style="position:absolute;left:200px;top:400px;font-size:32px">Bottom</p></body></html>"#;
    write_book(
        &path,
        "3.0",
        r#"<meta property="rendition:layout">pre-paginated</meta>"#,
        &[("page.xhtml", xml)],
        &[],
    );
    let cancel = AtomicBool::new(false);
    let book = Book::open(&path, &cancel).unwrap();
    let chapter = book.chapter(&book.sections[0].href, &cancel).unwrap();
    cx.add_empty_window().update(|w, _| {
        let mut draw = |width| {
            layout_page_with_preferences(
                &chapter,
                ContentPoint::default(),
                PageGeometry {
                    width,
                    height: 300.,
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
            .unwrap()
        };
        let page = draw(400.);
        assert_eq!(page.end.block, 2);
        assert!(matches!(&page.items[0],PageItem::Text{block:0,x,y,..} if *x==50. && *y==25.));
        assert!(matches!(&page.items[1],PageItem::Text{block:1,x,y,..} if *x==100. && *y==200.));
        let narrow = draw(180.);
        assert_eq!(narrow.end.block, 2);
        assert!(matches!(&narrow.items[0], PageItem::Text{x,..} if *x==0.));
    });
}

#[gpui::test]
fn mixed_spine_respects_item_layout_direction_and_relative_placement(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mixed.epub");
    let page = r#"<html><head><meta name="viewport" content="width=800,height=600"/></head><body><p style="position:absolute; right:25%; width:50%; bottom:10%;height:20%;font-size:28px">Page</p></body></html>"#;
    write_custom_book(
        &path,
        "3.0",
        r#"<meta property="rendition:layout">pre-paginated</meta>"#,
        &[("one.xhtml", page), ("two.xhtml", page)],
        &[],
        "",
        |opf| {
            opf.replace("<spine>", r#"<spine page-progression-direction="rtl">"#)
                .replace(
                    r#"idref="c1""#,
                    r#"idref="c1" properties="rendition:layout-reflowable""#,
                )
        },
    );
    let cancel = AtomicBool::new(false);
    let book = Book::open(&path, &cancel).unwrap();
    assert!(book.rtl);
    let fixed = book.chapter("/book/one.xhtml", &cancel).unwrap();
    assert!(fixed.fixed.is_some());
    assert!(
        book.chapter("/book/two.xhtml", &cancel)
            .unwrap()
            .fixed
            .is_none()
    );
    cx.add_empty_window().update(|w, _| {
        let page = layout_page_with_preferences(
            &fixed,
            ContentPoint::default(),
            PageGeometry {
                width: 400.,
                height: 300.,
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
        assert!(matches!(&page.items[0],PageItem::Text{x,y,..} if *x==100. && *y==210.));
    });
}

#[gpui::test]
fn screen_css_uses_child_combinators_logical_alignment_and_inherited_sizes(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("screen.epub");
    let xml = r#"<html><head>
        <style media="print">p { display:none; }</style>
        <style>@media screen {body&gt;p { margin: 1em 3em 2em; font-size:125%;line-height:120%;text-align:start }}
        @media print { p {display:none} }</style></head>
        <body dir="rtl"><p>مرحبا</p><div><p>Next</p></div></body></html>"#;
    write_book(&path, "3.0", "", &[("screen.xhtml", xml)], &[]);
    let cancel = AtomicBool::new(false);
    let chapter = Book::open(&path, &cancel)
        .unwrap()
        .chapter("/book/screen.xhtml", &cancel)
        .unwrap();
    assert_eq!(chapter.blocks.len(), 2);
    assert!(
        matches!(&chapter.blocks[0],Block::Text{kind,..} if kind.margin_before==Some(1000) && kind.margin_after==Some(2000))
    );
    assert!(matches!(&chapter.blocks[1],Block::Text{kind,..} if kind.font_scale.is_none()));
    cx.add_empty_window().update(|w,_| {
        let page=layout_page_with_preferences(&chapter,ContentPoint::default(),PageGeometry::new(550.,500.),"Arial",20.,
            rgb(0).into(),rgb(0).into(),&HashMap::new(),&Preferences{publisher_styles:true,..Default::default()},w).unwrap();
        assert!(matches!(&page.items[0],PageItem::Text{x,height,..} if *x>100. && (*height-30.).abs()<0.01));
    });
}

#[test]
fn ruby_math_alternatives_and_nested_tables_preserve_reading_order() {
    let ch = chapter(
        "<p><ruby>漢<rp>(</rp><rt>かん</rt><rp>)</rp></ruby></p><math><semantics><mroot><mn>8</mn><mn>3</mn></mroot><annotation encoding='application/x-tex'>duplicate</annotation></semantics></math><p><math><msqrt><mn>9</mn></msqrt></math></p><table><tr><td>A<table><tr><td>inner</td><td>B</td></tr></table>end</td><td>next</td></tr></table>",
    );
    let all = all_text(&ch);
    assert!(
        all.contains("漢(かん)")
            && all.contains("root(8,3)")
            && all.contains("√(9)")
            && !all.contains("duplicate"),
        "{all}"
    );
    let cells = ch
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Text { text, kind, .. } if kind.table_row.is_some() => Some((text, kind)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(cells.len(), 2);
    assert_eq!(cells[0].0, "A\ninner\nB\nend");
    assert_eq!(cells[1].0, "next");
    assert_eq!(cells[1].1.table_column, 1);
}

#[test]
fn spine_follows_foreign_resource_fallback_to_readable_text() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fallback.epub");
    write_custom_book(
        &path,
        "3.0",
        "",
        &[("foreign.dat", "foreign")],
        &[(
            "reader.xhtml",
            "application/xhtml+xml",
            b"<html><body><p>Readable alternative</p></body></html>",
        )],
        "",
        |opf| {
            opf.replace(
                r#"href="foreign.dat" media-type="application/xhtml+xml""#,
                r#"href="foreign.dat" media-type="application/x-example" fallback="r0""#,
            )
        },
    );
    let cancel = AtomicBool::new(false);
    let book = Book::open(&path, &cancel).unwrap();
    assert_eq!(book.sections[0].href, "/book/reader.xhtml");
    assert!(
        all_text(&book.chapter(&book.sections[0].href, &cancel).unwrap())
            .contains("Readable alternative")
    );
}

#[gpui::test]
fn mathml_layout_keeps_linear_offsets_for_inline_fractions_scripts_radicals_and_matrices(
    cx: &mut TestAppContext,
) {
    let ch = chapter(
        r#"<p>Given <math>
    <mfrac><msup><mi>x</mi><mn>2</mn></msup><msqrt><mn>9</mn></msqrt></mfrac>
    </math> now.</p><math display="block"><mtable>
    <mtr><mtd><mn>1</mn></mtd><mtd><mn>3</mn></mtd></mtr>
    <mtr><mtd><mn>4</mn></mtd><mtd><mn>5</mn></mtd></mtr>
    </mtable></math>"#,
    );
    let quote = selected_text(
        &ch,
        ContentPoint::default(),
        ContentPoint {
            block: 2,
            offset: 0,
        },
    );
    assert_eq!(quote, "Given (x2/√(9)) now.\n\n1,3;4,5");
    let Block::Text { kind, text, .. } = &ch.blocks[0] else {
        panic!()
    };
    assert_eq!(
        kind.math[0].description(text),
        "fraction x superscript 2 over square root of 9 end root end fraction"
    );
    cx.add_empty_window().update(|w, _| {
        let page = layout_page(
            &ch,
            ContentPoint::default(),
            PageGeometry::new(600., 520.),
            "Arial",
            22.,
            rgb(0).into(),
            rgb(0).into(),
            &HashMap::new(),
            w,
        )
        .unwrap();
        assert_eq!(page.end.block, 2);
        assert_eq!(
            page.items
                .iter()
                .filter(|i| matches!(i, PageItem::Rule { .. }))
                .count(),
            2
        );
        let pos = |s: &str| {
            page.items
                .iter()
                .find_map(|i| {
                    let PageItem::Text {
                        block,
                        line,
                        x,
                        y,
                        range,
                        ..
                    } = i
                    else {
                        return None;
                    };
                    let Block::Text { text, .. } = &ch.blocks[*block] else {
                        panic!()
                    };
                    assert_eq!(line.text.as_ref(), &text[range.clone()]);
                    // Compare baselines. Rounded digits overshoot the cap height.
                    (line.text.as_ref() == s).then_some((*x, *y + f32::from(line.ascent)))
                })
                .unwrap()
        };
        assert!(pos("2").1 < pos("x").1 && pos("x").1 < pos("9").1);
        assert!(pos("1").1 < pos("4").1 && pos("1").0 < pos("3").0);
        assert_eq!(pos("1").0, pos("4").0);
        assert!((pos("3").1 - pos("1").1).abs() < 0.001);
    });
}

#[gpui::test]
fn mathml_reflows_on_narrow_pages_and_advances_past_oversized_formulas(cx: &mut TestAppContext) {
    let ch = chapter(&format!(
        "<p>Start <math><mfrac><mn>1</mn><mn>2</mn></mfrac></math> after a formula <math><mfrac><mn>{}</mn><mn>5</mn></mfrac></math> end</p>",
        "6".repeat(60)
    ));
    cx.add_empty_window().update(|w, _| {
        let mut cursor = ContentPoint::default();
        for _ in 0..100 {
            let p = layout_page(
                &ch,
                cursor,
                PageGeometry {
                    width: 95.,
                    height: 64.,
                    margin_x: 0.,
                    margin_y: 0.,
                },
                "Arial",
                18.,
                rgb(0).into(),
                rgb(0).into(),
                &HashMap::new(),
                w,
            )
            .unwrap();
            assert!(p.end > cursor);
            cursor = p.end;
            if cursor.block == 1 {
                return;
            }
        }
        panic!("pagination stalled");
    });
}

#[test]
fn tex_delimiters_are_scoped_to_readable_prose() {
    let ch = chapter(
        r#"<p>Given \(x^2\), $y_1$ and $$\frac{2}{3}$$</p>
        <p>The prices are $3 and $9. A literal \$ and \( \Unknown{t} \).</p>
        <pre>\(pre\)</pre><code>$code$</code>
        <p><script type="math/tex; mode=display"><![CDATA[\sqrt{81}]]></script></p>
        <p><script type="application/javascript">$$hidden$$</script></p>
        <math><semantics><mi>k</mi><annotation encoding="application/x-tex">\(duplicate\)</annotation></semantics></math>
        <p>\[a &lt; b\]</p>"#,
    );
    let text = all_text(&ch);
    assert!(text.contains("Given x2, y1 and"), "{text}");
    assert!(
        text.contains("(2/3)") && text.contains("√(81)") && text.contains("a<b"),
        "{text}"
    );
    assert!(
        text.contains("$3 and $9")
            && text.contains(r"\Unknown{t}")
            && text.contains(r"\(pre\)")
            && text.contains("$code$"),
        "{text}"
    );
    assert!(!text.contains("hidden") && !text.contains("duplicate"));
}

#[gpui::test]
fn tex_and_mathml_use_real_math_glyphs_assemblies_rules_and_token_offsets(cx: &mut TestAppContext) {
    let ch = chapter(
        r#"<p>Area \(\frac{\pi r^2}{2}\)</p>
        <math display="block"><mrow><mo stretchy="true">(</mo><mfrac><mn>1</mn><mfrac><mn>2</mn><mn>3</mn></mfrac></mfrac><mo stretchy="true">)</mo></mrow></math>
        <p>\[\sum_{i=0}^{n} i\]</p>"#,
    );
    cx.add_empty_window().update(|w, _| {
        let page = layout_page(
            &ch,
            ContentPoint::default(),
            PageGeometry::new(820., 720.),
            "Arial",
            24.,
            rgb(0).into(),
            rgb(0).into(),
            &HashMap::new(),
            w,
        )
        .unwrap();
        let mut glyphs = 0;
        let mut bars = 0;
        let mut tall = false;
        let mut sum = false;
        for item in &page.items {
            match item {
                PageItem::Text {
                    math_image: Some(image),
                    block,
                    range,
                    line,
                    height,
                    ..
                } => {
                    let Block::Text { text, .. } = &ch.blocks[*block] else {
                        panic!()
                    };
                    assert_eq!(&text[range.clone()], line.text.as_ref());
                    assert!(image.as_bytes(0).unwrap().chunks_exact(4).any(|p| p[3] > 0));
                    glyphs += 1;
                    if line.text.as_ref() == "(" && *height > 40. {
                        tall = true;
                    }
                    if line.text.as_ref() == "∑" {
                        sum = true;
                    }
                }
                PageItem::Rule { math: true, .. } => bars += 1,
                _ => {}
            }
        }
        assert!(
            glyphs >= 12 && bars == 3 && tall && sum,
            "glyphs {glyphs} bars {bars} tall {tall} sum {sum} text {}",
            all_text(&ch)
        );
    });
}

const PROJECTED_MATH: &str = r#"<html><head><meta name="viewport" content="width=800,height=600"/></head>
<body><div style="position:absolute;left:70px;top:35px;width:650px;height:500px;perspective:1000px;transform:rotate(3deg);transform-style:preserve-3d">
<p style="position:absolute;left:25px;top:30px;width:540px;height:130px;font-size:28px;transform:rotateY(22deg) translateZ(20px)">Evaluate \(\frac{\pi r^2}{2}\) at the origin.</p>
<p style="position:absolute;left:25px;top:220px;width:540px;height:200px;font-size:26px;transform:rotateX(18deg)">\(\int_0^\pi \sin x\,dx + \sqrt[3]{x^2+y^2}\)</p>
</div></body></html>"#;

fn projected_math_page(ch: &Chapter, w: &mut gpui::Window) -> Page {
    fixed_sample(ch, &HashMap::new(), w)
}
fn fixed_sample(ch: &Chapter, images: &HashMap<usize, ImageSlot>, w: &mut gpui::Window) -> Page {
    layout_page_with_preferences(
        ch,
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
        images,
        &Preferences {
            publisher_styles: true,
            ..Default::default()
        },
        w,
    )
    .unwrap()
}

#[gpui::test]
fn projected_equations_keep_glyphs_and_rules_on_the_same_plane(cx: &mut TestAppContext) {
    let chapter = parse_chapter(PROJECTED_MATH, "/page.xhtml", &AtomicBool::new(false)).unwrap();
    cx.add_empty_window().update(|w, _| {
        let p = projected_math_page(&chapter, w);
        assert_eq!(p.end.block, 2);
        assert!(p.items.iter().any(
            |i| matches!(i,PageItem::Rule{math:true,plane:Some(plane),..} if !plane.affine())
        ));
        assert!(p.items.iter().any(|i| matches!(
            i,
            PageItem::Text {
                math_image: Some(_),
                ..
            }
        )));
        for item in &p.items {
            let (x, y, w, h) = p.item_bounds(item);
            assert!(x >= 0. && y >= 0. && x + w <= 800.5 && y + h <= 600.5);
        }
    });
}

#[gpui::test]
#[ignore = "measure TeX conversion and projected OpenType MATH layout in release builds"]
fn benchmark_epub_projected_math(cx: &mut TestAppContext) {
    let mut parse = Vec::new();
    let mut layout = Vec::new();
    cx.add_empty_window().update(|w, _| {
        for _ in 0..21 {
            let now = Instant::now();
            let chapter =
                parse_chapter(PROJECTED_MATH, "/page.xhtml", &AtomicBool::new(false)).unwrap();
            parse.push(now.elapsed());
            let now = Instant::now();
            let page = projected_math_page(&chapter, w);
            layout.push(now.elapsed());
            assert!(page.transforms.len() > 4);
            assert!(page.items.iter().any(|i| matches!(
                i,
                PageItem::Text {
                    math_image: Some(_),
                    ..
                }
            )));
        }
    });
    for (label, mut times) in [
        ("TeX chapter parse", parse),
        ("Perspective + OpenType MATH page", layout),
    ] {
        let first = times[0];
        times.sort();
        eprintln!(
            "{label} first {first:?} median {:?} p95 {:?}",
            times[10], times[19]
        );
    }
}

const CROSSING: &str = r#"<div style="position:absolute;perspective:900px;transform-style:preserve-3d">
<img src="a.png" style="position:absolute;left:200px;top:150px;width:400px;height:200px;transform:rotateY(30deg)"/>
<img src="b.png" style="position:absolute;left:200px;top:150px;width:400px;height:200px;transform:rotateY(-30deg)"/>
</div>"#;

fn layers_fixture(body: &str) -> (Chapter, HashMap<usize, ImageSlot>) {
    let xml = format!(
        r#"<html><head><meta name="viewport" content="width=800,height=600"/></head><body>{body}</body></html>"#
    );
    let chapter = parse_chapter(&xml, "/page.xhtml", &AtomicBool::new(false)).unwrap();
    let images = [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]]
        .into_iter()
        .enumerate()
        .map(|(i, c)| {
            (
                i,
                ImageSlot::from_result(Some(ImageAsset {
                    width: 2.,
                    height: 2.,
                    image: crate::image_viewer::render_image_from_rgba(
                        image::RgbaImage::from_pixel(2, 2, image::Rgba(c)),
                    ),
                })),
            )
        })
        .collect();
    (chapter, images)
}
fn scene_pixel(p: &Page, x: f32, y: f32) -> [u8; 4] {
    let scene = p.scene.as_ref().unwrap();
    let image = scene.image.as_ref().unwrap();
    let i = (x - scene.left - scene.offset.0) as usize
        + (y - scene.top - scene.offset.1) as usize * image.size(0).width.0 as usize;
    image.as_bytes(0).unwrap()[4 * i..4 * i + 4]
        .try_into()
        .unwrap()
}

#[gpui::test]
fn crossing_planes_exchange_visible_pixels_and_click_targets(cx: &mut TestAppContext) {
    let nested = format!(
        "<div style='position:absolute;isolation:isolate'>{}</div>",
        CROSSING
            .replace(
                "<img src=\"a.png\"",
                "<div style='position:absolute;transform-style:preserve-3d'><img src=\"a.png\""
            )
            .replace("<img src=\"b.png\"", "</div><img src=\"b.png\"")
    );
    for body in [CROSSING, &nested] {
        let (ch, images) = layers_fixture(body);
        cx.add_empty_window().update(|w, _| {
            let p = fixed_sample(&ch, &images, w);
            assert_eq!(scene_pixel(&p, 320., 235.), [0, 0, 255, 255]);
            assert_eq!(scene_pixel(&p, 480., 235.), [0, 255, 0, 255]);
            assert_eq!(p.front_at(point(px(320.), px(235.))), Some(0));
            assert_eq!(p.front_at(point(px(480.), px(235.))), Some(1));
        });
    }
}

#[gpui::test]
fn isolated_groups_apply_opacity_once_and_respect_pointer_events(cx: &mut TestAppContext) {
    let (ch, images) = layers_fixture(
        r#"
    <div style="position:absolute;z-index:2;opacity:50%;pointer-events:none">
    <img src="a.png" style="position:absolute;width:60px;height:60px;z-index:-1"/>
    <img src="b.png" style="position:absolute;width:60px;height:60px"/>
    </div>
    <div style="position:absolute;z-index:1">
    <img src="c.png" style="position:absolute;width:60px;height:60px;z-index:99"/>
    </div>"#,
    );
    cx.add_empty_window().update(|w, _| {
        let p = fixed_sample(&ch, &images, w);
        assert_eq!(scene_pixel(&p, 30., 30.), [128, 128, 0, 255]);
        assert_eq!(p.front_at(point(px(30.), px(30.))), Some(2));
    });
}

#[gpui::test]
#[ignore = "measure per-pixel visibility of crossing perspective layers"]
fn benchmark_epub_intersecting_planes(cx: &mut TestAppContext) {
    let (ch, images) = layers_fixture(CROSSING);
    let mut times = Vec::new();
    cx.add_empty_window().update(|w, _| {
        for _ in 0..21 {
            let start = Instant::now();
            let p = fixed_sample(&ch, &images, w);
            times.push(start.elapsed());
            assert_ne!(scene_pixel(&p, 320., 235.), scene_pixel(&p, 480., 235.));
        }
    });
    let first = times[0];
    times.sort();
    eprintln!(
        "Crossing perspective planes first {first:?} median {:?} p95 {:?}",
        times[10], times[19]
    );
}

#[test]
fn tex_macros_environments_and_semantic_fallback_are_scoped() {
    let ch = chapter(
        r#"
        <p>\newcommand{\bookratio}[2]{\frac{#1}{#2}}</p>
        <p>\(\bookratio{a}{b}\)</p>
        <p>\begin{align*}x &amp;= 1 \\ y &amp;= 2\end{align*}</p>
        <p>\begin{pmatrix}1 &amp; 2 \\ 3 &amp; 4\end{pmatrix}</p>
        <p><math><semantics><annotation encoding="application/x-tex">\sqrt{49}</annotation></semantics></math></p>
        <p>\(\newcommand{\myvar}{q}\myvar\) \(\myvar\)</p>
        <p>\newcommand{\looped}{\looped}\(\looped\)</p>
        <pre>\begin{matrix}A\end{matrix}</pre>"#,
    );
    let text = all_text(&ch);
    assert!(text.contains("(a/b)") && text.contains("√(49)"), "{text}");
    assert!(
        text.contains("x=1") && text.contains("y=2") && text.contains("1,2;3,4"),
        "{text}"
    );
    assert!(
        text.contains(r"q \(\myvar\)")
            && text.contains(r"\(\looped\)")
            && text.contains(r"\begin{matrix}"),
        "{text}"
    );
    assert!(all_text(&chapter(r"<p>\(\bookratio{1}{2}\)</p>")).contains(r"\bookratio"));
}

#[gpui::test]
fn math_display_colors_limits_and_fences(cx: &mut TestAppContext) {
    let ch = chapter(
        r##"<p>Before<math display="block" mathcolor="#ff0000" mathbackground="#00ff00"><mfrac><mi>a</mi><mi>b</mi></mfrac></math>After</p>
       <p><math><mfenced open="[" close="]" separators="; |"><mi>x</mi><mi>y</mi><mi>z</mi><mi>w</mi></mfenced></math></p>
       <p>\(\textcolor{blue}{T}\)</p>
       <p><math><munderover><mo>∑</mo><mi>i</mi><mi>n</mi></munderover></math></p>"##,
    );
    let text = all_text(&ch);
    assert!(text.contains("[x;y|z|w]") && text.contains('T'), "{text}");
    let Block::Text {
        text: last, kind, ..
    } = ch.blocks.last().unwrap()
    else {
        panic!()
    };
    assert_eq!(kind.math[0].description(last), "∑ from i to n");
    cx.add_empty_window().update(|w, _| {
        let page = projected_math_page(&ch, w);
        let mut colors = Vec::new();
        let mut tokens = HashMap::new();
        for item in &page.items {
            match item {
                PageItem::Rule { ink: Some(c), .. } => colors.push(c.to_rgb()),
                PageItem::Text {
                    line,
                    x,
                    y,
                    math_image,
                    ..
                } => {
                    tokens.insert(line.text.to_string(), (*x, *y));
                    if matches!(line.text.as_ref(), "a" | "b" | "T") {
                        let bytes = math_image.as_ref().unwrap().as_bytes(0).unwrap();
                        assert!(
                            bytes.chunks_exact(4).any(|p| p[3] > 0
                                && if line.text.as_ref() == "T" {
                                    p[0] > 250
                                } else {
                                    p[2] > 250
                                }),
                            "{}",
                            line.text
                        );
                    }
                }
                _ => {}
            }
        }
        assert!(
            colors.iter().any(|c| c.g > 0.99) && colors.iter().any(|c| c.r > 0.99),
            "{colors:?}"
        );
        assert!(
            tokens["a"].0 > 360.
                && tokens["Before"].1 < tokens["a"].1
                && tokens["b"].1 < tokens["After"].1
        );
        assert!(tokens.contains_key("T") && tokens.contains_key("[") && tokens.contains_key("]"));
    });
}

#[gpui::test]
fn automatic_wrappers_allow_descendants_to_compete_with_outer_layers(cx: &mut TestAppContext) {
    for (wrapper, front) in [
        ("", 0),
        ("isolation:isolate", 1),
        ("transform:translateX(0px)", 1),
        ("z-index:-2", 1),
    ] {
        let (ch, images) = layers_fixture(&format!(
            r#"
        <div style="position:absolute;{wrapper}"><img src="a.png" style="position:absolute;z-index:5;width:60px;height:60px"/></div>
        <img src="b.png" style="position:absolute;z-index:1;width:60px;height:60px"/>"#
        ));
        cx.add_empty_window().update(|w, _| {
            let p = fixed_sample(&ch, &images, w);
            assert_eq!(
                p.front_at(point(px(30.), px(30.))),
                Some(front),
                "{wrapper}"
            );
            assert!(matches!(p.items.last(),Some(PageItem::Image{block,..}) if *block==front));
            assert!(p.scene.as_ref().unwrap().image.is_none());
        });
    }
}

#[test]
fn numbered_equations_count_within_a_chapter_and_annotations_fall_back() {
    let pair = chapter(
        r#"<p>\begin{equation}a\end{equation}</p><p>\begin{equation}b\end{equation}</p>
        <p><math><annotation encoding="application/x-tex">\(\sqrt{64}\)</annotation></math></p>
        <p><math><annotation encoding="application/x-tex">\Unknown{raw}</annotation></math></p>"#,
    );
    let text = all_text(&pair);
    assert!(
        text.contains("a(1)")
            && text.contains("b(2)")
            && text.contains("√(64)")
            && text.contains(r"\Unknown{raw}"),
        "{text}"
    );
    assert!(all_text(&chapter(r"<p>\begin{equation}c\end{equation}</p>")).contains("c(1)"));
}

#[gpui::test]
fn aligned_rows_keep_distinct_baselines_and_aligned_operators(cx: &mut TestAppContext) {
    let ch = chapter(
        r"<p>\newcommand{\half}[1]{\frac{#1}{2}}</p>
    <p>\begin{align*}x &amp;= \sqrt{9}\\ y &amp;= \half{x}\end{align*}</p>",
    );
    cx.add_empty_window().update(|w, _| {
        let p = projected_math_page(&ch, w);
        let equals = p
            .items
            .iter()
            .filter_map(|i| match i {
                PageItem::Text {
                    line,
                    math_image: Some(_),
                    x,
                    y,
                    ..
                } if line.text.as_ref() == "=" => Some((*x, *y)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(equals.len(), 2, "{}", all_text(&ch));
        assert!(
            equals[1].1 - equals[0].1 > 15. && (equals[1].0 - equals[0].0).abs() < 1.,
            "{equals:?}"
        );
    });
}
