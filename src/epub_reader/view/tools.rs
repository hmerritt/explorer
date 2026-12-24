use super::*;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Panel {
    None,
    Contents,
    Settings,
    Search,
    Bookmark,
    Extra(Tool),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tool {
    More,
    Go,
    Forward,
    History,
    Visit(usize),
    Chapter(bool),
    Match(bool),
    Case,
    Word,
    Batch(bool),
    SelectAll,
    FindSelection,
    Annotate,
    Notes,
    Edit(usize),
    Delete(usize),
    Jump(usize),
    Color(u8),
    Export,
    Submit,
    Info,
    Folder,
    Finished,
    TrackSpeed,
    ResetPosition,
    Accessible,
    Fonts,
    Font(usize),
    Mode,
    Sepia,
    System,
    Margin(i16),
    Gap(i16),
    Reset,
    PerBook,
    Embedded,
    Hyphens,
    Zoom(i8),
    Actual,
}

impl Tool {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::More => "More reading tools",
            Self::Go => "Go to page or percentage (Ctrl/Cmd+G)",
            Self::Forward => "Forward (Alt+Right)",
            Self::Chapter(true) => "Next chapter",
            Self::Chapter(false) => "Previous chapter",
            Self::Match(true) => "Previous match (Shift+F3)",
            Self::Match(false) => "Next match (F3)",
            Self::Annotate => "Highlight selection or add a note",
            Self::Notes => "Highlights and notes",
            Self::Info => "Book information",
            Self::Mode => "Change reading mode",
            Self::Export => "Save notes as Markdown",
            Self::Accessible => "Save a semantic HTML reading copy",
            Self::History => "Reading history",
            Self::Folder => "Open containing folder",
            Self::Reset => "Restore reading defaults",
            Self::PerBook => "Store settings for this book only",
            Self::Zoom(_) => "Zoom image",
            Self::Actual => "Actual size",
            Self::FindSelection => "Search for selected text",
            Self::SelectAll => "Select chapter",
            Self::Fonts | Self::Font(_) => "Choose an installed font",
            Self::Gap(_) => "Paragraph spacing",
            Self::Margin(_) => "Page margins",
            Self::Color(_) => "Highlight colour",
            Self::Edit(_) => "Edit note",
            Self::Delete(_) => "Remove highlight",
            Self::Jump(_) | Self::Visit(_) => "Go to passage",
            Self::Case => "Match case",
            Self::Word => "Whole words",
            Self::Batch(_) => "Browse more results",
            Self::Submit => "Save or go",
            Self::TrackSpeed => "Measure reading speed locally",
            Self::Finished => "Change completion status",
            Self::ResetPosition => "Start reading again",
            Self::Sepia => "Sepia theme",
            Self::System => "Follow system appearance",
            Self::Embedded => "Use the book’s font",
            Self::Hyphens => "Automatic hyphenation",
        }
    }
}

impl Reader {
    pub(super) fn end_search(&mut self) {
        self.pending_match = None;
        self.search_return = None;
        self.search_highlight = None;
        self.match_cursor = None;
    }

    pub(super) fn record_jump(&mut self) {
        if self.current_page.is_none() {
            return;
        }
        self.forward.clear();
        let location = self.location();
        if self.history.last() != Some(&location) {
            self.history.push(location);
        }
        if self.history.len() > 128 {
            self.history.remove(0);
        }
    }

    fn jump(&mut self, location: Location, cx: &mut Context<Self>) {
        self.record_jump();
        self.end_search();
        self.active = Panel::None;
        self.resume_location = Some(location.clone());
        self.open_section(location.href, PageRequest::Anchor(location.point), None, cx);
    }

    pub(super) fn step_match(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.total_matches;
        if count == 0 {
            return;
        }
        let target = match self.match_cursor {
            Some(i) if back => (i + self.search_options.offset + count - 1) % count,
            Some(i) => (i + self.search_options.offset + 1) % count,
            None if back => {
                (self.search_options.offset + self.search_results.len()).saturating_sub(1)
            }
            None => self.search_options.offset,
        };
        if target / 200 != self.search_options.offset / 200 {
            self.search_options.offset = target / 200 * 200;
            self.match_cursor = None;
            self.search(cx);
            self.pending_match = Some(target % 200);
        } else {
            self.open_search_result(target % 200, window, cx);
        }
    }

