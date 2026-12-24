use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

use super::styling::{ElementStyle, Stylesheet, em_length, font_scale, line_scale, screen_media};
use quick_xml::{
    Reader, Writer,
    events::{BytesStart, Event},
};
use rbook::{Epub, epub::toc::EpubTocEntry};

const COVER_HREF: &str = "explorer:epub-cover";

#[derive(Clone, Debug)]
pub(super) struct Section {
    pub href: String,
    pub title: String,
}

#[derive(Clone, Debug)]
pub(super) struct TocItem {
    pub title: String,
    pub target: Option<String>,
    pub depth: usize,
}

const MIB: usize = 1024 * 1024;

// Bound the decompressed output, including entries with inaccurate size metadata.
struct LimitedBuffer {
    bytes: Vec<u8>,
    limit: usize,
}
impl std::io::Write for LimitedBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > self.limit - self.bytes.len() {
            return Err(std::io::Error::other("EPUB resource too large"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(crate) fn resource_bytes(
    entry: &rbook::epub::manifest::EpubManifestEntry<'_>,
    limit: usize,
) -> Result<Vec<u8>, String> {
    let mut writer = LimitedBuffer {
        bytes: vec![],
        limit,
    };
    entry.copy_bytes(&mut writer).map_err(|e| e.to_string())?;
    Ok(writer.bytes)
}

fn resource_text(
    entry: &rbook::epub::manifest::EpubManifestEntry<'_>,
    limit: usize,
) -> Result<String, String> {
    let bytes = resource_bytes(entry, limit)?;
    if bytes.starts_with(&[0xfe, 0xff]) || bytes.starts_with(&[0xff, 0xfe]) {
        let little = bytes[0] == 0xff;
        return char::decode_utf16(bytes[2..].chunks_exact(2).map(|b| {
            if little {
                u16::from_le_bytes([b[0], b[1]])
            } else {
                u16::from_be_bytes([b[0], b[1]])
            }
        }))
        .collect::<Result<String, _>>()
        .map_err(|e| e.to_string());
    }
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

pub(super) struct Book {
    styles: Mutex<HashMap<String, Arc<Stylesheet>>>,
    parsed: Mutex<HashMap<String, Weak<Chapter>>>,
    pub fixed: bool,
    fixed_sections: HashSet<String>,
    pub rtl: bool,
    pub epub: Arc<Epub>,
    pub title: String,
    pub sections: Vec<Section>,
    pub toc: Vec<TocItem>,
    pub cover_href: Option<String>,
    cover_chapter: Option<Chapter>,
    cover_aliases: Vec<String>,
}

fn can_display(resource: &rbook::epub::manifest::EpubManifestEntry<'_>) -> bool {
    matches!(
        resource.media_type(),
        "application/xhtml+xml"
            | "text/html"
            | "image/svg+xml"
            | "image/png"
            | "image/jpeg"
            | "image/gif"
            | "image/webp"
            | "image/avif"
    )
}

impl Book {
    pub fn open(path: &Path, cancel: &AtomicBool) -> Result<Self, String> {
        check_cancel(cancel)?;
        let epub = Epub::open(path).map_err(|e| format!("Could not open EPUB: {e}"))?;
        let fixed_default = epub
            .metadata()
            .by_property("rendition:layout")
            .any(|meta| meta.value() == "pre-paginated");
        let mut fixed_sections = HashSet::new();
        let direction = epub.spine().page_direction();
        let rtl = direction.is_rtl()
            || (direction.is_default()
                && epub.metadata().language().is_some_and(|lang| {
                    matches!(
                        lang.value()
                            .split(['-', '_'])
                            .next()
                            .unwrap_or_default()
                            .to_ascii_lowercase()
                            .as_str(),
                        "ar" | "fa" | "he" | "ur" | "ps" | "yi" | "dv" | "syr"
                    )
                }));
        // Obfuscated fonts can be skipped while reading unencrypted text.
        if epub.contains_resource("/META-INF/encryption.xml") {
            let mut out = LimitedBuffer {
                bytes: vec![],
                limit: MIB,
            };
            epub.copy_resource("/META-INF/encryption.xml", &mut out)
                .map_err(|e| e.to_string())?;
            let encryption = String::from_utf8(out.bytes).map_err(|e| e.to_string())?;
            check_encryption(&encryption)?;
        }
        let title = epub
            .metadata()
            .title()
            .map(|title| title.value().to_owned())
            .unwrap_or_else(|| {
                path.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            });
        let mut toc = Vec::new();
        if let Some(contents) = epub.toc().contents() {
            for entry in contents.iter() {
                collect_toc(entry, 0, &mut toc);
            }
        }
        for item in &mut toc {
            let usable = item.target.as_deref().is_some_and(|target| {
                epub.manifest()
                    .by_href(target.split('#').next().unwrap_or(target))
                    .as_ref()
                    .is_some_and(can_display)
            });
            if !usable {
                item.target = None;
            }
        }
        let mut sections = Vec::new();
        for entry in epub.spine().iter().filter(|entry| entry.is_linear()) {
            let Some(resource) = entry.manifest_entry() else {
                continue;
            };
            let resource = if can_display(&resource) {
                resource
            } else {
                resource
                    .fallbacks()
                    .take(16)
                    .find(can_display)
                    .unwrap_or(resource)
            };
            let href = resource.href().path().as_str().to_owned();
            let mut positioned = fixed_default;
            for property in entry.properties().iter() {
                if property == "rendition:layout-pre-paginated" {
                    positioned = true;
                }
                if property == "rendition:layout-reflowable" {
                    positioned = false;
                }
            }
            if positioned {
                fixed_sections.insert(href.clone());
            }
            let title = toc
                .iter()
                .find(|item| {
                    item.target
                        .as_ref()
                        .is_some_and(|target| target.split('#').next() == Some(href.as_str()))
                })
                .map(|item| item.title.clone())
                .unwrap_or_else(|| format!("Section {}", sections.len() + 1));
            sections.push(Section { href, title });
        }
        if sections.is_empty() {
            return Err("This EPUB has no readable chapters.".into());
        }
        // Only inspect the declared cover and, when needed, the opening
        // document. The rest of the book remains lazily loaded.
        let cover_image = epub
            .manifest()
            .cover_image()
            .map(|entry| entry.href().path().as_str().to_owned());
        let declared_cover = epub.toc().landmarks().and_then(find_cover_document);
        let read_chapter = |href: &str| {
            let resource = epub.manifest().by_href(href)?;
            if !matches!(
                resource.media_type(),
                "application/xhtml+xml" | "text/html" | "image/svg+xml"
            ) {
                return None;
            }
            parse_chapter(&resource_text(&resource, 16 * MIB).ok()?, href, cancel)
                .ok()
                .filter(|chapter| !chapter.blocks.is_empty())
        };
        let mut cover = declared_cover
            .as_ref()
            .and_then(|href| read_chapter(href).map(|chapter| (href.clone(), chapter)));
        if cover.is_none() {
            if let Some(href) = &declared_cover {
                sections.retain(|section| section.href != *href);
                toc.retain(|item| {
                    item.target
                        .as_deref()
                        .and_then(|target| target.split('#').next())
                        != Some(href)
                });
            }
        }
        if sections.is_empty() && cover.is_none() {
            return Err("This EPUB has no readable chapters.".into());
        }
        let mut cover_aliases = Vec::new();
        if let Some(image) = &cover_image {
            let first_href = sections
                .first()
                .map(|section| section.href.clone())
                .unwrap_or_default();
            if cover.as_ref().is_none_or(|(href, _)| *href != first_href) {
                if let Some(chapter) = read_chapter(&first_href) {
                    if matches!(chapter.blocks.as_slice(), [Block::Image { source: ImageSource::Resource(href), .. }] if href.split('#').next() == Some(image.as_str()))
                    {
                        if cover.is_none() {
                            cover = Some((first_href, chapter));
                        } else {
                            cover_aliases.push(first_href.clone());
                            sections.remove(0);
                        }
                    }
                }
            }
            if cover.is_none() {
                cover = Some((
                    COVER_HREF.into(),
                    Chapter {
                        blocks: vec![Block::Image {
                            source: ImageSource::Resource(image.clone()),
                            alt: String::new(),
                        }],
                        anchors: HashMap::new(),
                        is_cover: true,
                        ..Chapter::default()
                    },
                ));
            }
        }
        let (cover_href, cover_chapter) = if let Some((href, mut chapter)) = cover {
            chapter.is_cover = true;
            sections.retain(|section| section.href != href);
            sections.insert(
                0,
                Section {
                    href: href.clone(),
                    title: "Cover".into(),
                },
            );
            for item in &mut toc {
                if item.target.as_deref().is_some_and(|target| {
                    target.split('#').next().is_some_and(|target| {
                        target == href || cover_aliases.iter().any(|alias| alias == target)
                    })
                }) {
                    item.target = Some(href.clone());
                }
            }
            toc.retain(|item| item.target.as_deref() != Some(href.as_str()));
            (Some(href), Some(chapter))
        } else {
            (None, None)
        };
        if !toc.iter().any(|item| item.target.is_some()) {
            toc = sections
                .iter()
                .filter(|section| Some(&section.href) != cover_href.as_ref())
                .map(|section| TocItem {
                    title: section.title.clone(),
                    target: Some(section.href.clone()),
                    depth: 0,
                })
                .collect();
        }
        if let Some(href) = &cover_href {
            toc.insert(
                0,
                TocItem {
                    title: "Cover".into(),
                    target: Some(href.clone()),
                    depth: 0,
                },
            );
        }
        check_cancel(cancel)?;
        Ok(Self {
            fixed: fixed_default || !fixed_sections.is_empty(),
            fixed_sections,
            rtl,
            styles: Mutex::default(),
            parsed: Mutex::default(),
            epub: Arc::new(epub),
            title,
            sections,
            toc,
            cover_href,
            cover_chapter,
            cover_aliases,
        })
    }

    pub fn shared_chapter(&self, href: &str, cancel: &AtomicBool) -> Result<Arc<Chapter>, String> {
        check_cancel(cancel)?;
        if let Some(chapter) = self
            .parsed
            .lock()
            .ok()
            .and_then(|cache| cache.get(href)?.upgrade())
        {
            return Ok(chapter);
        }
        let chapter = Arc::new(self.chapter(href, cancel)?);
        if let Ok(mut cache) = self.parsed.lock() {
            if cache.len() > 32 {
                cache.retain(|_, v| v.strong_count() > 0);
            }
            cache.insert(href.to_owned(), Arc::downgrade(&chapter));
        }
        Ok(chapter)
    }

    pub fn chapter(&self, href: &str, cancel: &AtomicBool) -> Result<Chapter, String> {
        self.read_chapter(href, cancel, true)
    }

    pub fn note_chapter(&self, href: &str, cancel: &AtomicBool) -> Result<Chapter, String> {
        // A referenced note may be hidden in the main reading flow. Only its
        // explicitly addressed range will be shown by the preview.
        self.read_chapter(href, cancel, false)
    }

    fn read_chapter(
        &self,
        href: &str,
        cancel: &AtomicBool,
        visible_only: bool,
    ) -> Result<Chapter, String> {
        check_cancel(cancel)?;
        if self.is_cover(href) {
            return Ok(self.cover_chapter.clone().unwrap_or_default());
        }
        let resource = self
            .epub
            .manifest()
            .by_href(href)
            .ok_or("EPUB chapter is missing from the manifest.")?;
        if resource.media_type().starts_with("image/") {
            return Ok(Chapter {
                blocks: vec![Block::Image {
                    source: ImageSource::Resource(href.to_string()),
                    alt: String::new(),
                }],
                ..Chapter::default()
            });
        }
        let text = resource_text(&resource, 16 * MIB)
            .map_err(|e| format!("Could not read chapter: {e}"))?;
        let styles = Self::stylesheet(Some(self), &text, href, cancel)?;
        let mut chapter = parse_styled_chapter(&text, href, cancel, &styles, visible_only)?;
        if !self.fixed_sections.contains(href) {
            chapter.fixed = None;
        }
        Ok(chapter)
    }

    fn stylesheet(
        book: Option<&Self>,
        xml: &str,
        href: &str,
        cancel: &AtomicBool,
    ) -> Result<Stylesheet, String> {
        let mut styles = Stylesheet::default();
        let mut reader = Reader::from_str(xml);
        let mut in_style = false;
        let mut inline = String::new();
        loop {
            check_cancel(cancel)?;
            match reader.read_event().map_err(|error| error.to_string())? {
                Event::Start(tag) if tag.local_name().as_ref() == "style" => {
                    inline.clear();
                    in_style = attr(&tag, b"media").is_none_or(|m| screen_media(&m));
                }
                Event::End(tag) if tag.local_name().as_ref() == "style" => {
                    if in_style && inline.len() <= 2 * MIB {
                        styles.append(&inline);
                    }
                    in_style = false;
                }
                Event::Text(value) if in_style => inline.push_str(&value.html_content()),
                Event::CData(value) if in_style => inline.push_str(&value.html_content()),
                Event::GeneralRef(value) if in_style => {
                    let reference = format!("&{};", &*value);
                    if let Ok(value) = quick_xml::escape::unescape(&reference) {
                        inline.push_str(&value);
                    }
                }
                Event::Start(tag) | Event::Empty(tag) if tag.local_name().as_ref() == "link" => {
                    let Some(book) = book else {
                        continue;
                    };
                    if attr(&tag, b"media").is_none_or(|m| screen_media(&m))
                        && attr(&tag, b"rel").is_some_and(|rel| {
                            rel.split_whitespace()
                                .any(|rel| rel.eq_ignore_ascii_case("stylesheet"))
                        })
                    {
                        if let Some(target) =
                            attr(&tag, b"href").and_then(|reference| resolve_href(href, &reference))
                        {
                            if let Some(resource) = book.epub.manifest().by_href(&target) {
                                let cached = book
                                    .styles
                                    .lock()
                                    .ok()
                                    .and_then(|map| map.get(&target).cloned());
                                if let Some(sheet) = cached {
                                    styles.extend(&sheet);
                                } else if let Ok(css) = resource_text(&resource, 2 * MIB) {
                                    let mut sheet = Stylesheet::default();
                                    sheet.append(&css);
                                    styles.extend(&sheet);
                                    if let Ok(mut cache) = book.styles.lock()
                                        && cache.len() < 16
                                    {
                                        cache.insert(target, Arc::new(sheet));
                                    }
                                }
                            }
                        }
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }
        Ok(styles)
    }

    pub fn is_cover(&self, href: &str) -> bool {
        self.cover_href.as_deref() == Some(href)
            || self.cover_aliases.iter().any(|alias| alias == href)
    }

    pub fn reading_href<'a>(&'a self, href: &'a str) -> &'a str {
        if self.is_cover(href) {
            self.cover_href.as_deref().unwrap_or(href)
        } else {
            href
        }
    }

    pub fn readable_location(&self, href: &str) -> bool {
        self.is_cover(href)
            || self
                .epub
                .manifest()
                .by_href(href)
                .as_ref()
                .is_some_and(can_display)
    }

    pub fn image_data(&self, href: &str) -> Result<(Vec<u8>, bool), String> {
        let href = href.split('#').next().unwrap_or(href);
        let resource = self
            .epub
            .manifest()
            .by_href(href)
            .ok_or("Image is missing from the EPUB.")?;
        let svg = resource.media_type().eq_ignore_ascii_case("image/svg+xml")
            || href.to_ascii_lowercase().ends_with(".svg");
        let bytes = resource_bytes(&resource, 32 * MIB)
            .map_err(|e| format!("Could not read image: {e}"))?;
        Ok((bytes, svg))
    }
}

fn find_cover_document(entry: EpubTocEntry<'_>) -> Option<String> {
    if entry
        .kind_raw()
        .is_some_and(|kind| kind.split_whitespace().any(|kind| kind == "cover"))
    {
        return entry.href().map(|href| href.path().as_str().to_owned());
    }
    entry.iter().find_map(find_cover_document)
}

fn collect_toc(entry: EpubTocEntry<'_>, depth: usize, items: &mut Vec<TocItem>) {
    if depth > 128 || items.len() >= 50000 {
        return;
    }
    items.push(TocItem {
        title: entry.label().to_owned(),
        target: entry.href().map(|href| href.as_str().to_owned()),
        depth,
    });
    for child in entry.iter() {
        collect_toc(child, depth + 1, items);
    }
}

fn check_encryption(xml: &str) -> Result<(), String> {
    let mut reader = Reader::from_str(xml);
    loop {
        match reader
            .read_event()
            .map_err(|e| format!("Invalid encryption information: {e}"))?
        {
            Event::Start(tag) | Event::Empty(tag)
                if tag.local_name().as_ref() == "EncryptionMethod" =>
            {
                let algorithm = attr(&tag, b"Algorithm");
                if !matches!(
                    algorithm.as_deref(),
                    Some("http://www.idpf.org/2008/embedding" | "http://ns.adobe.com/pdf/enc#RC")
                ) {
                    return Err("DRM-protected EPUBs are not supported. Open this book in an authorized reader.".into());
                }
            }
            Event::Start(tag) | Event::Empty(tag)
                if tag.local_name().as_ref() == "CipherReference" =>
            {
                if attr(&tag, b"URI").is_some_and(|uri| {
                    ![".ttf", ".otf", ".woff", ".woff2"]
                        .iter()
                        .any(|extension| uri.to_ascii_lowercase().ends_with(extension))
                }) {
                    return Err("Encrypted EPUB reading content is not supported. Open this book in an authorized reader.".into());
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(())
}

pub(super) fn check_cancel(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Reading cancelled.".into())
    } else {
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct InlineStyle {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub link: Option<String>,
    pub baseline: i8,
    pub monospace: bool,
    pub noteref: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Alignment {
    Start,
    End,
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Clone, Debug)]
pub(super) struct Span {
    pub range: std::ops::Range<usize>,
    pub style: InlineStyle,
}

#[derive(Clone, Debug)]
pub(super) enum ImageSource {
    Resource(String),
    Svg { bytes: Vec<u8>, base_href: String },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct TextKind {
    pub math: Vec<super::math::Expr>,
    pub heading: u8,
    pub font_scale: Option<u16>,
    pub line_scale: Option<u16>,
    pub rtl: Option<bool>,
    pub vertical: Option<bool>,
    pub row_span: usize,
    pub header: bool,
    pub indent: usize,
    pub quote: bool,
    pub pre: bool,
    pub monospace: bool,
    pub alignment: Option<Alignment>,
    pub text_indent: Option<i32>,
    pub margin_before: Option<i32>,
    pub margin_after: Option<i32>,
    pub break_before: bool,
    pub break_after: bool,
    pub table_row: Option<usize>,
    pub table_column: usize,
    pub table_columns: usize,
    pub table_id: usize,
    pub table_span: usize,
}

#[derive(Clone, Debug)]
pub(super) enum Block {
    Rule,
    Text {
        text: String,
        spans: Vec<Span>,
        kind: TextKind,
    },
    Image {
        source: ImageSource,
        alt: String,
    },
}

#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    serde::Deserialize,
    serde::Serialize,
)]
pub(super) struct ContentPoint {
    pub block: usize,
    pub offset: usize,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Chapter {
    pub fixed: Option<super::fixed::FixedPage>,
    pub blocks: Vec<Block>,
    pub anchors: HashMap<String, ContentPoint>,
    pub is_cover: bool,
    pub notes: HashMap<String, std::ops::Range<usize>>,
}

#[derive(Default)]
struct TextBuilder {
    math: super::math::Capture,
    text: String,
    spans: Vec<Span>,
    space: bool,
}

impl TextBuilder {
    fn append(&mut self, text: &str, style: &InlineStyle, pre: bool) {
        for ch in text.chars() {
            if !pre && ch.is_whitespace() && ch != '\u{a0}' {
                self.space = !self.text.is_empty();
                continue;
            }
            if self.space {
                self.push(' ', style);
                self.space = false;
            }
            self.push(ch, style);
        }
    }
    fn push(&mut self, ch: char, style: &InlineStyle) {
        let start = self.text.len();
        self.text.push(ch);
        if let Some(span) = self.spans.last_mut().filter(|span| span.style == *style) {
            span.range.end = self.text.len();
        } else {
            self.spans.push(Span {
                range: start..self.text.len(),
                style: style.clone(),
            });
        }
    }
    fn flush(&mut self, chapter: &mut Chapter, kind: &TextKind) {
        if !self.text.is_empty() || kind.table_row.is_some() {
            let mut kind = kind.clone();
            kind.math = std::mem::take(&mut self.math).finish();
            chapter.blocks.push(Block::Text {
                text: std::mem::take(&mut self.text),
                spans: std::mem::take(&mut self.spans),
                kind,
            });
        }
        self.space = false;
    }
}

pub(super) fn attr(tag: &BytesStart<'_>, key: &[u8]) -> Option<String> {
    tag.attributes()
        .flatten()
        .find(|attribute| attribute.key.local_name().as_ref().as_bytes() == key)
        .and_then(|attribute| {
            attribute
                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .ok()
                .map(|value| value.into_owned())
        })
}

/// Resolve relative book URLs without ever converting them to filesystem paths.
pub(super) fn resolve_href(base: &str, reference: &str) -> Option<String> {
    let base = reqwest::Url::parse(&format!(
        "https://epub.invalid{}",
        if base.starts_with('/') {
            base.to_owned()
        } else {
            format!("/{base}")
        }
    ))
    .ok()?;
    let target = base.join(reference).ok()?;
    if target.host_str() != Some("epub.invalid") || target.scheme() != "https" {
        return None;
    }
    Some(format!(
        "{}{}",
        target.path(),
        target
            .fragment()
            .map_or(String::new(), |fragment| format!("#{fragment}"))
    ))
}

pub(super) fn parse_chapter(xml: &str, href: &str, cancel: &AtomicBool) -> Result<Chapter, String> {
    let styles = Book::stylesheet(None, xml, href, cancel)?;
    parse_styled_chapter(xml, href, cancel, &styles, true)
}

fn parse_styled_chapter(
    xml: &str,
    href: &str,
    cancel: &AtomicBool,
    styles: &Stylesheet,
    visible_only: bool,
) -> Result<Chapter, String> {
    let xml = super::tex::expand(xml, cancel)?;
    let mut reader = Reader::from_str(&xml);
    let mut chapter = Chapter::default();
    let mut text = TextBuilder::default();
    let mut style = InlineStyle::default();
    let mut kind = TextKind::default();
    let mut stack = Vec::new();
    let mut lists: Vec<Option<usize>> = Vec::new();
    let mut ignored = 0;
    let mut ancestry = Vec::new();
    let mut row = 0;
    let mut table_depth = 0usize;
    let mut column = 0;
    let mut table_id = 0;
    let mut spanning = HashMap::<(usize, usize), usize>::new();
    let mut math_children = Vec::<usize>::new();
    loop {
        check_cancel(cancel)?;
        let event = reader
            .read_event()
            .map_err(|e| format!("Invalid EPUB chapter: {e}"))?;
        if stack.len() + ignored > 256
            || chapter.blocks.len() > 200_000
            || text.spans.len() > 100_000
        {
            return Err("Section exceeds the supported nesting or content limits.".into());
        }
        let empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(tag) | Event::Empty(tag) => {
                let name = tag.local_name().as_ref().to_ascii_lowercase();
                if name == "meta"
                    && attr(&tag, b"name").is_some_and(|v| v.eq_ignore_ascii_case("viewport"))
                    && let Some(content) = attr(&tag, b"content")
                {
                    chapter.fixed = super::fixed::FixedPage::parse(&content);
                }
                let element = ElementStyle {
                    tag: name.clone(),
                    id: attr(&tag, b"id").unwrap_or_default(),
                    classes: attr(&tag, b"class")
                        .unwrap_or_default()
                        .split_whitespace()
                        .map(str::to_owned)
                        .collect(),
                };
                ancestry.push(element);
                let properties =
                    styles.properties(&ancestry, &attr(&tag, b"style").unwrap_or_default());
                ancestry.pop();
                if ignored > 0
                    || visible_only
                        && (properties
                            .get("display")
                            .is_some_and(|value| value == "none")
                            || properties
                                .get("visibility")
                                .is_some_and(|value| value == "hidden" || value == "collapse")
                            || tag
                                .attributes()
                                .flatten()
                                .any(|attribute| attribute.key.local_name().as_ref() == "hidden"))
                    || matches!(
                        name.as_str(),
                        "head"
                            | "script"
                            | "style"
                            | "audio"
                            | "video"
                            | "rp"
                            | "annotation"
                            | "annotation-xml"
                    )
                {
                    if !empty {
                        ignored += 1;
                    }
                    continue;
                }
                if name == "table" && !empty {
                    table_depth += 1;
                }
                // Nested tables keep their text and boundaries in the containing
                // cell without disturbing the outer grid or its active row spans.
                let nested = table_depth > 1;
                let block = (name == "math" && attr(&tag, b"display").as_deref() == Some("block"))
                    || matches!(
                        name.as_str(),
                        "p" | "div"
                            | "section"
                            | "h1"
                            | "h2"
                            | "h3"
                            | "h4"
                            | "h5"
                            | "h6"
                            | "li"
                            | "blockquote"
                            | "pre"
                            | "tr"
                            | "figure"
                            | "figcaption"
                            | "aside"
                            | "td"
                            | "th"
                    );
                if block
                    && kind.table_row.is_some()
                    && (nested || !matches!(name.as_str(), "td" | "th" | "tr"))
                    && !text.text.is_empty()
                    && !text.text.ends_with('\n')
                {
                    text.space = false;
                    text.push('\n', &style);
                }
                let block = block
                    && (kind.table_row.is_none()
                        || (!nested && matches!(name.as_str(), "td" | "th" | "tr")));
                if block {
                    text.flush(&mut chapter, &kind);
                }
                let old_style = style.clone();
                let old_kind = kind.clone();
                if block {
                    kind.margin_before = None;
                    kind.margin_after = None;
                    kind.break_before = false;
                    kind.break_after = false;
                }
                if matches!(name.as_str(), "img" | "image" | "svg") {
                    text.flush(&mut chapter, &kind);
                }
                if let Some(fixed) = &mut chapter.fixed
                    && (block || matches!(name.as_str(), "body" | "img" | "image" | "svg"))
                {
                    fixed.place(stack.len(), chapter.blocks.len(), &properties);
                }
                if let (Some(parent), Some(child)) = (ancestry.last(), math_children.last_mut()) {
                    match (parent.tag.as_str(), *child) {
                        ("mtable", 1..) => text.push(';', &style),
                        ("mtr", 1..) if !text.math.equation_row() => text.push(',', &style),
                        ("mfrac", 1) => text.push('/', &style),
                        ("mroot", 1) => text.push(',', &style),
                        ("mfenced", 1..) => {
                            if let Some(ch) = text.math.separator(*child - 1) {
                                text.push(ch, &style);
                            }
                        }
                        ("msup", 1) | ("msubsup", 2) => style.baseline = -1,
                        ("msub" | "msubsup", 1) => style.baseline = 1,
                        _ => {}
                    }
                    *child += 1;
                }
                if name == "math" && text.space {
                    text.push(' ', &style);
                    text.space = false;
                }
                if !empty || text.math.active() {
                    text.math.start(&name, text.text.len(), &tag);
                    if empty {
                        text.math.end(text.text.len());
                    }
                }
                match name.as_str() {
                    "b" | "strong" => style.bold = true,
                    "i" | "em" | "cite" => style.italic = true,
                    "u" => style.underline = true,
                    "rt" => {
                        style.baseline = -1;
                        text.push('(', &style);
                    }
                    "mfrac" => text.append("(", &style, true),
                    "mfenced" => text.append(&text.math.fence(true), &style, true),
                    "msqrt" => text.append("√(", &style, true),
                    "mroot" => text.append("root(", &style, true),
                    "sup" => style.baseline = -1,
                    "sub" => style.baseline = 1,
                    "code" | "kbd" | "samp" => style.monospace = true,
                    "a" => {
                        style.link = attr(&tag, b"href")
                            .map(|reference| resolve_href(href, &reference).unwrap_or(reference));
                        style.noteref = attr(&tag, b"type").is_some_and(|value| {
                            value.split_whitespace().any(|value| value == "noteref")
                        }) || attr(&tag, b"role").as_deref() == Some("doc-noteref");
                    }
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        kind.heading = name.as_bytes()[1] - b'0'
                    }
                    "blockquote" => {
                        kind.quote = true;
                        kind.indent += 1;
                    }
                    "pre" => {
                        kind.pre = true;
                        kind.monospace = true;
                    }
                    "hr" => {
                        text.flush(&mut chapter, &kind);
                        chapter.blocks.push(Block::Rule);
                    }
                    "tr" if !nested => {
                        row += 1;
                        column = 0;
                    }
                    "table" if !nested => {
                        table_id += 1;
                        kind.table_id = table_id;
                    }
                    "ul" => lists.push(None),
                    "ol" => lists.push(Some(
                        attr(&tag, b"start")
                            .and_then(|start| start.parse().ok())
                            .unwrap_or(1),
                    )),
                    "li" => {
                        kind.indent += lists.len();
                        let prefix = match lists.last_mut() {
                            Some(Some(n)) => {
                                let value = format!("{}. ", *n);
                                *n = n.saturating_add(1);
                                value
                            }
                            _ => "• ".into(),
                        };
                        text.append(&prefix, &style, true);
                    }
                    "td" | "th" if !nested => {
                        while spanning
                            .get(&(kind.table_id, column))
                            .is_some_and(|end| *end > row)
                        {
                            column += 1;
                        }
                        kind.row_span = attr(&tag, b"rowspan")
                            .and_then(|v| v.parse::<usize>().ok())
                            .unwrap_or(1)
                            .clamp(1, 256);
                        kind.header = name == "th";
                        kind.table_row = Some(row);
                        kind.table_column = column;
                        kind.table_span = attr(&tag, b"colspan")
                            .and_then(|value| value.parse::<usize>().ok())
                            .unwrap_or(1)
                            .clamp(1, 32);
                        if kind.row_span > 1 {
                            for i in column..column + kind.table_span {
                                spanning.insert((kind.table_id, i), row + kind.row_span);
                            }
                        }
                        column += kind.table_span;
                        if name == "th" {
                            style.bold = true;
                        }
                    }
                    "br" => {
                        text.space = false;
                        text.push('\n', &style);
                    }
                    _ => {}
                }
                if block || matches!(name.as_str(), "html" | "body") {
                    if let Some(scale) = properties
                        .get("font-size")
                        .and_then(|v| font_scale(v, kind.font_scale.unwrap_or(1000)))
                    {
                        kind.font_scale = Some(scale);
                    }
                    if let Some(line) = properties.get("line-height") {
                        kind.line_scale = line_scale(line);
                    }
                }
                if let Some(mode) = properties
                    .get("writing-mode")
                    .or_else(|| properties.get("-epub-writing-mode"))
                {
                    kind.vertical = match mode.as_str() {
                        "vertical-rl" => Some(true),
                        "vertical-lr" => Some(false),
                        _ => None,
                    };
                }
                if let Some(weight) = properties.get("font-weight") {
                    style.bold = matches!(
                        weight.as_str(),
                        "bold" | "bolder" | "600" | "700" | "800" | "900"
                    );
                }
                if let Some(font) = properties.get("font-style") {
                    style.italic = matches!(font.as_str(), "italic" | "oblique");
                }
                if let Some(decoration) = properties.get("text-decoration") {
                    style.underline = decoration.contains("underline");
                }
                if let Some(direction) =
                    attr(&tag, b"dir").or_else(|| properties.get("direction").cloned())
                {
                    kind.rtl = match direction.to_ascii_lowercase().as_str() {
                        "rtl" => Some(true),
                        "ltr" => Some(false),
                        "auto" => None,
                        _ => kind.rtl,
                    };
                }
                if let Some(value) = properties.get("text-align") {
                    kind.alignment = match value.as_str() {
                        "left" => Some(Alignment::Left),
                        "start" => Some(Alignment::Start),
                        "center" => Some(Alignment::Center),
                        "right" => Some(Alignment::Right),
                        "end" => Some(Alignment::End),
                        "justify" => Some(Alignment::Justify),
                        _ => kind.alignment,
                    };
                }
                if let Some(value) = properties.get("white-space") {
                    kind.pre = matches!(value.as_str(), "pre" | "pre-wrap" | "break-spaces");
                }
                for (property, destination) in [
                    ("text-indent", &mut kind.text_indent),
                    ("margin-top", &mut kind.margin_before),
                    ("margin-bottom", &mut kind.margin_after),
                ] {
                    if let Some(value) = properties.get(property).and_then(|value| em_length(value))
                    {
                        *destination = Some(value);
                    }
                }
                kind.break_before |= ["page-break-before", "break-before"].iter().any(|name| {
                    properties.get(*name).is_some_and(|value| {
                        matches!(value.as_str(), "always" | "page" | "left" | "right")
                    })
                });
                kind.break_after |= ["page-break-after", "break-after"].iter().any(|name| {
                    properties.get(*name).is_some_and(|value| {
                        matches!(value.as_str(), "always" | "page" | "left" | "right")
                    })
                });
                if let Some(id) =
                    attr(&tag, b"id").or_else(|| attr(&tag, b"name").filter(|_| name == "a"))
                {
                    chapter.anchors.insert(
                        id,
                        ContentPoint {
                            block: chapter.blocks.len(),
                            offset: text.text.len(),
                        },
                    );
                }
                if matches!(name.as_str(), "img" | "image") {
                    text.flush(&mut chapter, &kind);
                    if let Some(src) = attr(&tag, b"src")
                        .or_else(|| attr(&tag, b"href"))
                        .and_then(|src| resolve_href(href, &src))
                    {
                        chapter.blocks.push(Block::Image {
                            source: ImageSource::Resource(src),
                            alt: attr(&tag, b"alt")
                                .or_else(|| attr(&tag, b"aria-label"))
                                .or_else(|| attr(&tag, b"title"))
                                .unwrap_or_default(),
                        });
                    }
                }
                if name == "svg" && !empty {
                    text.flush(&mut chapter, &kind);
                    let mut writer = Writer::new(Vec::new());
                    writer
                        .write_event(Event::Start(tag.to_owned()))
                        .map_err(|e| e.to_string())?;
                    let mut depth = 1;
                    while depth > 0 {
                        check_cancel(cancel)?;
                        let event = reader.read_event().map_err(|e| e.to_string())?;
                        match event {
                            Event::Start(_) => depth += 1,
                            Event::End(_) => depth -= 1,
                            Event::Eof => return Err("Incomplete inline SVG.".into()),
                            _ => {}
                        }
                        writer.write_event(event).map_err(|e| e.to_string())?;
                    }
                    chapter.blocks.push(Block::Image {
                        source: ImageSource::Svg {
                            bytes: writer.into_inner(),
                            base_href: href.to_owned(),
                        },
                        alt: String::new(),
                    });
                    style = old_style;
                    kind = old_kind;
                    continue;
                }
                if !empty {
                    let note = attr(&tag, b"type").is_some_and(|value| {
                        value
                            .split_whitespace()
                            .any(|value| matches!(value, "footnote" | "endnote"))
                    }) || attr(&tag, b"role").is_some_and(|value| {
                        matches!(value.as_str(), "doc-footnote" | "doc-endnote")
                    });
                    let note = note
                        .then(|| attr(&tag, b"id"))
                        .flatten()
                        .map(|id| (id, chapter.blocks.len()));
                    ancestry.push(ElementStyle {
                        tag: name.clone(),
                        id: attr(&tag, b"id").unwrap_or_default(),
                        classes: attr(&tag, b"class")
                            .unwrap_or_default()
                            .split_whitespace()
                            .map(str::to_owned)
                            .collect(),
                    });
                    math_children.push(0);
                    stack.push((name, old_style, old_kind, block, note));
                } else {
                    style = old_style;
                    kind = old_kind;
                }
            }
            Event::End(tag) => {
                if ignored > 0 {
                    ignored -= 1;
                    continue;
                }
                let name = tag.local_name().as_ref().to_ascii_lowercase();
                if name == "table" {
                    if table_depth > 1 && !text.text.is_empty() && !text.text.ends_with('\n') {
                        text.push('\n', &style);
                    }
                    table_depth = table_depth.saturating_sub(1);
                }
                if matches!(name.as_str(), "rt" | "mfrac" | "msqrt" | "mroot") {
                    text.push(')', &style);
                }
                if name == "mfenced" {
                    text.append(&text.math.fence(false), &style, true);
                }
                text.math.end(text.text.len());
                if matches!(name.as_str(), "ul" | "ol") {
                    lists.pop();
                }
                ancestry.pop();
                math_children.pop();
                if let Some((_, old_style, old_kind, block, note)) = stack.pop() {
                    if block {
                        text.flush(&mut chapter, &kind);
                    }
                    style = old_style;
                    kind = old_kind;
                    if let Some((id, start)) = note {
                        chapter.notes.insert(id, start..chapter.blocks.len());
                    }
                }
            }
            Event::Text(value) if ignored == 0 => {
                let value = value.html_content();
                if text.math.active() && value.trim().is_empty() {
                    continue;
                }
                text.append(&value, &style, kind.pre);
            }
            Event::CData(value) if ignored == 0 => {
                let value = value.html_content();
                text.append(&value, &style, kind.pre);
            }
            Event::GeneralRef(value) if ignored == 0 => {
                let reference = format!("&{};", &*value);
                let value = quick_xml::escape::unescape(&reference).map_err(|e| e.to_string())?;
                text.append(&value, &style, kind.pre);
            }
            Event::Eof => {
                if !stack.is_empty() || ignored != 0 {
                    return Err("Incomplete EPUB chapter markup.".into());
                }
                break;
            }
            _ => {}
        }
    }
    text.flush(&mut chapter, &kind);
    // All cells of a row share the same column count, including empty cells.
    let mut widths = HashMap::<usize, usize>::new();
    for block in &chapter.blocks {
        if let Block::Text { kind, .. } = block {
            if kind.table_row.is_some() {
                widths
                    .entry(kind.table_id)
                    .and_modify(|width| *width = (*width).max(kind.table_column + kind.table_span))
                    .or_insert(kind.table_column + kind.table_span);
            }
        }
    }
    for block in &mut chapter.blocks {
        if let Block::Text { kind, .. } = block {
            if kind.table_row.is_some() {
                kind.table_columns = widths[&kind.table_id];
            }
        }
    }
    Ok(chapter)
}
