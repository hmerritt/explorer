use super::super::entry::FileEntry;
use super::*;
use text_rules::Feedback;
use tokens::Tokens;

fn form() -> Form {
    Form {
        all: true,
        text: FIELDS
            .iter()
            .map(|&(id, value, _)| (id, value.to_owned()))
            .collect(),
        ..Default::default()
    }
}
fn now() -> NaiveDateTime {
    chrono::NaiveDate::from_ymd_opt(2026, 1, 3)
        .unwrap()
        .and_hms_opt(14, 5, 6)
        .unwrap()
}
fn evaluate(form: Form, name: &str) -> (String, Feedback) {
    let item = Source::new(FileEntry::test(name, false, None, None));
    let mut feedback = Feedback::default();
    let text = form
        .rules()
        .unwrap()
        .process(
            &Tokens {
                cancelled: &|| false,
                source: &item,
                index: 2,
                now: now(),
                utc: false,
            },
            &mut sequence::Counter::default(),
            &mut feedback,
            true,
        )
        .unwrap();
    (text, feedback)
}

#[test]
fn regex_assistance_and_literal_occurrences() {
    let mut f = form();
    f.text.insert("pattern", r"(?P<word>[A-Z]+)(\d+)".into());
    f.text.insert("replacement", "$word-$2".into());
    let (name, info) = evaluate(f.clone(), "A2_B34.txt");
    assert_eq!(name, "A-2_B-34.txt");
    assert_eq!(info.regex.count, 2);
    assert_eq!(
        info.regex.captures,
        [("word".into(), "A".into()), ("2".into(), "2".into())]
    );
    f.text.insert("replacement", "$$99".into());
    assert_eq!(f.clone().rules().unwrap().regex.unwrap().warning(), None);
    f.text.insert("replacement", "$7".into());
    assert!(f.rules().unwrap().regex.unwrap().warning().is_some());
    let mut f = form();
    f.text.insert("find", "cat".into());
    f.text.insert("with", "dog".into());
    f.boundary = Boundary::Word;
    f.occurrence = Occurrence::Last;
    assert_eq!(
        evaluate(f.clone(), "cat cat cat cats.txt").0,
        "cat cat dog cats.txt"
    );
    f.occurrence = Occurrence::Nth;
    f.text.insert("nth", "2".into());
    assert_eq!(evaluate(f, "cat cat cat.txt").0, "cat dog cat.txt");
}

#[test]
fn case_cleanup_and_removal_respect_graphemes_and_extension() {
    for (mode, expected) in [
        (Case::Pascal, "PhotoTrip"),
        (Case::Kebab, "photo-trip"),
        (Case::Constant, "PHOTO_TRIP"),
        (Case::Dot, "photo.trip"),
        (Case::Invert, "pHOTO tRIP"),
    ] {
        let mut f = form();
        f.case = mode;
        assert_eq!(evaluate(f, "Photo Trip.JPG").0, format!("{expected}.JPG"));
    }
    let mut f = form();
    f.case = Case::Title;
    f.acronyms = true;
    assert_eq!(evaluate(f, "GPS track.csv").0, "GPS Track.csv");
    let mut f = form();
    f.text.insert("from", "2".into());
    f.text.insert("to", "3".into());
    f.removal.reverse = true;
    assert_eq!(evaluate(f, "A👩‍💻e\u{301}B.txt").0, "AB.txt");
    let mut f = form();
    f.removal.cut = Cut::Between;
    f.text.insert("left", "[".into());
    f.text.insert("right", "]".into());
    f.removal.include = true;
    f.removal.digits = true;
    assert_eq!(evaluate(f, "ab[private]2cd.txt").0, "abcd.txt");
    let mut f = form();
    f.text.insert("from", "5".into());
    f.removal.cut = Cut::Between;
    f.removal.all = true;
    f.text.insert("prefix", "new".into());
    assert_eq!(evaluate(f, "old.csv").0, "new.csv");
    let mut f = form();
    f.cleanup = Cleanup {
        trim: true,
        collapse: true,
        brackets: true,
        hyphens: true,
        underscores: true,
        normalize: true,
        zeroes: true,
        separators: true,
    };
    assert_eq!(
        evaluate(f, "_Cafe\u{301}__- 0004_(small [2])_000.png").0,
        "Café 4 0.png"
    );
}