    pub(super) fn extend_selection(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.active != Panel::None {
            return;
        }
        let Some(chapter) = self.chapters.get(self.selection_href()) else {
            return;
        };
        let (a, mut b) = self.selection.unwrap_or((self.anchor, self.anchor));
        loop {
            if let Some(Block::Text { text, .. }) = chapter.blocks.get(b.block) {
                if forward && b.offset < text.len() {
                    b.offset += text[b.offset..].graphemes(true).next().unwrap().len();
                    break;
                }
                if !forward && b.offset > 0 {
                    b.offset -= text[..b.offset].graphemes(true).next_back().unwrap().len();
                    break;
                }
            }
            if forward && b.block + 1 < chapter.blocks.len() {
                b.block += 1;
                b.offset = 0;
            } else if !forward && b.block > 0 {
                b.block -= 1;
                b.offset = match &chapter.blocks[b.block] {
                    Block::Text { text, .. } => text.len(),
                    _ => 0,
                };
            } else {
                return;
            }
        }
        self.selection = Some((a, b));
        if self
            .current_page
            .as_ref()
            .is_none_or(|p| b < p.start || b >= p.end)
        {
            self.request = Some(PageRequest::Anchor(b));
        }
        cx.notify();
    }

    pub(super) fn resolve_family(&mut self) {
        if self.preferences.embedded_fonts
            && let Some(family) = self.publisher_font.as_ref()
        {
            self.font_family = family.clone();
            return;
        }
        let preferred = if self.preferences.sans {
            &[
                "Segoe UI",
                "Helvetica",
                "Noto Sans",
                "DejaVu Sans",
                "Liberation Sans",
            ][..]
        } else {
            &[
                "Georgia",
                "Noto Serif",
                "DejaVu Serif",
                "Liberation Serif",
                "Times New Roman",
            ][..]
        };
        if let Some(name) = self
            .preferences
            .font_id
            .and_then(|id| {
                self.fonts
                    .iter()
                    .find(|n| xxhash_rust::xxh3::xxh3_64(n.as_bytes()) == id)
            })
            .or_else(|| {
                preferred
                    .iter()
                    .find_map(|f| self.fonts.iter().find(|n| n == f))
            })
        {
            self.font_family = name.clone();
        }
    }

    pub(super) fn resolve_preferences(&mut self, window: &Window, _cx: &mut Context<Self>) {
        if self.preferences.follow_system {
            self.preferences.light = matches!(
                window.appearance(),
                gpui::WindowAppearance::Light | gpui::WindowAppearance::VibrantLight
            );
        }
        self.resolve_family();
    }

    pub(super) fn save_preferences(&self, cx: &mut App) {
        if state::data(cx, &self.key).is_some_and(|d| d.preferences.is_some()) {
            state::update_data(cx, &self.key, |d| d.preferences = Some(self.preferences));
        } else {
            state::set_preferences(cx, self.preferences);
        }
    }

    pub(super) fn repaint(&mut self, cx: &mut Context<Self>) {
        for layout in self.layouts.values_mut() {
            layout.pages.clear();
        }
        cx.notify();
    }

