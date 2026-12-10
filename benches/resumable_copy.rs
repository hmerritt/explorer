use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use criterion::{Bencher, Criterion, Throughput, criterion_group, criterion_main};
use explorer::benchmark_support::{
    copy_paths, copy_with_cancel_after_progress, set_copy_fast, set_copy_parallelism,
};
use filetime::FileTime;
use tempfile::{Builder, TempDir};

const FIXTURE_VERSION: &str = "resumable-copy-benchmark-v1";
const LARGE_BYTES: usize = 32 * 1024 * 1024;
const MANY_SMALL_FILES: usize = 512;
const SMALL_FILE_BYTES: usize = 4096;

struct Fixture {
    root: PathBuf,
    large: PathBuf,
    many_small: PathBuf,
    same_size_source: PathBuf,
    same_size_basis: PathBuf,
    shifted_source: PathBuf,
    shifted_basis: PathBuf,
}

impl Fixture {
    fn get() -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(FIXTURE_VERSION);
        let marker = root.join(".complete");
        if !marker.exists() {
            if root.exists() {
                fs::remove_dir_all(&root).expect("remove incomplete copy fixture");
            }
            fs::create_dir_all(&root).expect("create copy fixture");

            let large = deterministic_bytes(LARGE_BYTES, 17);
            fs::write(root.join("large.bin"), &large).expect("write large fixture");

            let many_small = root.join("many-small");
            fs::create_dir(&many_small).expect("create many-small fixture");
            for index in 0..MANY_SMALL_FILES {
                fs::write(
                    many_small.join(format!("file-{index:04}.bin")),
                    deterministic_bytes(SMALL_FILE_BYTES, index as u8),
                )
                .expect("write small fixture");
            }

            let mut same_source = deterministic_bytes(8 * 1024 * 1024, 23);
            let same_basis = same_source.clone();
            same_source[4 * 1024 * 1024..4 * 1024 * 1024 + 4096].fill(99);
            fs::write(root.join("same-size-source.bin"), same_source)
                .expect("write same-size source");
            fs::write(root.join("same-size-basis.bin"), same_basis).expect("write same-size basis");

            let shifted_basis = deterministic_bytes(8 * 1024 * 1024, 41);
            let mut shifted_source = Vec::with_capacity(shifted_basis.len() + 4096);
            shifted_source.extend_from_slice(b"inserted-block");
            shifted_source.resize(4096, b'i');
            shifted_source.extend_from_slice(&shifted_basis);
            fs::write(root.join("shifted-source.bin"), shifted_source)
                .expect("write shifted source");
            fs::write(root.join("shifted-basis.bin"), shifted_basis).expect("write shifted basis");

            fs::write(&marker, FIXTURE_VERSION).expect("write copy fixture marker");
        }

        Self {
            large: root.join("large.bin"),
            many_small: root.join("many-small"),
            same_size_source: root.join("same-size-source.bin"),
            same_size_basis: root.join("same-size-basis.bin"),
            shifted_source: root.join("shifted-source.bin"),
            shifted_basis: root.join("shifted-basis.bin"),
            root,
        }
    }
}

fn deterministic_bytes(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|index| seed.wrapping_add((index % 251) as u8))
        .collect()
}

fn fresh_output(root: &Path, name: &str) -> TempDir {
    Builder::new()
        .prefix(name)
        .tempdir_in(root)
        .expect("create sample output")
}

fn copy_mtime(source: &Path, destination: &Path) {
    let metadata = fs::metadata(source).expect("source metadata");
    filetime::set_file_mtime(
        destination,
        FileTime::from_last_modification_time(&metadata),
    )
    .expect("copy mtime");
}

