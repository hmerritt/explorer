use super::super::{
    portable_devices as portable, remote_directory_cache::DirectoryMutation, remote_fs as remote,
    trash,
};
use super::{
    metadata::{Info, Source, inspect},
    rules::{Placement, Rules, validate},
    sequence::Counter,
    text_rules::Feedback,
    tokens::Tokens,
};
use chrono::NaiveDateTime;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
use unicode_normalization::UnicodeNormalization;

#[derive(Clone, Debug)]
pub(in crate::explorer) struct Change {
    pub(in crate::explorer) path: PathBuf,
    old: String,
    new: String,
    identity: String,
}

pub(super) struct Preview {
    pub rows: Vec<Row>,
    pub feedback: Feedback,
    pub changes: Vec<Change>,
    pub errors: usize,
    pub has_empty_names: bool,
    pub suggestions: HashMap<usize, String>,
}

pub(super) struct Row {
    pub name: String,
    pub error: Option<String>,
}

impl Preview {
    #[cfg(test)]
    pub fn build(items: &[Source], checked: &[bool], rules: &Rules, now: NaiveDateTime) -> Self {
        Self::generate(items, checked, rules, now, &HashMap::new(), || false).unwrap()
    }

    pub fn generate(
        items: &[Source],
        checked: &[bool],
        rules: &Rules,
        now: NaiveDateTime,
        overrides: &HashMap<usize, String>,
        cancelled: impl Fn() -> bool,
    ) -> Option<Self> {
        let mut feedback = Feedback::default();
        feedback.regex.warning = rules.regex.as_ref().and_then(|r| r.warning());
        let order = rules.sequence.indices(items, checked, now, &cancelled)?;
        let input = |pos: usize, index: usize| Tokens {
            source: &items[index],
            now,
            index: pos + 1,
            utc: rules.utc,
        };
        let only_duplicates = rules.number != Placement::Off && rules.sequence.duplicates;
        let mut duplicates = HashSet::new();
        if only_duplicates {
            // Collisions are per directory, using the same name comparison as check().
            let mut first = HashMap::new();
            for (pos, &index) in order.iter().enumerate() {
                if cancelled() {
                    return None;
                }
                if !checked[index] {
                    continue;
                }
                let name = if let Some(name) = overrides.get(&index) {
                    name.clone()
                } else {
                    let Ok(name) = rules.process(
                        &input(pos, index),
                        &mut Counter::default(),
                        &mut Feedback::default(),
                        false,
                    ) else {
                        continue;
                    };
                    name
                };
                let parent = items[index].entry.path.parent()?;
                if let Some(other) = first.insert((parent, key(parent, &name)), index) {
                    duplicates.insert(other);
                    duplicates.insert(index);
                }
            }
        }
        let mut counter = Counter::default();
        counter.count = if only_duplicates {
            duplicates.len()
        } else {
            order.len()
        };
        let mut rows: Vec<_> = items
            .iter()
            .map(|s| Row {
                name: s.entry.name.clone(),
                error: None,
            })
            .collect();
        let mut changes = Vec::new();
        let mut has_empty_names = false;
        let mut indices = Vec::new();
        for (pos, &index) in order.iter().enumerate() {
            if cancelled() {
                return None;
            }
            let source = &items[index];
            let entry = &source.entry;
            let row = &mut rows[index];
            let numbered = !only_duplicates || duplicates.contains(&index);
            if checked[index] {
                let result = source.info().and_then(|info| {
                    let generated =
                        rules.process(&input(pos, index), &mut counter, &mut feedback, numbered);
                    if let Some(name) = overrides.get(&index) {
                        row.name.clone_from(name);
                        if let Some(suffix) =
                            super::super::rename::hidden_rename_suffix(entry, true)
                            && !name.ends_with(&suffix)
                        {
                            return Err(format!("Keep the protected {suffix} extension."));
                        }
                    } else {
                        row.name = generated?;
                    }
                    if row.name.is_empty() {
                        // Leave the row editable, but never plan a move to an empty path.
                        has_empty_names = true;
                    } else if row.name != entry.name {
                        // Keep invalid proposals visible in After, but never
                        // include them in the executable set of changes.
                        validate(&row.name)?;
                        if cfg!(target_os = "linux")
                            && !portable::is_portable_path(&entry.path)
                            && !remote::is_remote(&entry.path)
                            && row.name.len() > 255
                        {
                            return Err("The file name exceeds 255 bytes.".into());
                        }
                        indices.push(index);
                        changes.push(Change {
                            path: entry.path.clone(),
                            old: entry.name.clone(),
                            new: row.name.clone(),
                            identity: info.identity.clone(),
                        });
                    }
                    Ok(())
                });
                row.error = result.err();
            } else if numbered && rules.number != Placement::Off {
                // Keep a gap in the sequence without evaluating unchecked rows as rename targets.
                let _ = rules.process(
                    &input(pos, index),
                    &mut counter,
                    &mut Feedback::default(),
                    true,
                );
            }
        }
        let plan = check(&changes, cancelled)?;
        let suggestions = plan
            .suggestions
            .into_iter()
            .map(|(i, name)| (indices[i], name))
            .collect();
        for (i, error) in plan.errors {
            rows[indices[i]].error = Some(error)
        }
        let errors = rows.iter().filter(|r| r.error.is_some()).count();
        Some(Self {
            rows,
            feedback,
            changes,
            errors,
            has_empty_names,
            suggestions,
        })
    }
}

