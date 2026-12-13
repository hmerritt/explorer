use super::*;
use std::ffi::OsStr;

pub struct IndexFixture {
    _temp: tempfile::TempDir,
    source: Source,
}

impl IndexFixture {
    pub fn new(count: usize) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("fixture");
        fs::create_dir(&root).unwrap();
        let cache = temp.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let record = prepare(
            &cache,
            &Registry::default(),
            root.clone(),
            Exclusions::default(),
        )
        .unwrap();
        let database = record.path(&cache);
        let mut conn = db::create(&database).unwrap();
        let mut counter = db::Counter::default();
        let mut tx = conn.transaction().unwrap();
        let mut dense = 0;
        let mut sparse = 0;
        for i in 0..count {
            let (prefix, create) = if i % 1000 == 1 {
                sparse += 1;
                ("qxzsparse", sparse <= PAGE)
            } else if i % 10 == 0 {
                dense += 1;
                ("jvkdense", dense <= PAGE)
            } else {
                ("document", false)
            };
            let name = format!("{prefix}-{i:08}.dat");
            // Only the first page needs physical files. Later hits stay IDs.
            if create {
                fs::write(root.join(&name), []).unwrap()
            }
            counter.insert(&tx, 0, OsStr::new(&name), 0).unwrap();
            if i % 4096 == 4095 {
                tx.commit().unwrap();
                tx = conn.transaction().unwrap()
            }
        }
        counter.save(&tx).unwrap();
        tx.execute("UPDATE state SET base=seq", []).unwrap();
        tx.commit().unwrap();
        Self {
            _temp: temp,
            source: Source {
                sink: None,
                database,
                record,
                root,
                visibility: true.into(),
                stale: false,
                filtered: false,
            },
        }
    }

    pub fn bytes(&self) -> u64 {
        fs::metadata(&self.source.database).unwrap().len()
    }

    pub fn search(&self, q: &str) -> (Duration, usize) {
        let start = Instant::now();
        let mut first = Duration::ZERO;
        let ids = self
            .source
            .search(q, Arc::default(), |_| first = start.elapsed())
            .unwrap();
        (first, ids.len())
    }
}

#[test]
#[ignore = "builds a synthetic index for local profiling"]
fn measure_index() {
    let count = std::env::var("EXPLORER_INDEX_BENCH_COUNT").map_or(100_000, |v| v.parse().unwrap());
    let start = Instant::now();
    let fixture = IndexFixture::new(count);
    eprintln!(
        "Build {:?}, {} bytes for {count} entries",
        start.elapsed(),
        fixture.bytes()
    );
    for query in ["qxzsparse", "jvkdense", "jv", "absent-token"] {
        let start = Instant::now();
        let (first, n) = fixture.search(query);
        eprintln!(
            "{query} first {first:?}, total {:?}, matches {n}",
            start.elapsed()
        );
        assert_eq!(
            n,
            match query {
                "absent-token" => 0,
                "qxzsparse" => count / 1000,
                _ => count / 10,
            }
        );
    }
}