#[test]
fn dates_are_validated_and_missing_sources_can_skip_or_fall_back() {
    for bad in ["", "%Q", "%Z", "%Y/%m", "%H:%M"] {
        assert!(tokens::date_format(bad).is_err(), "{bad}");
    }
    let mut f = form();
    f.date = Placement::Prefix;
    f.source = DateSource::Taken;
    f.format = FORMATS.len() - 1;
    f.text.insert("custom_format", "YYYY_MMM_DD-HHmmss".into());
    f.text.insert("prefix", "New-".into());
    f.fallback = Fallback::Skip;
    let (name, feedback) = evaluate(f.clone(), "a.jpg");
    assert_eq!(name, "a.jpg");
    assert_eq!(feedback.skipped, 1);
    f.fallback = Fallback::Use(DateSource::Now);
    let (name, feedback) = evaluate(f.clone(), "a.jpg");
    assert_eq!(name, "2026_Jan_03-140506-New-a.jpg");
    assert_eq!(feedback.fallback, 1);
    f.fixed = true;
    f.text.insert("fixed_date", "2024-02-29".into());
    f.text.insert("custom_format", "%Y%m%d".into());
    assert_eq!(evaluate(f, "a.jpg").0, "20240229-New-a.jpg");
}

#[test]
fn tokens_expand_original_metadata_without_recursion() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = tmp.path().join("Photos");
    std::fs::create_dir(&parent).unwrap();
    let path = parent.join("beach.png");
    image::RgbImage::new(23, 12).save(&path).unwrap();
    let source = Source::new(FileEntry::from_path(path).unwrap());
    let tokens = Tokens {
        cancelled: &|| false,
        source: &source,
        index: 2,
        now: now(),
        utc: false,
    };
    assert_eq!(
        tokens
            .expand("{parent}_{name}-{index:000}-{width}x{height}-{year}{month}{day}.{ext}")
            .unwrap(),
        "Photos_beach-002-23x12-20260103.png"
    );
    assert_eq!(
        tokens.expand("{{index}-{unknown}").unwrap(),
        "{index}-{unknown}"
    );
    let mut f = form();
    f.anchor = Anchor::After;
    f.text.insert("marker", "-".into());
    f.text.insert("insert", "{index}".into());
    assert_eq!(evaluate(f.clone(), "abc-def.png").0, "abc-2def.png");
    f.text.insert("insert", "{taken}".into());
    assert_eq!(evaluate(f, "abc.png").0, "abc.png");
}

