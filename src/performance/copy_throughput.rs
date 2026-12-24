use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Instant,
};

use serde::Serialize;
use tempfile::Builder;

use crate::benchmark_support::{
    execute_prepared_copy, prepare_copy, set_copy_parallelism, set_fresh_copy_tuning,
};

const MIB: u64 = 1024 * 1024;
const HELP: &str = "explorer-bench copy-throughput --source-root DIR --destination-root DIR
  [--case large|small|mixed] [--samples N] [--app-only] [--diagnostics]
  [--buffer-kib 32|256|1024|4096] [--batch-progress] [--workers 1|4|8]
  [--compare-buffer-kib 32|256|1024|4096] [--compare-unbatched]

Use existing scratch directories on the drives to measure. The command writes
JSON to stdout and removes its own temporary fixtures and output directories.
Defaults to all cases, one warm-up, and seven samples per engine. Diagnostics
run a single untimed app copy and write stage timings to stderr.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Case {
    Large,
    Small,
    Mixed,
}

impl Case {
    fn fixture(self, root: &Path) -> (PathBuf, Vec<(PathBuf, u64)>) {
        match self {
            Self::Large => (root.join("large.bin"), vec![(PathBuf::new(), 4096 * MIB)]),
            Self::Small => (
                root.join("small"),
                (0..10_000)
                    .map(|i| {
                        (
                            format!(
                                "group-{:02}/batch-{:02}/file-{i:05}.bin",
                                i / 1000,
                                i / 100 % 10
                            )
                            .into(),
                            4096,
                        )
                    })
                    .collect(),
            ),
            Self::Mixed => (
                root.join("mixed"),
                (0..128)
                    .map(|i| {
                        let sizes = [4096, 256 * 1024, 4 * MIB, 16 * MIB];
                        (
                            format!("group-{:02}/file-{i:03}.bin", i / 8).into(),
                            sizes[i % sizes.len()],
                        )
                    })
                    .collect(),
            ),
        }
    }
}

struct Options {
    source_root: PathBuf,
    destination_root: PathBuf,
    cases: Vec<Case>,
    samples: usize,
    app_only: bool,
    diagnostics: bool,
    tuning: Tuning,
}

#[derive(Default, Serialize)]
struct Tuning {
    buffer_kib: Option<usize>,
    control_buffer_kib: Option<usize>,
    batch_progress: bool,
    compare_unbatched: bool,
    workers: Option<usize>,
}

impl Tuning {
    fn apply_for(&self, engine: Engine) {
        let control = engine == Engine::ExplorerControl;
        let buffer_kib = if control {
            self.control_buffer_kib.or(self.buffer_kib)
        } else {
            self.buffer_kib
        };
        let batch_progress = self.batch_progress && !(control && self.compare_unbatched);
        set_fresh_copy_tuning(buffer_kib.map(|kib| kib * 1024), batch_progress);
    }
}

impl Options {
    fn parse(args: &[String]) -> Result<Self, String> {
        let mut source_root = None;
        let mut destination_root = None;
        let mut cases = vec![Case::Large, Case::Small, Case::Mixed];
        let mut samples = 7;
        let mut app_only = false;
        let mut diagnostics = false;
        let mut tuning = Tuning::default();
        let mut args = args.iter().map(String::as_str);
        while let Some(flag) = args.next() {
            let mut value = || {
                args.next()
                    .ok_or_else(|| format!("missing value for {flag}"))
            };
            match flag {
                "--source-root" => source_root = Some(existing_directory(value()?)?),
                "--destination-root" => destination_root = Some(existing_directory(value()?)?),
                "--case" => {
                    cases = vec![match value()? {
                        "large" => Case::Large,
                        "small" => Case::Small,
                        "mixed" => Case::Mixed,
                        value => return Err(format!("unknown copy workload: {value}")),
                    }];
                }
                "--samples" => {
                    samples = value()?
                        .parse()
                        .map_err(|_| "--samples must be a positive integer")?;
                    if samples == 0 {
                        return Err("--samples must be a positive integer".into());
                    }
                }
                "--app-only" => app_only = true,
                "--diagnostics" => diagnostics = true,
                "--buffer-kib" => {
                    tuning.buffer_kib = Some(choice(flag, value()?, &[32, 256, 1024, 4096])?);
                }
                "--compare-buffer-kib" => {
                    tuning.control_buffer_kib =
                        Some(choice(flag, value()?, &[32, 256, 1024, 4096])?);
                }
                "--batch-progress" => tuning.batch_progress = true,
                "--compare-unbatched" => tuning.compare_unbatched = true,
                "--workers" => tuning.workers = Some(choice(flag, value()?, &[1, 4, 8])?),
                _ => return Err(format!("unknown copy-throughput option: {flag}")),
            }
        }
        if tuning.compare_unbatched && !tuning.batch_progress {
            return Err("--compare-unbatched requires --batch-progress".into());
        }
        Ok(Self {
            source_root: source_root.ok_or("pass --source-root DIR")?,
            destination_root: destination_root.ok_or("pass --destination-root DIR")?,
            cases,
            samples,
            app_only,
            diagnostics,
            tuning,
        })
    }
}

