use super::*;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

// Dialog-local only. Execution and undo always start with an empty cache.
// Keep *all* children including hidden ones. Explorer's visible listing can
// omit names that would make a proposed rename unsafe.
const MAX_NAMES: usize = 100_000;
const MAX_FOLDERS: usize = 128;
const MAX_AGE: Duration = Duration::from_secs(15);

#[derive(Default)]
pub(in crate::explorer::power_rename) struct Snapshots {
    listings: HashMap<PathBuf, Arc<Listing>>,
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
        if let Some(previous) = self.listings.get(parent)
            && previous.loaded.elapsed() < MAX_AGE
            && previous.modified == modified
        {
            return Ok(previous.clone());
        }
        if let Some(old) = self.listings.remove(parent) {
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
            if self.names + listing.exact.len() > MAX_NAMES || self.listings.len() >= MAX_FOLDERS {
                self.listings.clear();
                self.names = 0;
            }
            self.names += listing.exact.len();
            self.listings.insert(parent.to_owned(), listing.clone());
        }
        Ok(listing)
    }
}