#[test]
fn numbering_can_sort_restart_reserve_excluded_slots_and_target_duplicates() {
    assert_eq!(Style::Letters.format(27, 0).unwrap(), "AA");
    assert_eq!(Style::LowerLetters.format(26, 0).unwrap(), "z");
    assert_eq!(Style::Roman.format(944, 0).unwrap(), "CMXLIV");
    assert!(Style::Roman.format(4000, 0).is_err());
    let dir = tempfile::tempdir().unwrap();
    let items = ["pic10.png", "pic2.png", "pic4.txt"].map(|name| {
        let path = dir.path().join(name);
        std::fs::write(&path, "").unwrap();
        Source::new(FileEntry::from_path(path).unwrap())
    });
    let run = |f: Form, checked: &[bool]| {
        let p = Preview::build(&items, checked, &f.rules().unwrap(), now());
        assert_eq!(p.errors, 0);
        p.rows.iter().map(|r| r.name.clone()).collect::<Vec<_>>()
    };
    let mut f = form();
    f.number = Placement::Suffix;
    f.sequence.order = Order::Name;
    f.sequence.auto_pad = true;
    f.text.insert("start", "9".into());
    assert_eq!(
        run(f.clone(), &[true; 3]),
        ["pic10-11.png", "pic2-09.png", "pic4-10.txt"]
    );
    f.sequence.gaps = true;
    assert_eq!(
        run(f.clone(), &[true, true, false]),
        ["pic10-11.png", "pic2-09.png", "pic4.txt"]
    );
    f.sequence.restart = Restart::Extension;
    assert_eq!(
        run(f.clone(), &[true; 3]),
        ["pic10-10.png", "pic2-09.png", "pic4-09.txt"]
    );
    f.sequence.duplicates = true;
    f.removal.all = true;
    f.text.insert("prefix", "X".to_owned());
    assert_eq!(run(f, &[true; 3]), ["X-10.png", "X-09.png", "X.txt"]);
}

#[test]
fn automatic_width_uses_real_groups_and_digits_exclude_the_sign() {
    let dir = tempfile::tempdir().unwrap();
    let items = ["a.png", "b.txt", "c.log", "d"].map(|name| {
        let path = dir.path().join(name);
        std::fs::write(&path, "").unwrap();
        Source::new(FileEntry::from_path(path).unwrap())
    });
    let mut f = form();
    f.number = Placement::Suffix;
    f.sequence.auto_pad = true;
    f.sequence.restart = Restart::Extension;
    f.text.insert("start", "9".into());
    let p = Preview::build(&items, &[true; 4], &f.clone().rules().unwrap(), now());
    assert_eq!(p.feedback.numbers, ["9"; 4]);
    f.text.insert("start", "-9".into());
    f.text.insert("step", "-1".into());
    f.sequence.restart = Restart::Continuous;
    let p = Preview::build(&items, &[true; 4], &f.rules().unwrap(), now());
    assert_eq!(p.feedback.numbers, ["-09", "-10", "-11", "-12"]);
    assert_eq!(
        Style::Digits.format(i64::MIN, 0).unwrap(),
        i64::MIN.to_string()
    );
}

#[test]
fn gaps_bypass_skipped_scopes_and_manual_names_bypass_rule_feedback() {
    let dir = tempfile::tempdir().unwrap();
    let items = ["no_extension", "a.jpg", "b.jpg"].map(|name| {
        let path = dir.path().join(name);
        std::fs::write(&path, "").unwrap();
        Source::new(FileEntry::from_path(path).unwrap())
    });
    let mut f = form();
    f.number = Placement::Suffix;
    f.scope = Scope::Extension;
    f.sequence.gaps = true;
    f.text.insert("pattern", "jpg".into());
    f.text.insert("replacement", "png".into());
    f.case = Case::Upper;
    let run = |f: Form| {
        Preview::generate(
            &items,
            &[false, true, true],
            &f.rules().unwrap(),
            now(),
            &HashMap::from([(1, "custom.jpg".to_owned())]),
            &mut batch::Snapshots::default(),
            || false,
        )
        .unwrap()
    };
    let p = run(f.clone());
    assert_eq!(p.rows[2].name, "b.PNG-3");
    assert_eq!(p.feedback.regex.count, 1);
    assert_eq!(p.feedback.numbers, ["3"]);
    assert_eq!(p.rows[1].name, "custom.jpg");
    f.date = Placement::Prefix;
    f.source = DateSource::Taken;
    f.fallback = Fallback::Skip;
    let p = run(f);
    assert_eq!(p.feedback.skipped, 1);
    assert!(p.feedback.numbers.is_empty());
}

