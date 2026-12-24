//! Portable reading copy with semantic structure, without publisher markup or scripts.
use super::book::{Block, Book, check_cancel};
use std::{io::Write, sync::atomic::AtomicBool};
fn escape(s: &str) -> String {
    quick_xml::escape::escape(s).into_owned()
}

pub(super) fn write_book(
    book: &Book,
    w: &mut impl Write,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let title = escape(&book.title);
    let lang = escape(book.epub.metadata().language().map_or("und", |v| v.value()));
    let mut emit = |s: &str| w.write_all(s.as_bytes()).map_err(|e| e.to_string());
    emit(&format!(
        r#"<!doctype html><html lang="{lang}" dir="auto"><meta charset="utf-8"><meta name="viewport" content="width=device-width"><title>{title}</title><style>body{{max-width:65ch;margin:auto;padding:1em;font:1.25em/1.6 system-ui}}pre{{white-space:pre-wrap}}td,th{{padding:.4em;border:1px solid}}@media(prefers-color-scheme:dark){{body{{background:#202020;color:white}}a{{color:lightblue}}}}</style><body><h1>{title}</h1><nav aria-label="Contents"><ol>"#
    ))?;
    for (i, s) in book.sections.iter().enumerate() {
        emit(&format!(
            "<li><a href=\"#s{i}\">{}</a></li>",
            escape(&s.title)
        ))?;
    }
    emit("</ol></nav><main>")?;
    for (i, s) in book.sections.iter().enumerate() {
        check_cancel(cancel)?;
        emit(&format!(
            "<section id=\"s{i}\"><h2>{}</h2>",
            escape(&s.title)
        ))?;
        let Ok(ch) = book.shared_chapter(&s.href, cancel) else {
            emit("<p>Section unavailable</p></section>")?;
            continue;
        };
        let mut row = None;
        for (b, block) in ch.blocks.iter().enumerate() {
            let next = match block {
                Block::Text { kind, .. } => kind.table_row,
                _ => None,
            };
            if row != next {
                if row.is_some() {
                    emit("</tr>")?;
                    if next.is_none() {
                        emit("</table>")?;
                    }
                }
                if next.is_some() {
                    if row.is_none() {
                        emit("<table>")?;
                    }
                    emit("<tr>")?;
                }
                row = next;
            }
            match block {
                Block::Rule => emit("<hr>")?,
                Block::Image { alt, .. } => {
                    if !alt.is_empty() {
                        emit(&format!(
                            "<p role=\"img\" aria-label=\"{}\">{}</p>",
                            escape(alt),
                            escape(alt)
                        ))?;
                    }
                }
                Block::Text { text, kind, spans } => {
                    let tag = if row.is_some() {
                        if kind.header { "th" } else { "td" }
                    } else if kind.heading > 0 {
                        ["h1", "h2", "h3", "h4", "h5", "h6"][kind.heading.min(6) as usize - 1]
                    } else if kind.pre {
                        "pre"
                    } else if kind.quote {
                        "blockquote"
                    } else {
                        "p"
                    };
                    let span = if row.is_some() {
                        format!(
                            " colspan=\"{}\" rowspan=\"{}\"",
                            kind.table_span.max(1),
                            kind.row_span.max(1)
                        )
                    } else {
                        String::new()
                    };
                    emit(&format!("<{tag} id=\"s{i}b{b}\" dir=\"auto\"{span}>"))?;
                    for span in spans {
                        let body = escape(&text[span.range.clone()]).replace('\n', "<br>");
                        if let Some(link) = &span.style.link
                            && let Some(n) = book
                                .sections
                                .iter()
                                .position(|s| Some(s.href.as_str()) == link.split('#').next())
                        {
                            let suffix = link
                                .split_once('#')
                                .and_then(|(_, id)| {
                                    book.shared_chapter(&book.sections[n].href, cancel)
                                        .ok()?
                                        .anchors
                                        .get(id)
                                        .map(|p| format!("b{}", p.block))
                                })
                                .unwrap_or_default();
                            emit(&format!("<a href=\"#s{n}{suffix}\">{body}</a>"))?;
                        } else {
                            emit(&body)?;
                        }
                    }
                    emit(&format!("</{tag}>"))?;
                }
            }
        }
        if row.is_some() {
            emit("</tr></table>")?;
        }
        emit("</section>")?;
    }
    emit("</main></body></html>")
}
