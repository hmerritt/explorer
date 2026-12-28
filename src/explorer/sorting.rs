use std::cmp::Ordering;

use crate::explorer::entry::FileEntry;
use crate::settings::{FileSortColumn, FileSortSettings, SortDirection};

pub(super) fn sort_entries(entries: &mut [FileEntry], sort: FileSortSettings) {
    if entries.len() < 64 {
        entries.sort_by(|a, b| compare_entries(a, b, sort));
        return;
    }
    let names: Vec<_> = entries.iter().map(|entry| name_key(&entry.name)).collect();
    let types = (sort.column == FileSortColumn::Type).then(|| {
        entries
            .iter()
            .map(|entry| name_key(&entry.type_label()))
            .collect::<Vec<_>>()
    });
    let mut order: Vec<_> = (0..entries.len()).collect();
    order.sort_by(|&i, &j| {
        let (a, b) = (&entries[i], &entries[j]);
        b.sorts_as_directory()
            .cmp(&a.sorts_as_directory())
            .then_with(|| {
                let name = || compare_keys(&names[i], &names[j]);
                match sort.column {
                    FileSortColumn::Name => compare_with_direction(name(), sort.direction),
                    FileSortColumn::DateModified => {
                        compare_optional_values(a.modified, b.modified, sort.direction)
                            .then_with(name)
                    }
                    FileSortColumn::Size => {
                        compare_optional_values(a.size, b.size, sort.direction).then_with(name)
                    }
                    FileSortColumn::Type => {
                        let keys = types.as_ref().unwrap();
                        compare_with_direction(compare_keys(&keys[i], &keys[j]), sort.direction)
                            .then_with(name)
                    }
                }
            })
    });
    // Invert the permutation so every swap puts one entry in its final slot.
    let mut destinations = vec![0; entries.len()];
    for (to, from) in order.into_iter().enumerate() {
        destinations[from] = to;
    }
    for i in 0..entries.len() {
        while destinations[i] != i {
            let to = destinations[i];
            entries.swap(i, to);
            destinations.swap(i, to);
        }
    }
}

#[cfg(feature = "benchmarks")]
pub(super) fn benchmark_entries_are_sorted(entries: &[FileEntry], sort: FileSortSettings) -> bool {
    entries
        .windows(2)
        .all(|pair| !compare_entries(&pair[0], &pair[1], sort).is_gt())
}

/// Sort a subset of row indices without recreating natural keys for each comparison.
/// Equal names retain their incoming order, including in descending order.
pub(super) fn sort_name_indices<'a>(
    indices: &mut [usize],
    name: impl Fn(usize) -> &'a str,
    descending: bool,
) {
    let mut keyed: Vec<_> = indices.iter().map(|&i| (i, name_key(name(i)))).collect();
    keyed.sort_by(|(_, a), (_, b)| {
        if descending {
            compare_keys(b, a)
        } else {
            compare_keys(a, b)
        }
    });
    for (idx, (row, _)) in indices.iter_mut().zip(keyed) {
        *idx = row;
    }
}

pub(crate) fn compare_file_names(a: &str, b: &str) -> Ordering {
    compare_names(a, b)
}

fn compare_entries(a: &FileEntry, b: &FileEntry, sort: FileSortSettings) -> Ordering {
    match (a.sorts_as_directory(), b.sorts_as_directory()) {
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        _ => compare_entries_in_group(a, b, sort),
    }
}

fn compare_entries_in_group(a: &FileEntry, b: &FileEntry, sort: FileSortSettings) -> Ordering {
    match sort.column {
        FileSortColumn::Name => {
            compare_with_direction(compare_names(&a.name, &b.name), sort.direction)
        }
        FileSortColumn::DateModified => {
            compare_optional_values(a.modified, b.modified, sort.direction)
                .then_with(|| compare_names(&a.name, &b.name))
        }
        FileSortColumn::Type => compare_with_direction(
            compare_names(&a.type_label(), &b.type_label()),
            sort.direction,
        )
        .then_with(|| compare_names(&a.name, &b.name)),
        FileSortColumn::Size => compare_optional_values(a.size, b.size, sort.direction)
            .then_with(|| compare_names(&a.name, &b.name)),
    }
}

fn compare_optional_values<T: Ord>(
    a: Option<T>,
    b: Option<T>,
    direction: SortDirection,
) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => compare_with_direction(a.cmp(&b), direction),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn compare_with_direction(ordering: Ordering, direction: SortDirection) -> Ordering {
    match direction {
        SortDirection::Ascending => ordering,
        SortDirection::Descending => ordering.reverse(),
    }
}