#[test]
fn refresh_updates_size_order_but_preserves_pinned_identity() {
    let dir = tempfile::tempdir().unwrap();
    let items = ["a", "bb"].map(|name| {
        let path = dir.path().join(name);
        std::fs::write(&path, name).unwrap();
        let item = Source::new(FileEntry::from_path(path).unwrap());
        item.pin_local();
        item
    });
    let mut f = form();
    f.number = Placement::Suffix;
    f.sequence.order = Order::Size;
    let rules = f.rules().unwrap();
    let run = |items: &[Source]| Preview::build(items, &[true; 2], &rules, now());
    assert_eq!(run(&items).order, [0, 1]);
    let a = dir.path().join("a");
    std::fs::write(&a, "larger").unwrap();
    let refreshed = items.each_ref().map(Source::refreshed);
    assert_eq!(run(&refreshed).order, [1, 0]);
    std::fs::rename(&a, dir.path().join("aside")).unwrap();
    std::fs::write(&a, "larger").unwrap();
    assert!(refreshed[0].refreshed().info().is_err());
    let outcome = batch::apply(&run(&refreshed).changes);
    assert!(outcome.failure.is_some());
    assert!(a.is_file());
}

#[test]
fn extension_warnings_track_actual_file_suffixes_and_protect_shortcuts() {
    use batch::{ExtensionChange::*, extension_change, validate_candidate};
    let source = |name, dir| Source::new(FileEntry::test(name, dir, None, None));
    let photo = source("summer.trip.JPG", false);
    assert_eq!(extension_change(&photo, "copy.jpg"), None);
    assert_eq!(extension_change(&photo, "copy.png"), Some(Replaced));
    assert_eq!(extension_change(&photo, "copy"), Some(Removed));
    assert_eq!(
        extension_change(&source(".profile", false), "copy.txt"),
        Some(Added)
    );
    assert_eq!(
        extension_change(&source("photos.2025", true), "photos.2026"),
        None
    );
    let link = source("example.lnk", false);
    assert_eq!(extension_change(&link, "example.txt"), None);
    assert!(validate_candidate(&link, "example.txt").is_err());
    assert!(validate_candidate(&link, "copy.lnk").is_ok());
    for bad in ["", "bad:name", "..", "AUX.txt", "space ", "bad."] {
        assert!(validate_candidate(&photo, bad).is_err(), "{bad}");
    }
}

#[test]
fn invalid_date_tokens_regex_spans_and_unknown_tokens_are_precise() {
    assert!(
        tokens::date_format("YYYY-MM-QQ")
            .unwrap_err()
            .contains("QQ")
    );
    assert_eq!(
        tokens::date_format("'Trip' YYYY-MM-'QQ'").unwrap(),
        "Trip %Y-%m-QQ"
    );
    assert!(tokens::date_format("YYYY-%m").is_err());
    assert!(tokens::date_format("YYYY-'unclosed").is_err());
    assert_eq!(
        tokens::date_format("%Y-%m-%d_%H%M%S").unwrap(),
        "%Y-%m-%d_%H%M%S"
    );
    let text = "旅_{year}_{{literal}_{index:00}_{typo}_{index:}";
    let spans = tokens::spans(text)
        .into_iter()
        .map(|(r, b)| (&text[r], b))
        .collect::<Vec<_>>();
    assert_eq!(
        spans,
        [
            ("{year}", true),
            ("{index:00}", true),
            ("{typo}", false),
            ("{index:}", false)
        ]
    );
    let mut f = form();
    f.text.insert("prefix", text.into());
    assert_eq!(
        evaluate(f.clone(), "a.txt").0,
        "旅_2026_{literal}_02_{typo}_{index:}a.txt"
    );
    let pattern = "旅(";
    f.text.insert("pattern", pattern.into());
    let error = f.rules().err().unwrap();
    assert_eq!(error.field, "pattern");
    assert_eq!(&pattern[error.span.unwrap()], "(");
    assert!(error.message.contains("Character 2"));
    let mut f = form();
    f.number = Placement::Suffix;
    f.text.insert("step", "-".into());
    assert!(f.rules().err().unwrap().incomplete);
}