fn choice(flag: &str, value: &str, choices: &[usize]) -> Result<usize, String> {
    value
        .parse()
        .ok()
        .filter(|n| choices.contains(n))
        .ok_or_else(|| format!("{flag} expects one of {choices:?}"))
}

fn existing_directory(value: &str) -> Result<PathBuf, String> {
    let path = std::path::absolute(value).map_err(|e| format!("{value}: {e}"))?;
    if !path.is_dir() {
        return Err(format!(
            "scratch directory does not exist: {}",
            path.display()
        ));
    }
    Ok(path)
}

fn write_fixture(path: &Path, files: &[(PathBuf, u64)]) -> io::Result<()> {
    let mut block = vec![0u8; MIB as usize];
    let mut state = 0x2d4a_75bd_8e23_9c01u64;
    for (name, len) in files {
        let path = if name.as_os_str().is_empty() {
            path.to_owned()
        } else {
            path.join(name)
        };
        fs::create_dir_all(path.parent().expect("fixture parent"))?;
        let mut output = File::create(path)?;
        let mut remaining = *len;
        while remaining > 0 {
            let bytes = remaining.min(MIB) as usize;
            for chunk in block[..bytes].chunks_mut(8) {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                chunk.copy_from_slice(&state.to_le_bytes()[..chunk.len()]);
            }
            output.write_all(&block[..bytes])?;
            remaining -= bytes as u64;
        }
        if files.len() == 1 {
            output.sync_all()?;
        }
    }
    Ok(())
}

fn output_shape(path: &Path) -> io::Result<(u64, u64)> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_file() {
        return Ok((1, metadata.len()));
    }
    if !metadata.is_dir() {
        return Err(io::Error::other(format!(
            "unexpected item: {}",
            path.display()
        )));
    }
    let mut totals = (0, 0);
    for entry in fs::read_dir(path)? {
        let (files, bytes) = output_shape(&entry?.path())?;
        totals.0 += files;
        totals.1 += bytes;
    }
    Ok(totals)
}

// Run after the clock stops. Equal totals alone miss corrupt or misplaced data.
fn verify_copy(source: &Path, output: &Path, buffers: &mut [Vec<u8>; 2]) -> io::Result<()> {
    let expected = fs::metadata(source)?;
    let actual = fs::symlink_metadata(output)?;
    if expected.file_type() != actual.file_type() {
        return Err(io::Error::other(format!(
            "wrong type at {}",
            output.display()
        )));
    }
    if expected.is_dir() {
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            verify_copy(&entry.path(), &output.join(entry.file_name()), buffers)?;
        }
        return Ok(());
    }
    if expected.len() != actual.len()
        || expected.modified()? != actual.modified()?
        || expected.permissions().readonly() != actual.permissions().readonly()
    {
        return Err(io::Error::other(format!(
            "metadata mismatch at {}",
            output.display()
        )));
    }
    let mut original = File::open(source)?;
    let mut copied = File::open(output)?;
    let mut remaining = expected.len();
    while remaining > 0 {
        let n = remaining.min(buffers[0].len() as u64) as usize;
        original.read_exact(&mut buffers[0][..n])?;
        copied.read_exact(&mut buffers[1][..n])?;
        if buffers[0][..n] != buffers[1][..n] {
            return Err(io::Error::other(format!(
                "content mismatch at {}",
                output.display()
            )));
        }
        remaining -= n as u64;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Engine {
    Explorer,
    ExplorerControl,
    #[cfg(target_os = "windows")]
    WindowsShell,
}

#[derive(Serialize)]
struct Sample {
    round: usize,
    engine: Engine,
    elapsed_ms: f64,
    preparation_ms: Option<f64>,
    first_bytes_ms: Option<f64>,
    mib_per_second: f64,
    files_per_second: f64,
    progress_events: Option<usize>,
}

#[derive(Serialize)]
struct Summary {
    engine: Engine,
    median_ms: f64,
    median_mib_per_second: f64,
    median_files_per_second: f64,
}

#[derive(Serialize)]
struct Workload {
    case: Case,
    bytes: u64,
    files: u64,
    warm_up: Vec<Sample>,
    samples: Vec<Sample>,
    summary: Vec<Summary>,
}

#[derive(Serialize)]
struct Report<'a> {
    source_root: &'a Path,
    destination_root: &'a Path,
    os: &'static str,
    filesystem_cache: &'static str,
    read_back: bool,
    warm_up_rounds: usize,
    tuning: &'a Tuning,
    workloads: Vec<Workload>,
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    (values[(values.len() - 1) / 2] + values[values.len() / 2]) / 2.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation_detects_equal_length_corruption_after_timing() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        let target = root.path().join("target");
        fs::write(&source, b"original").unwrap();
        fs::write(&target, b"originaX").unwrap();
        let modified =
            filetime::FileTime::from_last_modification_time(&fs::metadata(&source).unwrap());
        filetime::set_file_mtime(&target, modified).unwrap();
        let error = verify_copy(&source, &target, &mut [vec![0; 3], vec![0; 3]]).unwrap_err();
        assert!(error.to_string().contains("content mismatch"));
    }

    #[test]
    fn sample_uses_fresh_output_and_cleans_it_up() {
        let root = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        let tree = root.path().join("tree");
        write_fixture(
            &tree,
            &[("dir/file.bin".into(), 4097), ("empty.bin".into(), 0)],
        )
        .unwrap();

        let sample = run_sample(Engine::Explorer, &tree, destination.path(), 1, (2, 4097)).unwrap();

        assert!(sample.mib_per_second.is_finite());
        assert!(sample.progress_events.unwrap() > 0);
        assert!(sample.preparation_ms.unwrap() <= sample.first_bytes_ms.unwrap());
        assert!(sample.first_bytes_ms.unwrap() <= sample.elapsed_ms);
        assert_eq!(fs::read_dir(destination.path()).unwrap().count(), 0);
        assert_eq!(output_shape(&tree).unwrap(), (2, 4097));
    }
}