pub(super) fn display(path: &Path) -> String {
    remote::display_address(path)
        .or_else(|| portable::display_address(path))
        .unwrap_or_else(|| path.display().to_string())
}

fn key(parent: &Path, name: &str) -> String {
    if portable::is_portable_path(parent)
        || (cfg!(any(windows, target_os = "macos")) && !remote::is_remote(parent))
    {
        name.nfc().collect::<String>().to_lowercase()
    } else {
        name.to_owned()
    }
}

struct Plan {
    groups: Vec<Vec<usize>>,
    stage: HashSet<usize>,
    errors: HashMap<usize, String>,
    suggestions: HashMap<usize, String>,
}

// Compare actual sibling names, including unchecked and hidden entries. MTP
// paths include a handle and SFTP paths are encoded, so joining names is wrong.
fn siblings(parent: &Path) -> Result<Vec<String>, String> {
    if let Some(loc) = remote::RemoteLocation::from_provider(parent) {
        return remote::runtime()
            .block_on(async { remote::session(&loc.site, 0).await?.list(&loc).await })
            .map(|list| list.into_iter().map(|(name, _)| name).collect())
            .map_err(|e| e.to_string());
    }
    if portable::is_portable_path(parent) {
        return portable::rename_siblings(parent);
    }
    let names = fs::read_dir(parent).map_err(|e| e.to_string())?;
    let mut result = Vec::new();
    for item in names {
        if let Ok(name) = item.map_err(|e| e.to_string())?.file_name().into_string() {
            result.push(name)
        }
    }
    Ok(result)
}