#[test]
fn automatic_resolution_follows_rules_and_respects_manual_and_hidden_names() {
    let dir = tempfile::tempdir().unwrap();
    let items = ["a.jpg", "b.jpg", "c.jpg"].map(|name| {
        let path = dir.path().join(name);
        std::fs::write(&path, name).unwrap();
        Source::new(FileEntry::from_path(path).unwrap())
    });
    let run = |f: Form, edits: &HashMap<usize, String>| {
        Preview::generate(
            &items,
            &[true; 3],
            &f.rules().unwrap(),
            now(),
            edits,
            &mut batch::Snapshots::default(),
            || false,
        )
        .unwrap()
    };
    let mut f = form();
    f.removal.all = true;
    f.text.insert("prefix", "Photo".into());
    let p = run(f.clone(), &HashMap::new());
    assert!(p.rows.iter().all(|r| r.conflict));
    assert!(p.rows[1].error.as_ref().unwrap().contains("b.jpg"));
    f.auto = Arc::new(HashSet::from([0]));
    let p = run(f.clone(), &HashMap::new());
    assert_eq!(p.rows[0].name, "Photo (2).jpg");
    assert_eq!(p.rows[1].name, "Photo.jpg");
    assert_eq!(p.rows[2].name, "Photo.jpg");
    assert_eq!(p.errors, 2);
    f.auto = Arc::new(HashSet::from([0, 1, 2]));
    let edits = HashMap::from([(2, "Photo.jpg".to_owned())]);
    let p = run(f.clone(), &edits);
    assert_eq!(p.errors, 0);
    assert_eq!(p.rows[2].name, "Photo.jpg");
    assert_eq!(p.rows[0].name, "Photo (2).jpg");
    assert_eq!(p.rows[1].name, "Photo (3).jpg");
    f.text.insert("prefix", "Holiday".into());
    std::fs::write(dir.path().join("Holiday (2).jpg"), "external").unwrap();
    let p = run(f, &edits);
    assert_eq!(p.errors, 0);
    assert_eq!(p.rows[0].name, "Holiday.jpg");
    assert_eq!(p.rows[1].name, "Holiday (3).jpg");
    assert_eq!(p.rows[1].numbered_from.as_deref(), Some("Holiday.jpg"));
    assert_eq!(p.rows[2].name, "Photo.jpg");
    assert_eq!(p.rows[2].generated.as_deref(), Some("Holiday.jpg"));
    assert!(p.rows[2].numbered_from.is_none());
    assert!(dir.path().join("a.jpg").exists());
}

// Run explicitly with --ignored --nocapture. Keep timing out of CI assertions.
#[test]
#[ignore = "creates 10,000 real files to profile repeated changed previews"]
fn profile_power_rename_large_batches() {
    use super::super::search::SearchMatcher;
    let dir = tempfile::tempdir().unwrap();
    let items: Vec<_> = (0..10_000)
        .map(|i| {
            let path = dir.path().join(format!("IMG_{}.jpg", (i * 7331) % 10_000));
            std::fs::write(&path, []).unwrap();
            Source::new(FileEntry::from_path(path).unwrap())
        })
        .collect();
    let mut form = form();
    form.text.insert("pattern", r"^IMG_(\d+)$".into());
    form.text.insert("replacement", "photo-$1".into());
    form.sequence.order = sequence::Order::Name;
    form.number = Placement::Suffix;
    let mut cache = batch::Snapshots::default();
    let checked = vec![true; items.len()];
    let mut text = batch::TextCache::default();
    let overrides = Arc::new(HashMap::new());
    for prefix in ["T", "Tr", "Tri", "Trip"] {
        let start = Instant::now();
        form.text.insert("prefix", prefix.into());
        let preview = Preview::generate_cached(
            &items,
            &checked,
            &form.clone().rules().unwrap(),
            now(),
            &overrides,
            batch::PreviewRun {
                snapshots: &mut cache,
                text: Some(text.for_rules(&form, &overrides)),
                progress: &|_| {},
            },
            || false,
        )
        .unwrap();
        assert_eq!(preview.changes.len(), items.len());
        assert_eq!(preview.errors, 0);
        assert!(
            preview
                .rows
                .iter()
                .all(|r| r.name.starts_with(&format!("{prefix}photo-")))
        );
        eprintln!("10k changed {prefix} {:?}", start.elapsed());
    }
    let names: Vec<_> = (0..50_000)
        .map(|i| format!("Photo-{}.jpg", (i * 7331) % 50_000))
        .collect();
    let start = Instant::now();
    let matcher = SearchMatcher::new("photo-*2*.jpg");
    let mut visible: Vec<_> = (0..names.len())
        .filter(|&i| matcher.matches(&names[i]))
        .collect();
    assert!(visible.len() > 10_000);
    super::super::sorting::sort_name_indices(&mut visible, |i| &names[i], false);
    eprintln!(
        "50k search and natural sort, {} matches {:?}",
        visible.len(),
        start.elapsed()
    );
}

