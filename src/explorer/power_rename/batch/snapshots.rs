use super::*;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

// Dialog-local only. Execution and undo always start with an empty cache.
// Keep *all* children including hidden ones. Explorer's visible listing can
// omit names that would make a proposed rename unsafe.
const MAX_NAMES: usize = 200_000;
const MAX_FOLDERS: usize = 128;
const MAX_AGE: Duration = Duration::from_secs(15);

#[derive(Default)]
pub(in crate::explorer::power_rename) struct Snapshots {
    listings: HashMap<PathBuf, (u64, Arc<Listing>)>,
    clock: u64,
    names: usize,
}

pub(super) struct Listing {
    pub exact: HashSet<String>,
    // Multiple physical siblings can share a case/normalization key.
    folded: Option<HashMap<String, usize>>,
    loaded: Instant,
    modified: Option<SystemTime>,
}

impl Listing {
    pub fn count(&self, key: &str) -> usize {
        match &self.folded {
            Some(counts) => counts.get(key).copied().unwrap_or_default(),
            None => usize::from(self.exact.contains(key)),
        }
    }
}

impl Snapshots {
    pub(super) fn get(
        &mut self,
        parent: &Path,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Arc<Listing>, String> {
        let provider = remote::is_remote(parent) || portable::is_portable_path(parent);
        let modified = if provider {
            None
        } else {
            fs::metadata(parent).and_then(|m| m.modified()).ok()
        };
        self.clock += 1;
        if let Some((used, previous)) = self.listings.get_mut(parent)
            && previous.loaded.elapsed() < MAX_AGE
            && previous.modified == modified
        {
            *used = self.clock;
            return Ok(previous.clone());
        }
        if let Some((_, old)) = self.listings.remove(parent) {
            self.names -= old.exact.len();
        }
        let names = siblings(parent, cancelled)?;
        let mut exact = HashSet::with_capacity(names.len());
        let mut folded = folds_names(parent).then(|| HashMap::with_capacity(names.len()));
        for name in names {
            if cancelled() {
                return Err("Cancelled".into());
            }
            if let Some(counts) = &mut folded {
                *counts.entry(key(parent, &name)).or_default() += 1;
            }
            exact.insert(name);
        }
        let listing = Arc::new(Listing {
            exact,
            folded,
            modified,
            loaded: Instant::now(),
        });
        if listing.exact.len() <= MAX_NAMES {
            // At most 128 entries. Scan only on eviction, never on a cache hit.
            while self.names + listing.exact.len() > MAX_NAMES || self.listings.len() >= MAX_FOLDERS
            {
                let victim = self
                    .listings
                    .iter()
                    .min_by_key(|(_, (used, _))| *used)
                    .unwrap()
                    .0
                    .clone();
                self.names -= self.listings.remove(&victim).unwrap().1.exact.len();
            }
            self.names += listing.exact.len();
            self.listings
                .insert(parent.to_owned(), (self.clock, listing.clone()));
        }
        Ok(listing)
    }
}

#[test]
fn evicts_only_the_coldest_folder_and_honors_expiry() {
    let root = tempfile::tempdir().unwrap();
    let paths: Vec<_> = (0..=MAX_FOLDERS)
        .map(|i| root.path().join(i.to_string()))
        .collect();
    let mut cache = Snapshots::default();
    for path in &paths {
        fs::create_dir(path).unwrap();
        fs::write(path.join("file"), []).unwrap();
    }
    for path in &paths[..MAX_FOLDERS] {
        cache.get(path, &|| false).unwrap();
    }
    let hot = cache.get(&paths[0], &|| false).unwrap();
    cache.get(&paths[MAX_FOLDERS], &|| false).unwrap();
    assert_eq!(cache.names, MAX_FOLDERS);
    assert!(!cache.listings.contains_key(&paths[1]));
    assert!(Arc::ptr_eq(&hot, &cache.get(&paths[0], &|| false).unwrap()));
    drop(hot);
    let entry = &mut cache.listings.get_mut(&paths[0]).unwrap().1;
    Arc::get_mut(entry).unwrap().loaded -= MAX_AGE;
    let stale = entry.clone();
    assert!(!Arc::ptr_eq(
        &stale,
        &cache.get(&paths[0], &|| false).unwrap()
    ));
}