    fn set_editor(&self, value: String, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |e, cx| {
            e.light = self.preferences.light;
            e.text = crate::explorer::text_input::EditableTextState::new(value);
            e.text.select_all();
            e.focus_handle(cx).focus(window);
            cx.notify();
        });
    }

    pub(super) fn submit_tool(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.editor.read(cx).text.content.trim();
        match self.active {
            Panel::Extra(Tool::Go) => {
                let destination = if let Some(n) = value.strip_suffix('%') {
                    n.trim()
                        .parse::<u8>()
                        .ok()
                        .filter(|n| *n <= 100)
                        .and_then(|n| self.index.as_ref()?.at_percent(n))
                } else {
                    value
                        .parse::<usize>()
                        .ok()
                        .and_then(|n| n.checked_sub(1))
                        .and_then(|n| self.layouts.get(&self.href)?.starts.get(n).copied())
                        .map(|point| (self.href.clone(), point))
                };
                let Some((href, point)) = destination else {
                    self.message = Some(
                        "Enter a measured chapter page or a percentage from 0% to 100%.".into(),
                    );
                    cx.notify();
                    return;
                };
                self.jump(
                    Location {
                        href,
                        point,
                        ..Location::default()
                    },
                    cx,
                );
            }
            Panel::Extra(Tool::Annotate) => {
                let Some(mut item) = self.draft.take() else {
                    return;
                };
                item.note = value.to_owned();
                state::update_data(cx, &self.key, |d| {
                    if let Some(old) = self.editing.and_then(|i| d.annotations.get_mut(i)) {
                        *old = item;
                    } else {
                        d.annotations.push(item);
                    }
                });
                self.active = Panel::None;
                self.clear_selection();
            }
            _ => return,
        }
        self.focus_handle.focus(window);
        cx.notify();
    }

    pub(super) fn tool(&mut self, t: Tool, window: &mut Window, cx: &mut Context<Self>) {
        use Tool::*;
        self.message = None;
        self.copy_menu = None;
        match t {
            Forward => {
                if let Some(dest) = self.forward.pop() {
                    self.history.push(self.location());
                    self.end_search();
                    self.active = Panel::None;
                    self.resume_location = Some(dest.clone());
                    self.open_section(dest.href, PageRequest::Anchor(dest.point), None, cx);
                }
            }
            Visit(i) => {
                if let Some(dest) = self.history.get(i).cloned() {
                    self.jump(dest, cx);
                }
            }
            Chapter(next) => {
                let old = self.location();
                if self.adjacent_section(next, PageRequest::Index(0), cx) {
                    self.history.push(old);
                    self.forward.clear();
                    self.end_search();
                }
                self.active = Panel::None;
            }
            Match(back) => {
                self.step_match(back, window, cx);
                return;
            }
            Case | Word | Batch(_) => {
                match t {
                    Case => self.search_options.case_sensitive ^= true,
                    Word => self.search_options.whole_word ^= true,
                    Batch(next) => {
                        self.search_options.offset = if next {
                            (self.search_options.offset + 200)
                                .min(self.total_matches.saturating_sub(1) / 200 * 200)
                        } else {
                            self.search_options.offset.saturating_sub(200)
                        }
                    }
                    _ => {}
                }
                if !matches!(t, Batch(_)) {
                    self.search_options.offset = 0;
                }
                self.match_cursor = None;
                self.search(cx);
                self.input.read(cx).focus_handle(cx).focus(window);
                return;
            }
            SelectAll => {
                self.flow.selection_href = None;
                if let Some(ch) = self.chapters.get(&self.href) {
                    self.selection = Some((
                        ContentPoint::default(),
                        ContentPoint {
                            block: ch.blocks.len(),
                            offset: 0,
                        },
                    ));
                    self.active = Panel::None;
                }
            }
            FindSelection | Annotate | Edit(_) => {
                self.editing = None;
                let item = if let Edit(i) = t {
                    self.editing = Some(i);
                    let Some(a) = state::data(cx, &self.key)
                        .and_then(|d| d.annotations.get(i))
                        .cloned()
                    else {
                        return;
                    };
                    a
                } else {
                    let Some((a, b)) = self.selection else {
                        return;
                    };
                    let Some(ch) = self.chapters.get(self.selection_href()) else {
                        return;
                    };
                    let quote = selected_text(ch, a, b);
                    if quote.is_empty() {
                        return;
                    }
                    if t == FindSelection {
                        self.input.update(cx, |e, _| {
                            e.text = crate::explorer::text_input::EditableTextState::new(quote)
                        });
                        self.search_options.offset = 0;
                        self.search_results.clear();
                        self.match_cursor = None;
                        self.toggle_search(window, cx);
                        return;
                    }
                    Annotation {
                        start: Location::at(self.selection_href().into(), a.min(b), Some(ch)),
                        end: Location::at(self.selection_href().into(), a.max(b), Some(ch)),
                        quote,
                        note: String::new(),
                        color: 0,
                    }
                };
                self.active = Panel::Extra(Annotate);
                self.set_editor(item.note.clone(), window, cx);
                self.draft = Some(item);
                cx.notify();
                return;
            }
            Color(i) => {
                if let Some(item) = &mut self.draft {
                    item.color = i;
                }
                cx.notify();
                return;
            }
            Delete(i) => state::update_data(cx, &self.key, |d| {
                if i < d.annotations.len() {
                    d.annotations.remove(i);
                }
            }),
            Jump(i) => {
                if let Some(item) = state::data(cx, &self.key).and_then(|d| d.annotations.get(i)) {
                    self.jump(item.start.clone(), cx);
                }
            }
            Submit => {
                self.submit_tool(window, cx);
                return;
            }
            Export | Accessible => {
                self.export(t == Accessible, cx);
                return;
            }
            Folder => {
                if let Some(parent) = self.source_path.parent() {
                    crate::app::open_new_explorer_window(
                        parent.to_owned(),
                        window.window_bounds(),
                        cx,
                    );
                }
                self.active = Panel::None;
            }
            TrackSpeed => {
                self.last_read = Instant::now();
                state::update_data(cx, &self.key, |d| {
                    d.track_speed = !d.track_speed;
                    d.words = 0;
                    d.seconds = 0;
                });
            }
            Finished => state::update_data(cx, &self.key, |d| d.finished = !d.finished),
            ResetPosition => {
                self.active = Panel::None;
                state::update_data(cx, &self.key, |d| d.finished = false);
                self.record_jump();
                self.boundary(false, cx);
            }
            Zoom(delta) => {
                self.zoom = if delta == 0 {
                    1.
                } else {
                    (self.zoom * 1.25f32.powi(delta as i32)).clamp(0.2, 12.)
                };
                if delta == 0 {
                    self.pan = Point::default();
                }
            }
            Actual => {
                if let Some(asset) = &self.enlarged_image {
                    let size = window.viewport_size();
                    self.zoom = (asset.width / (f32::from(size.width) - 64.).max(1.))
                        .max(asset.height / (f32::from(size.height) - 96.).max(1.));
                    self.pan = Point::default();
                }
            }
            Sepia | System => {
                self.preferences.sepia = t == Sepia;
                self.preferences.follow_system = t == System;
                self.preferences.light = true;
                self.resolve_preferences(window, cx);
                self.save_preferences(cx);
                self.repaint(cx);
            }
            Mode | Font(_) | Margin(_) | Gap(_) | Reset | PerBook | Hyphens | Embedded => {
                match t {
                    Mode => {
                        self.preferences.mode = match self.preferences.mode {
                            ReadingMode::Paged => ReadingMode::Continuous,
                            ReadingMode::Continuous => ReadingMode::Spread,
                            ReadingMode::Spread => ReadingMode::Paged,
                        }
                    }
                    Font(i) => {
                        self.preferences.font_id = self
                            .fonts
                            .get(i)
                            .map(|f| xxhash_rust::xxh3::xxh3_64(f.as_bytes()));
                        self.preferences.embedded_fonts = false;
                        self.active = Panel::Settings;
                    }
                    Margin(n) => {
                        self.preferences.margin =
                            (self.preferences.margin as i16 + n).clamp(0, 96) as u8
                    }
                    Gap(n) => {
                        self.preferences.paragraph_gap =
                            (self.preferences.paragraph_gap as i16 + n).clamp(0, 20) as u8
                    }
                    Reset => self.preferences = Preferences::default(),
                    Hyphens => self.preferences.hyphenate ^= true,
                    Embedded => self.preferences.embedded_fonts ^= true,
                    PerBook => {
                        let on =
                            state::data(cx, &self.key).is_some_and(|d| d.preferences.is_some());
                        state::update_data(cx, &self.key, |d| {
                            d.preferences = (!on).then_some(self.preferences)
                        });
                        if on {
                            self.preferences = state::preferences(cx);
                        }
                    }
                    _ => {}
                }
                self.scroll_y = 0.;
                self.load_publisher_font(cx);
                self.resolve_preferences(window, cx);
                self.apply_preferences(cx);
            }
            More | Go | Info | Fonts | Notes | History => {
                if self.active == Panel::Extra(t) {
                    self.dismiss(window, cx);
                    return;
                }
                self.clear_previews();
                self.active = Panel::Extra(t);
                if t == Info {
                    self.load_info_cover(cx);
                }
                if matches!(t, Go | Fonts | Notes) {
                    self.set_editor(
                        if t == Go {
                            (self.page_index + 1).to_string()
                        } else {
                            String::new()
                        },
                        window,
                        cx,
                    );
                    cx.notify();
                    return;
                }
            }
        }
        self.focus_handle.focus(window);
        cx.notify();
    }

    pub(super) fn tool_button(
        &self,
        id: &'static str,
        title: &str,
        tool: Tool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.button(id, title.into(), true, Control::Tool(tool), cx)
    }

    pub(super) fn more_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        use Tool::*;
        let mode = match self.preferences.mode {
            ReadingMode::Paged => "Single page",
            ReadingMode::Continuous => "Continuous scroll",
            ReadingMode::Spread => "Two pages",
        };
        let local = state::data(cx, &self.key).is_some_and(|d| d.preferences.is_some());
        let mut panel = div().flex().flex_col().gap_1().flex_shrink_0();
        for (id, title, t) in [
            ("mode", mode, Mode),
            ("fonts", self.font_family.as_str(), Fonts),
            (
                "embedded",
                if self.preferences.embedded_fonts {
                    "Book font on"
                } else {
                    "Use book font"
                },
                Embedded,
            ),
            ("sepia", "Sepia", Sepia),
            ("system", "Follow system", System),
            (
                "hyphens",
                if self.preferences.hyphenate {
                    "English hyphenation on"
                } else {
                    "English hyphenation off"
                },
                Hyphens,
            ),
            (
                "local",
                if local {
                    "Settings for this book"
                } else {
                    "Shared settings"
                },
                PerBook,
            ),
            ("reset", "Reset settings", Reset),
        ] {
            panel = panel.child(self.tool_button(id, title, t, cx));
        }
        for (name, value, minus, plus, less, more) in [
            (
                "Margin",
                format!("{} px", self.preferences.margin),
                "margin-less",
                "margin-more",
                Margin(-8),
                Margin(8),
            ),
            (
                "Paragraph gap",
                format!("{:.1} em", self.preferences.paragraph_gap as f32 / 10.),
                "gap-less",
                "gap-more",
                Gap(-1),
                Gap(1),
            ),
        ] {
            panel = panel.child(
                div()
                    .flex()
                    .items_center()
                    .child(div().flex_1().child(format!("{name} · {value}")))
                    .child(self.tool_button(minus, "−", less, cx))
                    .child(self.tool_button(plus, "+", more, cx)),
            );
        }
        panel
            .when_some(self.message.clone(), |p, m| p.child(m))
            .into_any_element()
    }

    fn row(
        &self,
        id: &'static str,
        i: usize,
        title: String,
        t: Tool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id((id, i))
            .tab_index(0)
            .key_context("EpubControl")
            .cursor_pointer()
            .p_1()
            .rounded_md()
            .hover(|el| el.bg(self.palette().hover))
            .focus(|el| el.bg(self.palette().selected))
            .on_click(cx.listener(move |r, _, w, cx| r.tool(t, w, cx)))
            .on_action(cx.listener(move |r, _: &EpubActivate, w, cx| {
                r.tool(t, w, cx);
                cx.stop_propagation();
            }))
            .child(title)
            .into_any_element()
    }

    pub(super) fn render_extra(&self, cx: &mut Context<Self>) -> AnyElement {
        use Tool::*;
        let Panel::Extra(tool) = self.active else {
            unreachable!()
        };
        let filter = self.editor.read(cx).text.content.to_lowercase();
        let mut panel = self.panel("epub-tools").child(
            div()
                .flex()
                .items_center()
                .child(div().flex_1().child(tool.label()))
                .child(self.button("close-tools", "×".into(), true, Control::Dismiss, cx)),
        );
        match tool {
            More => {
                for (id, title, t) in [
                    ("go", "Go to…", Go),
                    ("prev-ch", "Previous chapter", Chapter(false)),
                    ("next-ch", "Next chapter", Chapter(true)),
                    ("history", "Reading history", History),
                    ("notes", "Highlights and notes", Notes),
                    ("info", "Book information", Info),
                    ("folder", "Open containing folder", Folder),
                    ("accessible", "Save accessible HTML…", Accessible),
                ] {
                    panel = panel.child(self.tool_button(id, title, t, cx));
                }
            }
            Go => {
                panel = panel
                    .child("Chapter page or book percentage, e.g. 35%")
                    .child(self.editor.clone())
                    .child(self.tool_button("go-submit", "Go", Submit, cx))
                    .child(self.scrubber(cx));
            }
            History => {
                if self.history.is_empty() {
                    panel = panel.child("No earlier jumps");
                }
                for (i, l) in self.history.iter().enumerate().rev() {
                    panel = panel.child(self.row(
                        "visit",
                        i,
                        if l.quote.is_empty() {
                            l.href.clone()
                        } else {
                            l.quote.clone()
                        },
                        Visit(i),
                        cx,
                    ));
                }
            }
            Fonts => {
                panel = panel
                    .child("Filter installed fonts")
                    .child(self.editor.clone());
                for (i, name) in self
                    .fonts
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| n.to_lowercase().contains(&filter))
                {
                    panel = panel.child(self.row("choose-font", i, name.clone(), Font(i), cx));
                }
            }
            Annotate => {
                let mut colors = div().flex().flex_wrap();
                for (i, name) in ["Yellow", "Green", "Blue", "Pink"].iter().enumerate() {
                    let label = if self.draft.as_ref().is_some_and(|a| a.color == i as u8) {
                        format!("✓ {name}")
                    } else {
                        name.to_string()
                    };
                    colors = colors.child(self.row("choose-color", i, label, Color(i as u8), cx));
                }
                panel = panel
                    .child(colors)
                    .child("Optional note")
                    .child(self.editor.clone())
                    .child(self.tool_button("save-highlight", "Save highlight", Submit, cx));
            }
            Notes => {
                panel = panel
                    .child("Search highlights and notes")
                    .child(self.editor.clone())
                    .child(self.tool_button("export", "Export Markdown…", Export, cx));
                if let Some(data) = state::data(cx, &self.key).cloned() {
                    if data.annotations.is_empty() {
                        panel = panel.child("Select text and right-click to highlight it.");
                    }
                    if let Some(book) = &self.book {
                        let mut groups = HashMap::<&str, Vec<_>>::new();
                        for (i, a) in data.annotations.iter().enumerate() {
                            if a.note.to_lowercase().contains(&filter)
                                || a.quote.to_lowercase().contains(&filter)
                            {
                                groups.entry(&a.start.href).or_default().push((i, a));
                            }
                        }
                        let mut groups = groups.into_iter().collect::<Vec<_>>();
                        groups.sort_by_key(|(href, _)| {
                            book.sections
                                .iter()
                                .position(|s| s.href == *href)
                                .unwrap_or(usize::MAX)
                        });
                        for (href, mut items) in groups {
                            panel = panel.child(
                                book.sections
                                    .iter()
                                    .find(|s| s.href == href)
                                    .map_or(href, |s| &s.title)
                                    .to_owned(),
                            );
                            items.sort_by_key(|(_, a)| a.start.point);
                            for (i, a) in items {
                                panel = panel
                                    .child(self.row(
                                        "jump-note",
                                        i,
                                        format!(
                                            "“{}” {}",
                                            a.quote.chars().take(120).collect::<String>(),
                                            a.note
                                        ),
                                        Jump(i),
                                        cx,
                                    ))
                                    .child(
                                        div()
                                            .flex()
                                            .child(self.row(
                                                "edit-note",
                                                i,
                                                "Edit".into(),
                                                Edit(i),
                                                cx,
                                            ))
                                            .child(self.row(
                                                "delete-note",
                                                i,
                                                "Delete".into(),
                                                Delete(i),
                                                cx,
                                            )),
                                    );
                            }
                        }
                    }
                }
            }
            Info => {
                panel = panel.child(self.book_info(cx));
            }
            _ => {}
        }
        panel
            .when_some(self.message.clone(), |el, m| el.child(m))
            .on_mouse_down_out(cx.listener(|r, event, w, cx| {
                if !r.is_panel_trigger(event) {
                    r.dismiss(w, cx);
                }
            }))
            .into_any_element()
    }
}