#[test]
fn cached_rule_stages_keep_feedback_and_reject_stale_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let items = ["a1.jpg", "b2.jpg"].map(|name| {
        let path = dir.path().join(name);
        std::fs::write(&path, []).unwrap();
        Source::new(FileEntry::from_path(path).unwrap())
    });
    let mut form = form();
    form.text.insert("pattern", r"(\d)".into());
    form.text.insert("replacement", "X".into());
    let mut cache = batch::TextCache::default();
    let mut snapshots = batch::Snapshots::default();
    let mut run = |form: &Form, checked: [bool; 2], edits: HashMap<usize, String>| {
        let edits = Arc::new(edits);
        Preview::generate_cached(
            &items,
            &checked,
            &form.clone().rules().unwrap(),
            now(),
            &edits,
            batch::PreviewRun {
                snapshots: &mut snapshots,
                text: Some(cache.for_rules(form, &edits)),
                progress: &|_| {},
            },
            || false,
        )
        .unwrap()
    };
    let first = run(&form, [true, true], HashMap::new());
    form.text.insert("prefix", "copy-".into());
    let second = run(&form, [true, true], HashMap::new());
    assert_eq!(first.feedback.regex.count, 2);
    assert_eq!(second.feedback.regex.count, 2);
    assert_eq!(second.rows[0].name, "copy-aX.jpg");
    assert_eq!(second.feedback.add.as_deref(), Some("copy-aX"));
    form.text.insert("replacement", "Y".into());
    assert_eq!(
        run(&form, [true, true], HashMap::new()).rows[1].name,
        "copy-bY.jpg"
    );
    let subset = run(&form, [false, true], HashMap::new());
    assert_eq!(subset.feedback.regex.count, 1);
    let manual = run(
        &form,
        [true, true],
        HashMap::from([(1, "manual.jpg".into())]),
    );
    assert_eq!(manual.feedback.regex.count, 1);
    assert_eq!(manual.rows[1].generated.as_deref(), Some("copy-bY.jpg"));
}

#[test]
fn only_changed_included_names_in_the_viewport_animate_even_in_large_batches() {
    let mut previous = (0..10_000)
        .map(|_| batch::Row::default())
        .collect::<Vec<_>>();
    let next = (0..10_000)
        .map(|_| batch::Row::default())
        .collect::<Vec<_>>();
    let mut checked = vec![true; previous.len()];
    checked[967] = false;
    for i in [2, 967, 970] {
        previous[i].name = "changed".into();
    }
    let visible = (0..10_000).collect::<Vec<_>>();
    let anim = table::animated_names(&previous, &next, &visible, 960..980, &checked);
    assert_eq!(anim, HashMap::from([(970, String::from("changed"))]));
}