fn run_sample(
    engine: Engine,
    source: &Path,
    destination_root: &Path,
    round: usize,
    (files, bytes): (u64, u64),
) -> Result<Sample, String> {
    let destination = Builder::new()
        .prefix("output-")
        .tempdir_in(destination_root)
        .map_err(|e| format!("create sample destination: {e}"))?;
    let started = Instant::now();
    let (elapsed, preparation_ms, first_bytes_ms, progress_events) = match engine {
        Engine::Explorer | Engine::ExplorerControl => {
            let job = prepare_copy(&[source.to_owned()], destination.path(), false)?;
            let preparation = started.elapsed();
            let outcome = execute_prepared_copy(job)?;
            (
                started.elapsed(),
                Some(preparation.as_secs_f64() * 1000.0),
                outcome
                    .first_bytes
                    .map(|t| (preparation + t).as_secs_f64() * 1000.0),
                Some(outcome.progress_events),
            )
        }
        #[cfg(target_os = "windows")]
        Engine::WindowsShell => {
            shell::copy(source, destination.path())?;
            (started.elapsed(), None, None, None)
        }
    };
    let output = destination
        .path()
        .join(source.file_name().expect("fixture name"));
    let shape = output_shape(&output).map_err(|e| format!("inspect {engine:?} output: {e}"))?;
    if shape != (files, bytes) {
        return Err(format!(
            "{engine:?} output has {} files and {} bytes, expected {files} files and {bytes} bytes",
            shape.0, shape.1
        ));
    }
    verify_copy(
        source,
        &output,
        &mut [vec![0; MIB as usize], vec![0; MIB as usize]],
    )
    .map_err(|e| format!("verify {engine:?} output: {e}"))?;
    destination
        .close()
        .map_err(|e| format!("remove sample output: {e}"))?;
    let seconds = elapsed.as_secs_f64();
    Ok(Sample {
        round,
        engine,
        elapsed_ms: seconds * 1000.0,
        preparation_ms,
        first_bytes_ms,
        mib_per_second: bytes as f64 / MIB as f64 / seconds,
        files_per_second: files as f64 / seconds,
        progress_events,
    })
}

