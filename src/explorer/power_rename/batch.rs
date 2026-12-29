use super::super::{
    portable_devices as portable, remote_directory_cache::DirectoryMutation, remote_fs as remote,
    trash,
};
use super::{
    metadata::{Info, Source, inspect},
    progress::{Operation, Stage},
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

mod snapshots;
pub(super) use snapshots::Snapshots;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::explorer) struct Change {
    pub(in crate::explorer) path: PathBuf,
    old: String,
    new: String,
    identity: String,
}

pub(super) struct Preview {
    pub rows: std::sync::Arc<Vec<Row>>,
    pub order: Vec<usize>,
    pub feedback: Feedback,
    pub changes: Vec<Change>,
    pub errors: usize,
    pub has_empty_names: bool,
    pub extension_notice: Option<String>,
    pub suggestions: HashMap<usize, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ExtensionChange {
    Added,
    Replaced,
    Removed,
}

pub(super) fn extension_change(source: &Source, name: &str) -> Option<ExtensionChange> {
    let entry = &source.entry;
    if entry.is_directory_like()
        || super::super::rename::hidden_rename_suffix(entry, true).is_some()
    {
        return None;
    }
    let extension = |s: &str| s.rfind('.').filter(|&n| n > 0 && n + 1 < s.len());
    match (extension(&entry.name), extension(name)) {
        (Some(old), Some(new)) if !entry.name[old..].eq_ignore_ascii_case(&name[new..]) => {
            Some(ExtensionChange::Replaced)
        }
        (Some(_), None) => Some(ExtensionChange::Removed),
        (None, Some(_)) => Some(ExtensionChange::Added),
        _ => None,
    }
}

pub(super) fn validate_candidate(source: &Source, name: &str) -> Result<(), String> {
    let entry = &source.entry;
    if let Some(suffix) = super::super::rename::hidden_rename_suffix(entry, true)
        && !name.ends_with(&suffix)
    {
        return Err(format!("Keep the protected {suffix} extension."));
    }
    if name == entry.name {
        return Ok(());
    }
    validate(name)?;
    if cfg!(target_os = "linux")
        && !portable::is_portable_path(&entry.path)
        && !remote::is_remote(&entry.path)
        && name.len() > 255
    {
        return Err("The file name exceeds 255 bytes.".into());
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Row {
    pub generated: Option<String>,
    pub numbered_from: Option<String>,
    pub extension: Option<ExtensionChange>,
    pub conflict: bool,
    pub name: String,
    pub error: Option<String>,
}

// Cache one generation of deterministic, metadata-independent transformations.
// Rule order, which files participate, and manual edits affect match examples.
#[derive(Default)]
pub(super) struct TextCache {
    key: super::Form,
    overrides: std::sync::Arc<HashMap<usize, String>>,
    checked: Vec<bool>,
    order: Vec<usize>,
    names: Vec<Option<String>>,
    feedback: Option<Feedback>,
}

impl TextCache {
    pub fn for_rules(
        &mut self,
        form: &super::Form,
        overrides: &std::sync::Arc<HashMap<usize, String>>,
    ) -> &mut Self {
        let mut key = form.clone();
        for section in [4, 5, 6] {
            key.reset(section);
        }
        key.auto = Default::default();
        if key != self.key || self.overrides != *overrides {
            self.feedback = None;
            self.key = key;
            self.overrides = overrides.clone();
        }
        self
    }
}

pub(super) struct PreviewRun<'a> {
    pub snapshots: &'a mut Snapshots,
    pub text: Option<&'a mut TextCache>,
    pub progress: &'a dyn Fn(usize),
}

impl Preview {
    #[cfg(test)]
    pub fn build(items: &[Source], checked: &[bool], rules: &Rules, now: NaiveDateTime) -> Self {
        Self::generate(
            items,
            checked,
            rules,
            now,
            &HashMap::new(),
            &mut Snapshots::default(),
            || false,
        )
        .unwrap()
    }

    #[cfg(test)]
    pub fn generate(
        items: &[Source],
        checked: &[bool],
        rules: &Rules,
        now: NaiveDateTime,
        overrides: &HashMap<usize, String>,
        snapshots: &mut Snapshots,
        cancelled: impl Fn() -> bool,
    ) -> Option<Self> {
        Self::generate_cached(
            items,
            checked,
            rules,
            now,
            overrides,
            PreviewRun {
                snapshots,
                text: None,
                progress: &|_| {},
            },
            cancelled,
        )
    }

    pub fn generate_cached(
        items: &[Source],
        checked: &[bool],
        rules: &Rules,
        now: NaiveDateTime,
        overrides: &HashMap<usize, String>,
        run: PreviewRun<'_>,
        cancelled: impl Fn() -> bool,
    ) -> Option<Self> {
        let PreviewRun {
            snapshots,
            text: mut cache,
            progress,
        } = run;
        let mut feedback = Feedback::default();
        feedback.regex.warning = rules.regex.as_ref().and_then(|r| r.warning());
        // Preserve hidden positions for "Use preview order", independent of
        // filtering, inclusion and the reservation of numbering gaps.
        let order = rules.sequence.indices(items, now, &cancelled)?;
        if let Some(c) = cache.as_deref_mut() {
            if order != c.order || c.checked != checked {
                c.feedback = None;
                c.order.clone_from(&order);
                c.checked = checked.to_vec();
            }
            if let Some(previous) = c.feedback.take() {
                feedback = previous;
            } else {
                c.names.clear();
                c.names.resize(items.len(), None);
            }
        }
        let numbering = rules.number != Placement::Off;
        let only_duplicates = numbering && rules.sequence.duplicates;
        let mut duplicates = HashSet::new();
        let mut first = HashMap::new();
        let mut proposals = Vec::with_capacity(items.len());
        let mut processed = 0;
        for (pos, index) in order
            .iter()
            .copied()
            .filter(|&i| checked[i] || rules.sequence.gaps)
            .enumerate()
        {
            if cancelled() {
                return None;
            }
            let source = &items[index];
            let manual = overrides.get(&index);
            // Manual names bypass the rules, including their sample and match counts.
            let mut scratch = Feedback::default();
            let proposal = if checked[index] {
                rules.prepare(
                    &Tokens {
                        cancelled: &cancelled,
                        source,
                        now,
                        index: pos + 1,
                        utc: rules.utc,
                    },
                    if manual.is_some() {
                        &mut scratch
                    } else {
                        &mut feedback
                    },
                    cache.as_deref_mut().map(|c| &mut c.names[index]),
                )
            } else {
                Ok(None)
            };
            if only_duplicates && checked[index] && (manual.is_some() || proposal.is_ok()) {
                let name = match (manual, proposal.as_ref().ok().and_then(|v| v.as_ref())) {
                    (Some(name), _) => name.clone(),
                    (_, Some(p)) => p.assembled(rules),
                    _ => source.entry.name.clone(),
                };
                let parent = source.entry.path.parent()?;
                if let Some(other) = first.insert((parent, key(parent, &name)), index) {
                    duplicates.insert(other);
                    duplicates.insert(index);
                }
            }
            if checked[index] {
                processed += 1;
                progress(processed);
            }
            proposals.push((index, proposal, None));
        }
        if let Some(c) = cache {
            // A cancelled pass cannot publish partial match counts. Keep only
            // feedback from the cached stages, never metadata or counters.
            if proposals.iter().all(|(_, result, _)| result.is_ok())
                && c.names.iter().flatten().map(String::len).sum::<usize>() <= 8 * 1024 * 1024
            {
                c.feedback = Some(Feedback {
                    regex: feedback.regex.clone(),
                    literal: feedback.literal.clone(),
                    regex_empty: feedback.regex_empty,
                    case: feedback.case.clone(),
                    ..Default::default()
                });
            } else {
                c.names.clear();
            }
        }
        // Reserve before formatting so padding accounts for skips and restarts.
        let mut counter = Counter::default();
        if numbering {
            for (index, proposal, value) in &mut proposals {
                if cancelled() {
                    return None;
                }
                let i = *index;
                let source = &items[i];
                if !checked[i] {
                    // Explicit gaps do not require a matching rule, date or extension.
                    let _ = counter.reserve(rules, source, &source.entry.name, now);
                } else if !only_duplicates || duplicates.contains(&i) {
                    if overrides.contains_key(&i) {
                        *value = Some(counter.reserve(rules, source, &source.entry.name, now));
                    } else if let Ok(Some(p)) = proposal {
                        *value = Some(counter.reserve(rules, source, &p.name, now));
                    }
                }
            }
        }
        let width = if rules.sequence.auto_pad {
            counter.width
        } else {
            rules.pad
        };
        let mut rows: Vec<_> = items
            .iter()
            .map(|s| Row {
                name: s.entry.name.clone(),
                ..Default::default()
            })
            .collect();
        let mut changes = Vec::new();
        let mut has_empty_names = false;
        let mut indices = Vec::new();
        for (index, proposal, value) in proposals {
            if cancelled() {
                return None;
            }
            let source = &items[index];
            let entry = &source.entry;
            let row = &mut rows[index];
            if checked[index] {
                let result = (|| -> Result<(), String> {
                    let generated = || -> Result<String, String> {
                        let Some(proposal) = proposal? else {
                            return Ok(entry.name.clone());
                        };
                        let number = value
                            .transpose()?
                            .map(|n| rules.sequence.style.format(n, width))
                            .transpose()?;
                        if !overrides.contains_key(&index)
                            && feedback.numbers.len() < 5
                            && let Some(n) = &number
                        {
                            feedback.numbers.push(n.clone());
                        }
                        Ok(proposal.finish(rules, number.as_deref()))
                    };
                    if let Some(name) = overrides.get(&index) {
                        row.generated = generated().ok();
                        row.name.clone_from(name);
                        validate_candidate(source, name)?;
                    } else {
                        row.name = generated()?;
                    }
                    if row.name.is_empty() {
                        // Leave the row editable, but never plan a move to an empty path.
                        has_empty_names = true;
                    } else if row.name != entry.name {
                        // Keep invalid proposals visible in After, but never
                        // include them in the executable set of changes.
                        if !overrides.contains_key(&index) {
                            validate_candidate(source, &row.name)?;
                        }
                        // Only a valid, changed row needs a filesystem identity. Merely
                        // opening the dialog must not stat an entire SFTP selection.
                        let info = source.info()?;
                        indices.push(index);
                        changes.push(Change {
                            path: entry.path.clone(),
                            old: entry.name.clone(),
                            new: row.name.clone(),
                            identity: info.identity.clone(),
                        });
                    }
                    Ok(())
                })();
                row.error = result.err();
            }
        }
        // Resolve only the rows explicitly requested. Give unselected rows
        // and manual proposals priority for the unsuffixed name.
        let priority = |i: usize| {
            let row = indices[i];
            (rules.auto.contains(&row), !overrides.contains_key(&row))
        };
        let mut plan = plan_changes(&changes, snapshots, &cancelled, Some(&priority))?;
        let mut adjusted = false;
        for (&i, candidate) in &plan.suggestions {
            let index = indices[i];
            if !rules.auto.contains(&index) {
                continue;
            }
            let row = &mut rows[index];
            row.numbered_from = Some(std::mem::replace(&mut row.name, candidate.clone()));
            changes[i].new.clone_from(candidate);
            adjusted = true;
        }
        if adjusted {
            plan = plan_changes(&changes, snapshots, &cancelled, Some(&priority))?;
        }
        let suggestions = plan
            .suggestions
            .into_iter()
            .map(|(i, name)| (indices[i], name))
            .collect();
        for i in plan.conflicts {
            rows[indices[i]].conflict = true;
        }
        for (i, error) in plan.errors {
            rows[indices[i]].error = Some(error);
        }
        let mut counts = [0usize; 3];
        for index in indices {
            let row = &mut rows[index];
            if row.error.is_none()
                && let Some(change) = extension_change(&items[index], &row.name)
            {
                counts[change as usize] += 1;
                row.extension = Some(change);
            }
        }
        let extension_notice = counts.iter().any(|&n| n > 0).then(|| {
            let labels = counts
                .into_iter()
                .zip(["added", "changed", "removed"])
                .filter_map(|(n, label)| (n > 0).then(|| format!("{n} {label}")))
                .collect::<Vec<_>>();
            format!("Extensions · {}", labels.join(", "))
        });
        let errors = rows.iter().filter(|r| r.error.is_some()).count();
        Some(Self {
            rows: std::sync::Arc::new(rows),
            order,
            feedback,
            changes,
            errors,
            has_empty_names,
            extension_notice,
            suggestions,
        })
    }
}

pub(super) fn display(path: &Path) -> String {
    remote::display_address(path)
        .or_else(|| portable::display_address(path))
        .unwrap_or_else(|| path.display().to_string())
}

fn folds_names(parent: &Path) -> bool {
    portable::is_portable_path(parent)
        || (cfg!(any(windows, target_os = "macos")) && !remote::is_remote(parent))
}

fn key(parent: &Path, name: &str) -> String {
    if folds_names(parent) {
        name.nfc().collect::<String>().to_lowercase()
    } else {
        name.to_owned()
    }
}

// A single, read-only directory snapshot serves all keystrokes in the
// editor. A conflicting proposal can be saved to build a swap in steps,
// but only the freshly checked batch can be submitted.
pub(super) struct EditCheck {
    parent: PathBuf,
    names: std::sync::Arc<snapshots::Listing>,
    targets: HashMap<String, String>,
    vacated: HashMap<String, usize>,
}

impl EditCheck {
    pub fn load(
        item: &Source,
        others: &[Change],
        snapshots: &mut Snapshots,
    ) -> Result<Self, String> {
        let parent = item
            .entry
            .path
            .parent()
            .ok_or("Missing parent folder.")?
            .to_owned();
        let names = snapshots.get(&parent, &|| false)?;
        let mut targets = HashMap::new();
        let mut vacated = HashMap::new();
        for change in others {
            if change.path != item.entry.path && change.path.parent() == Some(&parent) {
                targets.insert(key(&parent, &change.new), change.old.clone());
                if names.exact.contains(&change.old) {
                    *vacated.entry(key(&parent, &change.old)).or_default() += 1;
                }
            }
        }
        if names.exact.contains(&item.entry.name) {
            *vacated.entry(key(&parent, &item.entry.name)).or_default() += 1;
        }
        Ok(Self {
            parent,
            names,
            targets,
            vacated,
        })
    }

    pub fn conflict(&self, name: &str) -> Option<String> {
        let target = key(&self.parent, name);
        if let Some(other) = self.targets.get(&target) {
            Some(format!(
                "“{other}” also proposes this name. Resolve the conflict before renaming."
            ))
        } else if self.names.count(&target) > self.vacated.get(&target).copied().unwrap_or_default()
        {
            Some(
                "This name already exists in this folder. Resolve the conflict before renaming."
                    .into(),
            )
        } else {
            None
        }
    }
}

struct Plan {
    groups: Vec<Vec<usize>>,
    stage: HashSet<usize>,
    errors: HashMap<usize, String>,
    conflicts: HashSet<usize>,
    suggestions: HashMap<usize, String>,
}

// Compare actual sibling names, including unchecked and hidden entries. MTP
// paths include a handle and SFTP paths are encoded, so joining names is wrong.
fn siblings(parent: &Path, cancelled: &impl Fn() -> bool) -> Result<Vec<String>, String> {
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
        if cancelled() {
            return Err("Cancelled".into());
        }
        if let Ok(name) = item.map_err(|e| e.to_string())?.file_name().into_string() {
            result.push(name)
        }
    }
    Ok(result)
}

fn check(
    changes: &[Change],
    snapshots: &mut Snapshots,
    cancelled: impl Fn() -> bool,
) -> Option<Plan> {
    plan_changes(changes, snapshots, &cancelled, None)
}

type Priority<'a> = &'a dyn Fn(usize) -> (bool, bool);
fn plan_changes(
    changes: &[Change],
    snapshots: &mut Snapshots,
    cancelled: &impl Fn() -> bool,
    priority: Option<Priority<'_>>,
) -> Option<Plan> {
    let mut parents: HashMap<&Path, Vec<usize>> = HashMap::new();
    for (i, c) in changes.iter().enumerate() {
        if cancelled() {
            return None;
        }
        parents.entry(c.path.parent().unwrap()).or_default().push(i);
    }
    let mut plan = Plan {
        groups: Vec::new(),
        stage: HashSet::new(),
        errors: HashMap::new(),
        conflicts: HashSet::new(),
        suggestions: HashMap::new(),
    };
    for (parent, group) in parents {
        if cancelled() {
            return None;
        }
        let names = match snapshots.get(parent, cancelled) {
            Ok(names) => names,
            Err(_) if cancelled() => return None,
            Err(error) => {
                for i in group {
                    plan.errors.insert(i, error.clone());
                }
                continue;
            }
        };
        let mut vacated = HashMap::new();
        for &i in &group {
            let original = &changes[i].old;
            if names.exact.contains(original) {
                let count = vacated.entry(key(parent, original)).or_insert((i, 0usize));
                count.1 += 1;
            }
        }
        let occupied = |target: &str| names.count(target) > vacated.get(target).map_or(0, |v| v.1);
        let mut outputs = HashMap::new();
        for &i in &group {
            if cancelled() {
                return None;
            }
            let c = &changes[i];
            let target = key(parent, &c.new);
            if !names.exact.contains(&c.old) {
                plan.errors
                    .insert(i, "Source is missing. Reopen the selection.".into());
            } else if occupied(&target) {
                plan.conflicts.insert(i);
                plan.errors
                    .insert(i, format!("“{}” already exists in this folder.", c.new));
            } else if let Some(&(holder, _)) = vacated.get(&target) {
                // In a → b, b → c it is b that must move out of the way
                // before a can take its name, regardless of display order.
                plan.stage.insert(holder);
            } else if c.old.to_lowercase() == c.new.to_lowercase() {
                plan.stage.insert(i);
            }
            if let Some(other) = outputs.insert(target, i) {
                for (row, peer) in [(i, other), (other, i)] {
                    if names.exact.contains(&changes[row].old) {
                        plan.conflicts.insert(row);
                        let existing = if occupied(&key(parent, &c.new)) {
                            " It also already exists in this folder."
                        } else {
                            ""
                        };
                        plan.errors.insert(
                            row,
                            format!(
                                "“{}” and “{}” both become “{}”.{existing}",
                                changes[row].old, changes[peer].old, changes[row].new
                            ),
                        );
                    }
                }
            }
        }
        // Reserve original names and all proposals. Keep the first instance
        // of a duplicate when possible. Suggestions are never applied implicitly.
        if let Some(priority) = priority
            && group.iter().any(|i| plan.conflicts.contains(i))
        {
            let mut reserved: HashSet<_> = outputs.into_keys().collect();
            let mut order: Vec<_> = group
                .iter()
                .copied()
                .filter(|i| plan.conflicts.contains(i))
                .collect();
            // Reserve the bare name for an unaffected or manually edited row.
            order.sort_by_key(|&i| priority(i));
            let mut claimed = HashSet::new();
            order.retain(|&i| {
                let target = key(parent, &changes[i].new);
                occupied(&target) || !claimed.insert(target)
            });
            // Hidden conflicts must not consume suffixes when numbering shown items.
            order.sort_by_key(|&i| !priority(i).0);
            let mut next = HashMap::new();
            for i in order {
                let name = &changes[i].new;
                let number = next.entry(key(parent, name)).or_insert(2usize);
                if cancelled() {
                    return None;
                }
                let (base, ext) = match name.rfind('.') {
                    Some(dot) if dot > 0 || changes[i].old.ends_with(name) => name.split_at(dot),
                    _ => (name.as_str(), ""),
                };
                loop {
                    let candidate = if base.is_empty() {
                        format!("({number}){ext}")
                    } else {
                        format!("{base} ({number}){ext}")
                    };
                    *number += 1;
                    if cancelled() {
                        return None;
                    }
                    if validate(&candidate).is_err()
                        || (cfg!(target_os = "linux")
                            && !portable::is_portable_path(parent)
                            && !remote::is_remote(parent)
                            && candidate.len() > 255)
                    {
                        break;
                    }
                    let candidate_key = key(parent, &candidate);
                    if names.count(&candidate_key) == 0 && reserved.insert(candidate_key) {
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

    fn finish(
        mut self,
        mut failure: Option<String>,
        operation: &Operation,
        changes: &[Change],
    ) -> Outcome {
        let mut touched = HashSet::new();
        let attempts = self.moves.len();
        if let Some(message) = &mut failure {
            let total = attempts;
            for (done, (i, previous)) in self.moves.into_iter().rev().enumerate() {
                operation.update(Stage::Restoring, done, total, &changes[i].old);
                touched.insert(i);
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
            if total > 0 {
                operation.update(Stage::Restoring, total, total, "");
            }
        }
        let restored = self
            .current
            .iter()
            .enumerate()
            .filter_map(|(i, c)| (c.old == c.new && touched.contains(&i)).then_some(i))
            .collect();
        Outcome {
            undo: self.current,
            remaining: None,
            rollback_steps: if failure.is_some() { attempts } else { 0 },
            failure,
            restored,
            cancelled: operation.cancelled(),
        }
    }
}

pub(super) struct Outcome {
    pub undo: Vec<Change>,
    pub failure: Option<String>,
    remaining: Option<Vec<Change>>,
    rollback_steps: usize,
    restored: Vec<usize>,
    pub cancelled: bool,
}

#[derive(Clone)]
pub(super) struct Report {
    pub summary: String,
    pub message: String,
    pub details: std::sync::Arc<[String]>,
    pub cancelled: bool,
}

impl Outcome {
    // Called on the worker after rebasing paths for any moved ancestors.
    pub fn report(&self, changes: &[Change]) -> Option<Report> {
        use std::fmt::Write;
        let failure = self.failure.as_ref()?;
        let restored = self.restored.len();
        let untouched = changes.len() - restored - self.undo.len();
        let state = if self.cancelled {
            "Rename cancelled"
        } else {
            "Rename failed"
        };
        let summary = if !self.undo.is_empty() {
            format!(
                "{state} · {restored} restored · {} unresolved",
                self.undo.len()
            )
        } else if restored > 0 {
            format!("{state} · All {restored} moved items restored")
        } else {
            format!("{state} · No moves recorded")
        };
        let mut details =
            format!("{summary}\n{untouched} items without a recorded move\n{failure}\n");
        if self.rollback_steps > 0 {
            let _ = writeln!(
                details,
                "{} reverse moves attempted for {} items, including temporary renames.",
                self.rollback_steps,
                restored + self.undo.len()
            );
        }
        if !self.undo.is_empty() {
            let _ = writeln!(
                details,
                "Inspect unresolved paths before using Undo in Explorer to restore the remaining items."
            );
        }
        for c in &self.undo {
            let _ = writeln!(
                details,
                "Unresolved · {} → original name {}",
                display(&c.path),
                c.new
            );
        }
        for &i in &self.restored {
            let _ = writeln!(details, "Restored · {}", display(&changes[i].path));
        }
        Some(Report {
            summary,
            message: failure.lines().next().unwrap_or_default().to_owned(),
            details: details.lines().map(str::to_owned).collect(),
            cancelled: self.cancelled,
        })
    }
}

pub(super) fn apply(changes: &[Change]) -> Outcome {
    apply_monitored(changes, &Operation::new(changes.len()), |_| Ok(()))
}

pub(super) fn apply_monitored(
    changes: &[Change],
    operation: &Operation,
    before: impl Fn(usize) -> Result<(), String>,
) -> Outcome {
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
        // No preview listing or cached metadata may authorize a write.
        operation.checkpoint()?;
        let plan = check(changes, &mut Snapshots::default(), || operation.cancelled())
            .ok_or("Rename cancelled.")?;
        operation.checkpoint()?;
        if let Some((&i, error)) = plan.errors.iter().min_by_key(|(i, _)| *i) {
            return Err(format!("{}: {error}", display(&changes[i].path)));
        }
        for (i, c) in changes.iter().enumerate() {
            operation.update(Stage::Checking, i, changes.len(), &c.old);
            operation.checkpoint()?;
            c.verify()
                .map_err(|e| format!("{}: {e}", display(&c.path)))?;
        }
        let mut done = 0;
        let mut prepared = 0;
        for group in plan.groups {
            for &i in &group {
                if plan.stage.contains(&i) {
                    static NEXT: AtomicU64 = AtomicU64::new(0);
                    let temp = format!(
                        ".explorer-rename-{}-{}",
                        std::process::id(),
                        NEXT.fetch_add(1, Ordering::Relaxed)
                    );
                    operation.update(
                        Stage::Preparing,
                        prepared,
                        plan.stage.len(),
                        &changes[i].old,
                    );
                    operation.checkpoint()?;
                    journal.step(i, &temp)?;
                    prepared += 1;
                }
            }
            for i in group {
                operation.update(Stage::Renaming, done, changes.len(), &changes[i].old);
                operation.checkpoint()?;
                before(i)?;
                operation.checkpoint()?;
                journal.step(i, &changes[i].new)?;
                done += 1;
            }
        }
        operation.complete()
    })();
    let mut result = journal.finish(result.err(), operation, changes);
    // Child moves were performed under the original parent. Rebase their
    // undo paths on the final names, including any selected ancestors.
    let mut moved = HashMap::new();
    for (original, current) in changes.iter().zip(&result.undo) {
        moved.insert(original.path.as_path(), current.path.clone());
    }
    for c in &mut result.undo {
        let mut path = c.path.clone();
        for parent in c.path.ancestors().skip(1) {
            if let Some(renamed) = moved.get(parent) {
                path = renamed.join(path.strip_prefix(parent).unwrap());
            }
        }
        c.path = path;
    }
    // An interrupted Undo can itself fail to roll back. Retry from the
    // journal's actual paths, even for staged files and moved descendants.
    if result.failure.is_some() && result.undo.iter().any(|c| c.old != c.new) {
        result.remaining = Some(
            result
                .undo
                .iter()
                .zip(changes)
                .filter(|(current, target)| current.old != target.new)
                .map(|(current, target)| Change {
                    new: target.new.clone(),
                    ..current.clone()
                })
                .collect(),
        );
    }
    result.undo.retain(|c| c.old != c.new);
    let _invalidate = DirectoryMutation::new(result.undo.iter().map(|c| c.path.clone()));
    result
}

pub(in crate::explorer) fn undo(changes: &mut Vec<Change>) -> Result<Vec<PathBuf>, String> {
    let result = apply(changes);
    finish_undo(changes, result)
}

fn finish_undo(changes: &mut Vec<Change>, result: Outcome) -> Result<Vec<PathBuf>, String> {
    if let Some(error) = result.failure {
        if let Some(remaining) = result.remaining {
            *changes = remaining;
            if changes.is_empty() {
                return Ok(result.undo.into_iter().map(|c| c.path).collect());
            }
            return Err(format!(
                "Undo partially completed. {} remaining. Retry Undo after resolving the error.\n{error}",
                changes.len()
            ));
        }
        if !result.restored.is_empty() {
            return Err(format!(
                "Undo failed. All {} moved items were restored.\n{error}",
                result.restored.len()
            ));
        }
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
        let mut result = apply(&changes);
        assert_eq!(result.failure, None);
        assert_eq!(result.undo.len(), 4);
        assert_eq!(fs::read(temp.path().join("new/b")).unwrap(), b"a");
        assert_eq!(fs::read(temp.path().join("new/a")).unwrap(), b"b");
        assert!(temp.path().join("new/C").exists());
        let paths = undo(&mut result.undo).unwrap();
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
        let mut result = apply(&changes);
        assert_eq!(result.failure, None);
        for n in 1..=3 {
            assert_eq!(fs::read(path(n + 1)).unwrap(), [n]);
        }
        undo(&mut result.undo).unwrap();
        for n in 1..=3 {
            assert_eq!(fs::read(path(n)).unwrap(), [n]);
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
    }

    #[cfg(windows)]
    #[test]
    fn undo_tracks_the_file_when_a_reused_name_inherits_creation_time() {
        use std::{os::windows::fs::FileTimesExt, time::UNIX_EPOCH};

        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        fs::write(&a, "A").unwrap();
        fs::write(&b, "B").unwrap();
        let set_created = |path: &Path, time| {
            fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_times(fs::FileTimes::new().set_created(time))
                .unwrap();
        };
        set_created(&b, UNIX_EPOCH);
        let changes = [change(&a, "b"), change(&b, "c")];
        let mut result = apply(&changes);
        assert_eq!(result.failure, None);
        // Simulate NTFS tunneling even when the local tunnel cache is disabled.
        set_created(&b, UNIX_EPOCH);
        // The original b has the same timestamp but a different file ID.
        assert!(changes[1].verify().is_err());
        undo(&mut result.undo).unwrap();
        assert_eq!(fs::read(a).unwrap(), b"A");
        assert_eq!(fs::read(b).unwrap(), b"B");
    }

    #[test]
    fn failed_batch_restores_temporary_and_completed_moves() {
        let temp = tempfile::tempdir().unwrap();
        let a = temp.path().join("a");
        let b = temp.path().join("b");
        fs::write(&a, "A").unwrap();
        fs::write(&b, "B").unwrap();
        let changes = [change(&a, "b"), change(&b, "a")];
        let result = apply_monitored(&changes, &Operation::new(changes.len()), |i| {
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
    fn cancel_during_swap_restores_staged_and_finished_names() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        fs::write(&a, "first").unwrap();
        fs::write(&b, "second").unwrap();
        let changes = [change(&a, "b.txt"), change(&b, "a.txt")];
        let operation = Operation::new(2);
        let result = apply_monitored(&changes, &operation, |i| {
            let progress = operation.snapshot();
            assert_eq!(progress.stage, Stage::Renaming);
            assert_eq!(progress.done, i);
            assert_eq!(progress.name, changes[i].old);
            if i == 1 {
                operation.cancel();
            }
            Ok(())
        });
        assert_eq!(operation.snapshot().stage, Stage::Restoring);
        assert_eq!(operation.snapshot().done, 3);
        assert_eq!(result.rollback_steps, 3);
        assert!(result.cancelled && result.undo.is_empty());
        let report = result.report(&changes).unwrap();
        assert!(report.summary.contains("2 moved items restored"));
        assert_eq!(
            report
                .details
                .iter()
                .filter(|line| line.starts_with("Restored"))
                .count(),
            2
        );
        assert_eq!(fs::read(a).unwrap(), b"first");
        assert_eq!(fs::read(b).unwrap(), b"second");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn failed_rollback_reports_remaining_paths_and_preserves_undo() {
        let dir = tempfile::tempdir().unwrap();
        let changes = ["a", "b", "c"].map(|name| {
            let path = dir.path().join(name);
            fs::write(&path, name).unwrap();
            change(&path, &format!("new-{name}"))
        });
        let op = Operation::new(3);
        let mut outcome = apply_monitored(&changes, &op, |i| {
            if i == 2 {
                fs::write(dir.path().join("a"), "external").unwrap();
                return Err("Injected failure".into());
            }
            Ok(())
        });
        let report = outcome.report(&changes).unwrap();
        assert_eq!(report.summary, "Rename failed · 1 restored · 1 unresolved");
        assert!(
            report
                .details
                .iter()
                .any(|line| line.starts_with("Unresolved") && line.contains("new-a"))
        );
        assert_eq!(outcome.undo.len(), 1);
        assert_eq!(fs::read(dir.path().join("a")).unwrap(), b"external");
        assert_eq!(fs::read(dir.path().join("b")).unwrap(), b"b");
        assert_eq!(fs::read(dir.path().join("new-a")).unwrap(), b"a");
        fs::remove_file(dir.path().join("a")).unwrap();
        undo(&mut outcome.undo).unwrap();
        assert_eq!(fs::read(dir.path().join("a")).unwrap(), b"a");
    }

    #[test]
    fn interrupted_undo_retries_only_moves_still_needed() {
        let dir = tempfile::tempdir().unwrap();
        let changes = ["a", "b", "c"].map(|name| {
            let path = dir.path().join(name);
            fs::write(&path, name).unwrap();
            change(&path, &format!("new-{name}"))
        });
        let mut pending = apply(&changes).undo;
        let blocker = dir.path().join("new-a");
        let outcome = apply_monitored(&pending, &Operation::new(3), |i| {
            if i == 2 {
                fs::write(&blocker, "external").unwrap();
                return Err("Injected failure".into());
            }
            Ok(())
        });
        assert!(finish_undo(&mut pending, outcome).is_err());
        assert_eq!(pending.len(), 2);
        assert_eq!(undo(&mut pending).unwrap().len(), 2);
        for name in ["a", "b", "c"] {
            assert_eq!(fs::read_to_string(dir.path().join(name)).unwrap(), name);
        }
        assert_eq!(fs::read(blocker).unwrap(), b"external");
    }

    #[test]
    fn preview_reuses_listings_and_apply_always_rechecks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a");
        fs::write(&path, "original").unwrap();
        let changes = [change(&path, "b")];
        let mut snapshots = Snapshots::default();
        let old = snapshots.get(dir.path(), &|| false).unwrap();
        assert!(
            check(&changes, &mut snapshots, || false)
                .unwrap()
                .errors
                .is_empty()
        );
        let cached = snapshots.get(dir.path(), &|| false).unwrap();
        assert!(std::sync::Arc::ptr_eq(&old, &cached));
        fs::write(dir.path().join("b"), "other").unwrap();
        assert!(apply(&changes).failure.unwrap().contains("already exists"));
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert_eq!(fs::read(dir.path().join("b")).unwrap(), b"other");
    }

    #[test]
    fn large_preview_skips_unchanged_metadata_and_obeys_cancellation() {
        use std::cell::Cell;
        const N: usize = 10_000;
        // These virtual names do not exist. A stat on every row would fail.
        let items: Vec<_> = (0..N)
            .map(|i| {
                Source::new(FileEntry::test(
                    &format!("virtual-name-{i}.txt"),
                    false,
                    None,
                    None,
                ))
            })
            .collect();
        let checked = vec![true; N];
        let now = Local::now().naive_local();
        let preview = Preview::build(&items, &checked, &Rules::default(), now);
        assert_eq!(preview.errors, 0);
        assert!(preview.changes.is_empty());
        assert_eq!(preview.rows[N - 1].name, "virtual-name-9999.txt");
        let calls = Cell::new(0);
        assert!(
            Preview::generate(
                &items,
                &checked,
                &Rules::default(),
                now,
                &HashMap::new(),
                &mut Snapshots::default(),
                || {
                    calls.set(calls.get() + 1);
                    calls.get() >= 15
                }
            )
            .is_none()
        );
        assert_eq!(calls.get(), 15);
    }

    #[test]
    fn large_numbered_batch_reuses_snapshots_and_cancels_midway() {
        const N: usize = 1_000;
        let dir = tempfile::tempdir().unwrap();
        let items = (0..N)
            .map(|i| {
                let p = dir.path().join(format!("item-{i}.txt"));
                fs::write(&p, i.to_string()).unwrap();
                Source::new(FileEntry::from_path(p).unwrap())
            })
            .collect::<Vec<_>>();
        let mut snapshots = Snapshots::default();
        let mut rules = Rules {
            first: usize::MAX,
            number: Placement::Suffix,
            start: 1,
            increment: 1,
            pad: 4,
            ..Default::default()
        };
        let mut changes = Vec::new();
        for prefix in ["T", "Te", "Test"] {
            rules.prefix = prefix.into();
            let p = Preview::generate(
                &items,
                &vec![true; N],
                &rules,
                Local::now().naive_local(),
                &HashMap::new(),
                &mut snapshots,
                || false,
            )
            .unwrap();
            assert_eq!(p.errors, 0);
            assert_eq!(p.changes.len(), N);
            assert_eq!(p.rows[N - 1].name, format!("{prefix}1000.txt"));
            changes = p.changes;
        }
        let op = Operation::new(N);
        let result = apply_monitored(&changes, &op, |i| {
            if i == N / 2 {
                op.cancel();
            }
            Ok(())
        });
        assert!(result.cancelled && result.undo.is_empty());
        assert_eq!(result.restored.len(), N / 2);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), N);
        for (i, item) in items.iter().enumerate() {
            assert_eq!(fs::read_to_string(&item.entry.path).unwrap(), i.to_string());
        }
    }

    #[test]
    fn no_overwrite_even_when_target_appears_after_check() {
        let temp = tempfile::tempdir().unwrap();
        let a = temp.path().join("a");
        let b = temp.path().join("b");
        fs::write(&a, "A").unwrap();
        let changes = [change(&a, "b")];
        let result = apply_monitored(&changes, &Operation::new(changes.len()), |_| {
            fs::write(&b, "external").unwrap();
            Ok(())
        });
        assert!(result.failure.is_some());
        assert_eq!(fs::read(&a).unwrap(), b"A");
        assert_eq!(fs::read(&b).unwrap(), b"external");
        fs::remove_file(&b).unwrap();
        let mut result = apply(&changes);
        assert_eq!(result.failure, None);
        fs::write(&a, "external").unwrap();
        assert!(undo(&mut result.undo).is_err());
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
            Preview::generate(
                &items,
                &[true],
                &rules,
                now,
                &HashMap::new(),
                &mut Snapshots::default(),
                || true
            )
            .is_none()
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
