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

#[test]
#[ignore = "creates a large physical directory tree for local reconciliation profiling"]
fn measure_reconciliation() {
    let count: usize =
        std::env::var("EXPLORER_INDEX_BENCH_COUNT").map_or(65537, |s| s.parse().unwrap());
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("tree");
    let cache = temp.path().join("cache");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&cache).unwrap();
    fs::write(root.join("anchor"), []).unwrap();
    let record = prepare(
        &cache,
        &Registry::default(),
        root.clone(),
        Exclusions::default(),
    )
    .unwrap();
    drop(build::build(&record, &cache, Arc::default()).unwrap());
    let src = Source {
        sink: None,
        database: record.path(&cache),
        record: record.clone(),
        root: root.clone(),
        visibility: true.into(),
        stale: true,
        filtered: false,
    };
    let moved = root.join("incoming");
    fs::create_dir(&moved).unwrap();
    for i in 0..count {
        fs::write(moved.join(format!("item-{i}.dat")), []).unwrap();
    }
    let trial = |label: &str, rebuild: bool, expected: usize| {
        let control = Arc::new(Control::default());
        let mut times = Vec::new();
        eprintln!("BEGIN {label}");
        let start = Instant::now();
        std::thread::scope(|scope| {
            let task = scope.spawn(|| {
                if rebuild {
                    let next = prepare(
                        &cache,
                        &Registry::default(),
                        root.clone(),
                        Exclusions::default(),
                    )
                    .unwrap();
                    drop(build::build(&next, &cache, control.clone()).unwrap());
                } else {
                    let m = Monitor::start(&record, &cache).unwrap();
                    reconcile::run(&record, &cache, &m, &control).unwrap();
                    assert!(!m.lost.load(Ordering::Relaxed));
                }
            });
            while !task.is_finished() {
                let query = Instant::now();
                assert_eq!(
                    src.search("anchor", Arc::default(), |page| assert_eq!(page.len(), 1))
                        .unwrap()
                        .len(),
                    1
                );
                times.push(query.elapsed());
                std::thread::sleep(Duration::from_millis(5));
            }
            task.join().unwrap();
        });
        let elapsed = start.elapsed();
        times.sort_unstable();
        let p = control.progress.lock().unwrap();
        let writes = if rebuild {
            p.count as usize
        } else {
            p.changes as usize
        };
        assert_eq!(writes, expected);
        assert_eq!(p.skipped, 0);
        eprintln!(
            "END {label} time={elapsed:?} entry_writes={writes} queries={} query_p95={:?}",
            times.len(),
            times.get(times.len() * 95 / 100)
        );
    };
    trial("moved_in", false, count + 1);
    trial("unchanged", false, 0);
    let changed = count / 100;
    for i in 0..changed {
        fs::rename(
            moved.join(format!("item-{i}.dat")),
            moved.join(format!("renamed-{i}.dat")),
        )
        .unwrap();
    }
    trial("one_percent_renamed", false, changed * 2);
    trial("full_rebuild", true, count + 2);
    fs::rename(&moved, temp.path().join("outside")).unwrap();
    trial("moved_out", false, count + 1);
    assert_eq!(
        db::Counter::load(&db::open(&src.database, false).unwrap())
            .unwrap()
            .count,
        1
    );
}