pub(super) fn main(args: &[String]) -> Result<(), String> {
    if args.is_empty() || args == ["--help"] {
        println!("{HELP}");
        return Ok(());
    }
    let options = Options::parse(args)?;
    set_copy_parallelism(options.tuning.workers);
    let mut engines = vec![Engine::Explorer];
    if (options.tuning.control_buffer_kib.is_some() || options.tuning.compare_unbatched)
        && !options.diagnostics
    {
        engines.push(Engine::ExplorerControl);
    }
    #[cfg(target_os = "windows")]
    let use_shell = !options.app_only && !options.diagnostics;
    #[cfg(target_os = "windows")]
    let _com = use_shell.then(shell::Apartment::enter).transpose()?;
    #[cfg(target_os = "windows")]
    if use_shell {
        engines.push(Engine::WindowsShell);
    }
    #[cfg(not(target_os = "windows"))]
    if !options.app_only && !options.diagnostics {
        eprintln!("Windows Shell comparison is available on Windows. Measuring Explorer.");
    }
    let mut report = Report {
        source_root: &options.source_root,
        destination_root: &options.destination_root,
        os: std::env::consts::OS,
        filesystem_cache: "OS managed",
        read_back: false,
        warm_up_rounds: 1,
        tuning: &options.tuning,
        workloads: Vec::new(),
    };
    for case in options.cases {
        let source_dir = Builder::new()
            .prefix("explorer-copy-source-")
            .tempdir_in(&options.source_root)
            .map_err(|e| format!("create source workspace: {e}"))?;
        let (source, manifest) = case.fixture(source_dir.path());
        eprintln!("{case:?}: writing fixtures");
        write_fixture(&source, &manifest).map_err(|e| format!("write fixture: {e}"))?;
        let files = manifest.len() as u64;
        let bytes = manifest.iter().map(|(_, len)| len).sum();
        if options.diagnostics {
            options.tuning.apply_for(Engine::Explorer);
            crate::debug_options::set_copy_timings_for_benchmark(true);
            let result = run_sample(
                Engine::Explorer,
                &source,
                &options.destination_root,
                0,
                (files, bytes),
            );
            crate::debug_options::set_copy_timings_for_benchmark(false);
            result?;
            continue;
        }
        let mut warm_up = Vec::new();
        let mut samples = Vec::new();
        for round in 0..=options.samples {
            for i in 0..engines.len() {
                let engine = engines[(i + round) % engines.len()];
                options.tuning.apply_for(engine);
                let sample = run_sample(
                    engine,
                    &source,
                    &options.destination_root,
                    round,
                    (files, bytes),
                )?;
                eprintln!(
                    "{case:?} {engine:?} round {round}: {:.1} ms",
                    sample.elapsed_ms
                );
                if round == 0 {
                    warm_up.push(sample);
                } else {
                    samples.push(sample);
                }
            }
        }
        let summary = engines
            .iter()
            .map(|&engine| {
                let samples = || samples.iter().filter(|sample| sample.engine == engine);
                Summary {
                    engine,
                    median_ms: median(samples().map(|sample| sample.elapsed_ms).collect()),
                    median_mib_per_second: median(
                        samples().map(|sample| sample.mib_per_second).collect(),
                    ),
                    median_files_per_second: median(
                        samples().map(|sample| sample.files_per_second).collect(),
                    ),
                }
            })
            .collect();
        report.workloads.push(Workload {
            case,
            bytes,
            files,
            warm_up,
            samples,
            summary,
        });
    }
    if !options.diagnostics {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    }
    Ok(())
}

#[cfg(target_os = "windows")]
mod shell {
    use std::{os::windows::ffi::OsStrExt, path::Path};

    use windows::{
        Win32::{
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            UI::Shell::{
                FOF_NO_UI, FOFX_EARLYFAILURE, FileOperation, IFileOperation, IShellItem,
                SHCreateItemFromParsingName,
            },
        },
        core::PCWSTR,
    };

    pub(super) struct Apartment;

    impl Apartment {
        pub(super) fn enter() -> Result<Self, String> {
            // The command runs entirely on this thread and balances COM initialization on drop.
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok() }
                .map_err(|e| format!("initialize Shell COM: {e}"))?;
            Ok(Self)
        }
    }

    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() }
        }
    }

    fn item(path: &Path) -> windows::core::Result<IShellItem> {
        let path = path
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>();
        unsafe { SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None) }
    }

    pub(super) fn copy(source: &Path, destination: &Path) -> Result<(), String> {
        fn perform(source: &Path, destination: &Path) -> windows::core::Result<bool> {
            let source = item(source)?;
            let destination = item(destination)?;
            // COM is initialized on this thread and both items outlive the operation.
            unsafe {
                let operation: IFileOperation =
                    CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
                operation.SetOperationFlags(FOF_NO_UI | FOFX_EARLYFAILURE)?;
                operation.CopyItem(&source, &destination, PCWSTR::null(), None)?;
                let result = operation.PerformOperations();
                let aborted = operation.GetAnyOperationsAborted();
                result?;
                Ok(aborted?.as_bool())
            }
        }

        if perform(source, destination).map_err(|e| format!("Windows Shell copy: {e}"))? {
            return Err("Windows Shell copy was aborted".into());
        }
        Ok(())
    }
}