#[cfg(windows)]
fn name_key(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

#[cfg(windows)]
fn compare_keys(a: &[u16], b: &[u16]) -> Ordering {
    // SAFETY: name_key always appends a terminating NUL.
    unsafe { windows_sys::Win32::UI::Shell::StrCmpLogicalW(a.as_ptr(), b.as_ptr()) }.cmp(&0)
}

#[cfg(not(windows))]
fn name_key(s: &str) -> (Vec<NaturalPart>, String) {
    (natural_key(s), s.to_owned())
}

#[cfg(not(windows))]
fn compare_keys(a: &(Vec<NaturalPart>, String), b: &(Vec<NaturalPart>, String)) -> Ordering {
    a.cmp(b)
}

fn compare_names(a: &str, b: &str) -> Ordering {
    compare_keys(&name_key(a), &name_key(b))
}

#[cfg(not(target_os = "windows"))]
#[derive(Debug, Eq, Ord, PartialEq, PartialOrd)]
enum NaturalPart {
    Text(String),
    Number(u64),
}

#[cfg(not(target_os = "windows"))]
fn natural_key(value: &str) -> Vec<NaturalPart> {
    let mut parts = Vec::new();
    let mut chars = value.chars().peekable();

    while let Some(ch) = chars.peek().copied() {
        if ch.is_ascii_digit() {
            let mut digits = String::new();
            while let Some(next) = chars.peek().copied() {
                if next.is_ascii_digit() {
                    digits.push(next);
                    chars.next();
                } else {
                    break;
                }
            }
            parts.push(NaturalPart::Number(digits.parse().unwrap_or(u64::MAX)));
        } else {
            let mut text = String::new();
            while let Some(next) = chars.peek().copied() {
                if next.is_ascii_digit() {
                    break;
                }
                text.extend(next.to_lowercase());
                chars.next();
            }
            parts.push(NaturalPart::Text(text));
        }
    }

    parts
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::explorer::entry::{DirectoryLinkKind, FileEntry, ShellShortcutTargetKind};
    use std::path::PathBuf;
    use std::time::{Duration, UNIX_EPOCH};

    fn sort(column: FileSortColumn, direction: SortDirection) -> FileSortSettings {
        FileSortSettings { column, direction }
    }

    fn names(entries: &[FileEntry]) -> Vec<&str> {
        entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>()
    }

    #[test]
    fn cached_keys_match_reference_comparator() {
        let entries: Vec<_> = (0..500)
            .rev()
            .map(|i| {
                FileEntry::test(
                    &format!("a{}-{}.{}", i % 37, i % 9, i % 5),
                    i % 7 == 0,
                    Some(i % 11),
                    None,
                )
            })
            .collect();
        for column in [
            FileSortColumn::Name,
            FileSortColumn::Type,
            FileSortColumn::Size,
            FileSortColumn::DateModified,
        ] {
            for direction in [SortDirection::Ascending, SortDirection::Descending] {
                let mut expected = entries.clone();
                let mut actual = entries.clone();
                expected.sort_by(|a, b| compare_entries(a, b, sort(column, direction)));
                sort_entries(&mut actual, sort(column, direction));
                assert_eq!(actual, expected);
            }
        }
    }

    #[test]
    fn sorts_directories_before_files() {
        let mut entries = vec![
            FileEntry::test("b.txt", false, Some(1), None),
            FileEntry::test("c", true, None, None),
            FileEntry::test("a.txt", false, Some(1), None),
            FileEntry::test("a", true, None, None),
        ];

        sort_entries(
            &mut entries,
            sort(FileSortColumn::Name, SortDirection::Ascending),
        );

        assert_eq!(names(&entries), vec!["a", "c", "a.txt", "b.txt"]);

        sort_entries(
            &mut entries,
            sort(FileSortColumn::Name, SortDirection::Descending),
        );

        assert_eq!(names(&entries), vec!["c", "a", "b.txt", "a.txt"]);
    }

    #[test]
    fn sorts_filesystem_directory_links_with_directories() {
        let mut entries = vec![
            FileEntry::test("b.txt", false, Some(1), None),
            FileEntry::test_directory_link("linked", DirectoryLinkKind::FilesystemLink),
            FileEntry::test("a", true, None, None),
        ];

        sort_entries(
            &mut entries,
            sort(FileSortColumn::Name, SortDirection::Ascending),
        );

        assert_eq!(names(&entries), vec!["a", "linked", "b.txt"]);
    }

    #[test]
    fn sorts_shell_directory_shortcuts_with_files() {
        let mut entries = vec![
            FileEntry::test("z.txt", false, Some(1), None),
            FileEntry::test("folder", true, None, None),
            FileEntry::test_directory_link(
                "a shortcut.lnk",
                DirectoryLinkKind::ShellShortcut {
                    target: PathBuf::from("target"),
                    target_kind: ShellShortcutTargetKind::Directory,
                },
            ),
        ];

        sort_entries(
            &mut entries,
            sort(FileSortColumn::Name, SortDirection::Ascending),
        );

        assert_eq!(names(&entries), vec!["folder", "a shortcut.lnk", "z.txt"]);
    }

    #[test]
    fn sorts_names_naturally() {
        let mut entries = vec![
            FileEntry::test("file10.txt", false, Some(1), None),
            FileEntry::test("file2.txt", false, Some(1), None),
            FileEntry::test("file1.txt", false, Some(1), None),
        ];

        sort_entries(
            &mut entries,
            sort(FileSortColumn::Name, SortDirection::Ascending),
        );

        assert_eq!(
            names(&entries),
            vec!["file1.txt", "file2.txt", "file10.txt"]
        );

        sort_entries(
            &mut entries,
            sort(FileSortColumn::Name, SortDirection::Descending),
        );

        assert_eq!(
            names(&entries),
            vec!["file10.txt", "file2.txt", "file1.txt"]
        );
    }

    #[test]
    fn sorts_by_date_modified_in_both_directions_with_missing_last() {
        let oldest = UNIX_EPOCH + Duration::from_secs(10);
        let newest = UNIX_EPOCH + Duration::from_secs(30);
        let mut entries = vec![
            FileEntry::test("missing.txt", false, Some(1), None),
            FileEntry::test("new.txt", false, Some(1), Some(newest)),
            FileEntry::test("old.txt", false, Some(1), Some(oldest)),
        ];

        sort_entries(
            &mut entries,
            sort(FileSortColumn::DateModified, SortDirection::Ascending),
        );

        assert_eq!(names(&entries), vec!["old.txt", "new.txt", "missing.txt"]);

        sort_entries(
            &mut entries,
            sort(FileSortColumn::DateModified, SortDirection::Descending),
        );

        assert_eq!(names(&entries), vec!["new.txt", "old.txt", "missing.txt"]);
    }

    #[test]
    fn sorts_by_size_in_both_directions_with_missing_last() {
        let mut entries = vec![
            FileEntry::test("missing.txt", false, None, None),
            FileEntry::test("large.txt", false, Some(30), None),
            FileEntry::test("small.txt", false, Some(10), None),
        ];

        sort_entries(
            &mut entries,
            sort(FileSortColumn::Size, SortDirection::Ascending),
        );

        assert_eq!(
            names(&entries),
            vec!["small.txt", "large.txt", "missing.txt"]
        );

        sort_entries(
            &mut entries,
            sort(FileSortColumn::Size, SortDirection::Descending),
        );

        assert_eq!(
            names(&entries),
            vec!["large.txt", "small.txt", "missing.txt"]
        );
    }

    #[test]
    fn sorts_by_type_in_both_directions() {
        let mut entries = vec![
            FileEntry::test("readme.md", false, Some(1), None),
            FileEntry::test("notes.txt", false, Some(1), None),
            FileEntry::test("folder", true, None, None),
            FileEntry::test("app.exe", false, Some(1), None),
        ];

        sort_entries(
            &mut entries,
            sort(FileSortColumn::Type, SortDirection::Ascending),
        );

        assert_eq!(
            names(&entries),
            vec!["folder", "app.exe", "readme.md", "notes.txt"]
        );

        sort_entries(
            &mut entries,
            sort(FileSortColumn::Type, SortDirection::Descending),
        );

        assert_eq!(
            names(&entries),
            vec!["folder", "notes.txt", "readme.md", "app.exe"]
        );
    }

    #[test]
    fn metadata_sort_ties_fall_back_to_name_ascending() {
        let mut entries = vec![
            FileEntry::test("b.txt", false, Some(10), None),
            FileEntry::test("a.txt", false, Some(10), None),
        ];

        sort_entries(
            &mut entries,
            sort(FileSortColumn::Size, SortDirection::Descending),
        );

        assert_eq!(names(&entries), vec!["a.txt", "b.txt"]);
    }

    #[test]
    fn type_sort_ties_fall_back_to_name_ascending() {
        let mut entries = vec![
            FileEntry::test("b.txt", false, Some(10), None),
            FileEntry::test("a.txt", false, Some(10), None),
        ];

        sort_entries(
            &mut entries,
            sort(FileSortColumn::Type, SortDirection::Descending),
        );

        assert_eq!(names(&entries), vec!["a.txt", "b.txt"]);
    }

    #[test]
    fn sorting_is_deterministic_for_case_differences() {
        let mut entries = vec![
            FileEntry::test("Readme.md", false, Some(1), None),
            FileEntry::test("README.md", false, Some(1), None),
        ];

        sort_entries(
            &mut entries,
            sort(FileSortColumn::Name, SortDirection::Ascending),
        );

        #[cfg(target_os = "windows")]
        assert_eq!(names(&entries), vec!["Readme.md", "README.md"]);
        #[cfg(not(target_os = "windows"))]
        assert_eq!(names(&entries), vec!["README.md", "Readme.md"]);
    }
}