fn check(changes: &[Change], cancelled: impl Fn() -> bool) -> Option<Plan> {
    let mut parents: HashMap<&Path, Vec<usize>> = HashMap::new();
    for (i, c) in changes.iter().enumerate() {
        parents.entry(c.path.parent().unwrap()).or_default().push(i);
    }
    let mut plan = Plan {
        groups: Vec::new(),
        stage: HashSet::new(),
        errors: HashMap::new(),
        suggestions: HashMap::new(),
    };
    for (parent, group) in parents {
        if cancelled() {
            return None;
        }
        let sources: HashSet<_> = group.iter().map(|&i| changes[i].old.as_str()).collect();
        let names = match siblings(parent) {
            Ok(names) => names,
            Err(error) => {
                for i in group {
                    plan.errors.insert(i, error.clone());
                }
                continue;
            }
        };
        let mut present = HashSet::new();
        let mut occupied = HashSet::new();
        for name in &names {
            if sources.contains(name.as_str()) {
                present.insert(name.as_str());
            } else {
                occupied.insert(key(parent, name));
            }
        }
        let vacated: HashMap<_, _> = group
            .iter()
            .map(|&i| (key(parent, &changes[i].old), i))
            .collect();
        let mut outputs = HashMap::new();
        for &i in &group {
            let c = &changes[i];
            let target = key(parent, &c.new);
            if !present.contains(c.old.as_str()) {
                plan.errors
                    .insert(i, "Source is missing. Reopen the selection.".into());
            } else if occupied.contains(&target) {
                plan.errors
                    .insert(i, "An item with this name already exists.".into());
            } else if let Some(&holder) = vacated.get(&target) {
                // In a → b, b → c it is b that must move out of the way
                // before a can take its name, regardless of display order.
                plan.stage.insert(holder);
            } else if c.old.to_lowercase() == c.new.to_lowercase() {
                plan.stage.insert(i);
            }
            if let Some(other) = outputs.insert(target, i) {
                for row in [i, other] {
                    plan.errors.insert(row, "Duplicate target name.".into());
                }
            }
        }
        // Reserve original names and all proposals. Keep the first instance
        // of a duplicate when possible. Suggestions are never applied implicitly.
        if group.iter().any(|i| plan.errors.contains_key(i)) {
            let mut reserved: HashSet<_> = names.iter().map(|n| key(parent, n)).collect();
            reserved.extend(outputs.into_keys());
            let mut next = HashMap::new();
            for &i in &group {
                let name = &changes[i].new;
                let target = key(parent, name);
                let taken = occupied.contains(&target);
                let number = next.entry(target).or_insert(1usize);
                if !taken && *number == 1 {
                    *number = 2;
                    continue;
                }
                if cancelled() {
                    return None;
                }
                let (base, ext) = match name.rfind('.') {
                    Some(dot) if dot > 0 || changes[i].old.ends_with(name) => name.split_at(dot),
                    _ => (name.as_str(), ""),
                };
                *number = (*number).max(2);
                loop {
                    let candidate = if base.is_empty() {
                        format!("({number}){ext}")
                    } else {
                        format!("{base} ({number}){ext}")
                    };
                    *number += 1;
                    if reserved.insert(key(parent, &candidate)) {
                        plan.suggestions.insert(i, candidate);
                        break;
                    }
                }
            }
        }
        plan.groups.push(group);
    }
    // A selected parent must keep its original path until all its children are done.
    plan.groups
        .sort_by_key(|g| std::cmp::Reverse(changes[g[0]].path.components().count()));
    Some(plan)
}

impl Change {
    fn verify(&self) -> Result<Info, String> {
        let actual = inspect(&self.path, &self.old)?;
        if actual.identity != self.identity {
            return Err("The item changed since the preview.".into());
        }
        Ok(actual)
    }

    fn rename_to(&self, name: &str) -> Result<PathBuf, String> {
        let before = self.verify()?;
        if remote::is_remote(&self.path) {
            return match remote::rename(&self.path, name) {
                Ok(path) => Ok(path),
                Err(error) => {
                    let parent = remote::RemoteLocation::from_provider(self.path.parent().unwrap())
                        .ok_or("Missing SFTP parent.")?;
                    let to = parent.child(name)?.provider_path();
                    // A disconnected client may have lost a successful reply.
                    if remote::exists(&self.path) == Ok(false)
                        && inspect(&to, name).is_ok_and(|i| {
                            i.identity == before.identity && i.modified == before.modified
                        })
                    {
                        Ok(to)
                    } else {
                        Err(format!(
                            "{error}. Check both {} and {} before retrying.",
                            display(&self.path),
                            display(&to)
                        ))
                    }
                }
            };
        }
        if portable::is_portable_path(&self.path) {
            return portable::rename_checked(&self.path, &self.old, name);
        }
        let to = self.path.with_file_name(name);
        trash::rename_exclusive(&self.path, &to).map_err(|e| e.to_string())?;
        Ok(to)
    }
}

// Each entry describes the reverse move from its current location. The log
// includes temporary moves, so rollback can also unwind cycles.
struct Journal {
    current: Vec<Change>,
    moves: Vec<(usize, String)>,
}

impl Journal {
    fn step(&mut self, i: usize, name: &str) -> Result<(), String> {
        let c = &mut self.current[i];
        let path = c
            .rename_to(name)
            .map_err(|e| format!("{} → {name}: {e}", display(&c.path)))?;
        self.moves
            .push((i, std::mem::replace(&mut c.old, name.into())));
        c.path = path;
        Ok(())
    }

    fn finish(mut self, mut failure: Option<String>) -> Outcome {
        if let Some(message) = &mut failure {
            for (i, previous) in self.moves.into_iter().rev() {
                let c = &mut self.current[i];
                match c.rename_to(&previous) {
                    Ok(path) => {
                        c.old = previous;
                        c.path = path;
                    }
                    Err(e) => message.push_str(&format!(
                        "\nCould not restore {} to {previous}: {e}",
                        display(&c.path)
                    )),
                }
            }
        }
        Outcome {
            undo: self.current,
            failure,
        }
    }
}