fn measure(
    bencher: &mut Bencher<'_>,
    source: &Path,
    verify: bool,
    setup: impl Fn() -> TempDir,
    cancel_first: bool,
) {
    let source_metadata = fs::metadata(source).expect("fixture metadata");
    bencher.iter_custom(|iterations| {
        let mut elapsed = Duration::ZERO;
        for _ in 0..iterations {
            let output = setup();
            let started = Instant::now();
            if cancel_first {
                assert!(copy_with_cancel_after_progress(
                    &[source.to_owned()],
                    output.path(),
                    verify,
                ));
            }
            let outcome =
                copy_paths(&[source.to_owned()], output.path(), verify).expect("benchmark copy");
            elapsed += started.elapsed();

            let destination = output
                .path()
                .join(source.file_name().expect("fixture name"));
            if source_metadata.is_dir() {
                assert_eq!(
                    fs::read_dir(destination)
                        .expect("inspect copied files")
                        .count(),
                    MANY_SMALL_FILES,
                );
            } else {
                assert_eq!(
                    fs::metadata(destination)
                        .expect("inspect copied file")
                        .len(),
                    source_metadata.len(),
                );
            }
            drop(outcome);
            output.close().expect("remove sample output");
        }
        elapsed
    });
}

fn seeded_output(fixture: &Fixture, source: &Path, basis: &Path, match_mtime: bool) -> TempDir {
    let output = fresh_output(&fixture.root, "basis-");
    let destination = output
        .path()
        .join(source.file_name().expect("fixture name"));
    fs::copy(basis, &destination).expect("seed basis");
    if match_mtime {
        copy_mtime(source, &destination);
    }
    output
}

fn copy_benchmarks(criterion: &mut Criterion) {
    let fixture = Fixture::get();

    let mut large = criterion.benchmark_group("resumable_copy/large_file");
    large.throughput(Throughput::Bytes(LARGE_BYTES as u64));
    for (name, fast, verify) in [
        ("safe", false, true),
        ("safe_no_readback", false, false),
        ("fast", true, false),
    ] {
        large.bench_function(name, |bencher| {
            set_copy_fast(fast);
            measure(
                bencher,
                &fixture.large,
                verify,
                || fresh_output(&fixture.root, name),
                false,
            );
            set_copy_fast(false);
        });
    }
    large.finish();

    let mut files = criterion.benchmark_group("resumable_copy/files");
    files.throughput(Throughput::Elements(MANY_SMALL_FILES as u64));
    for (name, parallelism) in [("many_small_1", Some(1)), ("many_small_default", None)] {
        files.bench_function(name, |bencher| {
            set_copy_parallelism(parallelism);
            measure(
                bencher,
                &fixture.many_small,
                false,
                || fresh_output(&fixture.root, name),
                false,
            );
            set_copy_parallelism(None);
        });
    }
    files.finish();

    let mut verify = criterion.benchmark_group("resumable_copy/verify");
    verify.throughput(Throughput::Bytes(LARGE_BYTES as u64));
    verify.bench_function("identical_destination", |bencher| {
        measure(
            bencher,
            &fixture.large,
            true,
            || seeded_output(&fixture, &fixture.large, &fixture.large, true),
            false,
        );
    });
    verify.bench_function("safe_copy_then_verify", |bencher| {
        measure(
            bencher,
            &fixture.large,
            true,
            || fresh_output(&fixture.root, "verify-"),
            false,
        );
    });
    verify.throughput(Throughput::Bytes(8 * 1024 * 1024));
    verify.bench_function("sparse_mismatch_repair", |bencher| {
        measure(
            bencher,
            &fixture.same_size_source,
            true,
            || {
                seeded_output(
                    &fixture,
                    &fixture.same_size_source,
                    &fixture.same_size_basis,
                    false,
                )
            },
            false,
        );
    });
    verify.finish();

    let mut update = criterion.benchmark_group("resumable_copy/update");
    for (name, source, basis, match_mtime) in [
        ("unchanged_quick_skip", &fixture.large, &fixture.large, true),
        (
            "same_size_delta",
            &fixture.same_size_source,
            &fixture.same_size_basis,
            false,
        ),
        (
            "shifted_insert_delta",
            &fixture.shifted_source,
            &fixture.shifted_basis,
            false,
        ),
    ] {
        update.bench_function(name, |bencher| {
            measure(
                bencher,
                source,
                false,
                || seeded_output(&fixture, source, basis, match_mtime),
                false,
            );
        });
    }
    update.bench_function("cancel_resume", |bencher| {
        measure(
            bencher,
            &fixture.large,
            false,
            || fresh_output(&fixture.root, "resume-"),
            true,
        );
    });
    update.finish();
}

criterion_group!(benches, copy_benchmarks);
criterion_main!(benches);