pub(super) struct Outcome {
    pub undo: Vec<Change>,
    pub failure: Option<String>,
}

pub(super) fn apply(changes: &[Change]) -> Outcome {
    apply_with(changes, |_| Ok(()))
}

fn apply_with(changes: &[Change], before: impl Fn(usize) -> Result<(), String>) -> Outcome {
    let _guard = DirectoryMutation::new(changes.iter().map(|c| c.path.clone()));
    let mut journal = Journal {
        current: changes
            .iter()
            .map(|c| Change {
                new: c.old.clone(),
                ..c.clone()
            })
            .collect(),
        moves: Vec::new(),
    };
    let result = (|| -> Result<(), String> {
        let plan = check(changes, || false).unwrap();
        if let Some((&i, error)) = plan.errors.iter().min_by_key(|(i, _)| *i) {
            return Err(format!("{}: {error}", display(&changes[i].path)));
        }
        for c in changes {
            c.verify()
                .map_err(|e| format!("{}: {e}", display(&c.path)))?;
        }
        for group in plan.groups {
            for &i in &group {
                if plan.stage.contains(&i) {
                    static NEXT: AtomicU64 = AtomicU64::new(0);
                    let temp = format!(
                        ".explorer-rename-{}-{}",
                        std::process::id(),
                        NEXT.fetch_add(1, Ordering::Relaxed)
                    );
                    journal.step(i, &temp)?;
                }
            }
            for i in group {
                before(i)?;
                journal.step(i, &changes[i].new)?;
            }
        }
        Ok(())
    })();
    let mut result = journal.finish(result.err());
    // Child moves were performed under the original parent. Rebase their
    // undo paths on the final names, including any selected ancestors.
    let mut moved = HashMap::new();
    for (original, current) in changes.iter().zip(&result.undo) {
        moved.insert(original.path.as_path(), current.path.clone());
    }
    result.undo.retain(|c| c.old != c.new);
    for c in &mut result.undo {
        let mut path = c.path.clone();
        for parent in c.path.ancestors().skip(1) {
            if let Some(renamed) = moved.get(parent) {
                path = renamed.join(path.strip_prefix(parent).unwrap());
            }
        }
        c.path = path;
    }
    let _invalidate = DirectoryMutation::new(result.undo.iter().map(|c| c.path.clone()));
    result
}

pub(in crate::explorer) fn undo(changes: &[Change]) -> Result<Vec<PathBuf>, String> {
    let result = apply(changes);
    if let Some(error) = result.failure {
        return Err(error);
    }
    Ok(result.undo.into_iter().map(|c| c.path).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explorer::entry::FileEntry;
    use chrono::Local;
    fn change(path: &Path, new: &str) -> Change {
        let old = path.file_name().unwrap().to_str().unwrap().to_owned();
        Change {
            path: path.into(),
            identity: inspect(path, &old).unwrap().identity,
            old,
            new: new.into(),
        }
    }

    #[test]
    fn swap_case_and_nested_undo() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("old");
        fs::create_dir(&folder).unwrap();
        for name in ["a", "b", "c"] {
            fs::write(folder.join(name), name).unwrap()
        }
        let changes = [
            change(&folder, "new"),
            change(&folder.join("a"), "b"),
            change(&folder.join("b"), "a"),
            change(&folder.join("c"), "C"),
        ];
        let result = apply(&changes);
        assert_eq!(result.failure, None);
        assert_eq!(result.undo.len(), 4);
        assert_eq!(fs::read(temp.path().join("new/b")).unwrap(), b"a");
        assert_eq!(fs::read(temp.path().join("new/a")).unwrap(), b"b");
        assert!(temp.path().join("new/C").exists());
        let paths = undo(&result.undo).unwrap();
        assert!(paths.contains(&folder.join("c")));
        for name in ["a", "b", "c"] {
            assert_eq!(fs::read_to_string(folder.join(name)).unwrap(), name)
        }
        assert_eq!(fs::read_dir(folder).unwrap().count(), 3);
    }

    #[test]
    fn numbering_shift_frees_the_next_name_before_renaming_and_undoing() {
        let dir = tempfile::tempdir().unwrap();
        let path = |n| dir.path().join(format!("{n}.txt"));
        let changes = [1, 2, 3].map(|n| {
            fs::write(path(n), [n]).unwrap();
            change(&path(n), &format!("{}.txt", n + 1))
        });
        let result = apply(&changes);
        assert_eq!(result.failure, None);
        for n in 1..=3 {
            assert_eq!(fs::read(path(n + 1)).unwrap(), [n]);
        }
        undo(&result.undo).unwrap();
        for n in 1..=3 {
            assert_eq!(fs::read(path(n)).unwrap(), [n]);
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
    }

    #[test]
    fn failed_batch_restores_temporary_and_completed_moves() {
        let temp = tempfile::tempdir().unwrap();
        let a = temp.path().join("a");
        let b = temp.path().join("b");
        fs::write(&a, "A").unwrap();
        fs::write(&b, "B").unwrap();
        let changes = [change(&a, "b"), change(&b, "a")];
        let result = apply_with(&changes, |i| {
            if i == 1 {
                Err("injected".into())
            } else {
                Ok(())
            }
        });
        assert_eq!(result.failure.as_deref(), Some("injected"));
        assert!(result.undo.is_empty());
        assert_eq!(fs::read(a).unwrap(), b"A");
        assert_eq!(fs::read(b).unwrap(), b"B");
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 2);
    }

    #[test]
    fn no_overwrite_even_when_target_appears_after_check() {
        let temp = tempfile::tempdir().unwrap();
        let a = temp.path().join("a");
        let b = temp.path().join("b");
        fs::write(&a, "A").unwrap();
        let changes = [change(&a, "b")];
        let result = apply_with(&changes, |_| {
            fs::write(&b, "external").unwrap();
            Ok(())
        });
        assert!(result.failure.is_some());
        assert_eq!(fs::read(&a).unwrap(), b"A");
        assert_eq!(fs::read(&b).unwrap(), b"external");
        fs::remove_file(&b).unwrap();
        let result = apply(&changes);
        assert_eq!(result.failure, None);
        fs::write(&a, "external").unwrap();
        assert!(undo(&result.undo).is_err());
        assert_eq!(fs::read(&a).unwrap(), b"external");
        assert_eq!(fs::read(&b).unwrap(), b"A");
    }

    #[test]
    fn invalid_proposal_is_visible_but_never_executable() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("photo.jpg");
        fs::write(&path, b"original").unwrap();
        let items = [Source::new(FileEntry::from_path(path).unwrap())];
        let rules = Rules {
            prefix: "bad/".into(),
            ..Default::default()
        };
        let now = Local::now().naive_local();
        let preview = Preview::build(&items, &[true], &rules, now);
        assert_eq!(preview.rows[0].name, "bad/photo.jpg");
        assert_eq!(preview.errors, 1);
        assert!(preview.changes.is_empty());
        assert!(
            Preview::generate(&items, &[true], &rules, now, &HashMap::new(), || true).is_none()
        );
    }

    #[test]
    fn unchecked_and_duplicate_targets_are_conflicts() {
        let temp = tempfile::tempdir().unwrap();
        let items = ["a", "b", "c"].map(|name| {
            let p = temp.path().join(name);
            fs::write(&p, name).unwrap();
            Source::new(FileEntry::from_path(p).unwrap())
        });
        let mut rules = Rules {
            first: 1,
            prefix: "c".into(),
            ..Default::default()
        };
        let preview = Preview::build(
            &items,
            &[true, true, false],
            &rules,
            Local::now().naive_local(),
        );
        assert_eq!(preview.errors, 2);
        assert!(preview.rows[2].error.is_none());
        rules.prefix = "z".into();
        let preview = Preview::build(
            &items,
            &[true, true, true],
            &rules,
            Local::now().naive_local(),
        );
        assert_eq!(preview.errors, 3);
        rules.number = Placement::Suffix;
        rules.start = 1;
        rules.increment = 1;
        let preview = Preview::build(
            &items,
            &[true, false, true],
            &rules,
            Local::now().naive_local(),
        );
        assert_eq!(preview.errors, 0);
        assert_eq!(preview.rows[2].name, "z2");
        fs::rename(&items[0].entry.path, temp.path().join("moved")).unwrap();
        fs::write(&items[0].entry.path, "replacement").unwrap();
        assert!(apply(&preview.changes).failure.is_some());
        assert!(!temp.path().join("z2").exists());
    }
}
