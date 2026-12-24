# Benchmarks

## Local application benchmarks

The `explorer-bench` runner measures real GPUI windows alongside the existing
Criterion suites. Build in the release profile; the first build can take several
minutes. A graphical desktop is required for UI cases.

Criterion uses a separate, reusable build cache under
`target/performance-criterion-build` (beneath `CARGO_TARGET_DIR` when set).
Its first build can take additional time. Cargo also builds package binaries
alongside benchmark targets ([Cargo target selection](https://doc.rust-lang.org/cargo/commands/cargo-build.html#target-selection));
separate artifacts avoid overwriting the executing runner on Windows.

```sh
cargo run --locked --release --features benchmarks --bin explorer-bench -- list
cargo run --locked --release --features benchmarks --bin explorer-bench -- run
cargo run --locked --release --features benchmarks --bin explorer-bench -- run --preset full
```

`run` defaults to the **quick** preset: 1,000-entry browsing in Details and Large
Icons, representative search and media flows, one warm-up and five measured
repetitions, two-second scrolling workloads, and representative directory-loading
Criterion cases. Its tail estimates are exploratory. **Full** adds empty, 100,
10,000 and 100,000-entry folders, explicitly primed media cases, three warm-ups and 30
measured repetitions, five-second scrolling workloads, and all eight Criterion
suites. Full runs can be lengthy; every UI repetition starts a fresh process.

Use a literal substring of a stable scenario ID to select cases. `list` accepts
the same preset and filter options. Full-only cases require `--preset full`.

```sh
cargo run --locked --release --features benchmarks --bin explorer-bench -- list --preset full
cargo run --locked --release --features benchmarks --bin explorer-bench -- run --filter ui/open
cargo run --locked --release --features benchmarks --bin explorer-bench -- run --filter ui/hover_image
cargo run --locked --release --features benchmarks --bin explorer-bench -- run --filter criterion/navigation_pipeline
cargo run --locked --release --features benchmarks --bin explorer-bench -- run --output target/performance-before
```

### Foreground responsiveness

Set `EXPLORER_MONITOR_UI=1` when running Explorer to log scheduling delays to
stderr. The probe wakes every 10 ms even if no window is drawing. Delays of
100 ms, 500 ms and 2 seconds are classified as slow, severe and critical.
Logs include active pane counts and pending operations. Renderer submissions
lasting at least 100 ms are logged separately. A blocked thread can report
its delay only when it resumes.

UI benchmarks collect timer delays without requiring the environment variable.
The foreground table in `report.md` shows the number of probes, p95, p99 and
maximum delay during measured steps. `summary.json` also contains individual
samples. The timer measures elapsed time past its deadline. A long operation
can have a small delay if the window continues processing events. Treat p99
from fewer than 100 probes as exploratory.

```sh
cargo run --locked --release --features benchmarks --bin explorer-bench -- run --preset full --filter ui/select_all_sort --diagnostic
cargo run --locked --release --features benchmarks --bin explorer-bench -- run --preset full --filter ui/select_all_refresh --diagnostic
cargo run --locked --release --features benchmarks --bin explorer-bench -- run --preset full --filter ui/pending_delete --diagnostic
cargo run --locked --release --features benchmarks --bin explorer-bench -- run --preset full --filter ui/stalled_worker --diagnostic
```

These Details cases exercise both 10,000 and 100,000 rows. The larger fixture
is created only when needed. The first two scenarios check that every row
remains selected. Pending deletion measures the immediate row removal and
selection update without deleting any fixture files. The stalled worker case
checks keyboard selection while a simulated five-second task is pending.
Use the full run without `--diagnostic` for 30 repetitions.

### First directory open

```powershell
target/release/explorer-bench.exe run --preset full --filter ui/directory_open
target/release/explorer-bench.exe run --preset full --directory 'E:/path/to/folder' --expected-entries 16
target/release/explorer-bench.exe run --preset full --directory 'E:/path/to/folder' --expected-entries 16 --diagnostic
```

Each case opens a 16-file fixture or the supplied directory from an unrelated
starting folder. The reopen cases visit the target and leave it before timing
the return. The expected count is the number visible with dotfiles and hidden
attributes disabled. The runner does not enumerate an override to establish
its expected count. It writes settings and outputs under the benchmark output
root.

Rows-ready time ends when the matching directory generation has applied the
listing and its view state. Submission time ends with the first newly drawn
scene containing that folder's rows (or its empty state). These runs measure
the first visit in an application process with normal OS caching. A cold-volume
observation requires its own run and cache conditions in the measurement notes.
Diagnostic runs use five samples and write `trace.json` files with timings for
the Windows connection check, enumeration and metadata, saved-view wait,
sorting, and application of the listing. Headline timings use the full preset
without diagnostic tracing.

Each run creates a fresh `run-<timestamp>-<pid>` directory under
`target/performance` (or `--output`). It contains `summary.json`, `report.md`, raw
`samples.jsonl`, per-worker requests/results/logs, and original Criterion
artifacts. Reports are saved after each scenario, including failures and explicit
skips. Workers time out after five minutes; each action times out after 30 seconds.
Timing regressions do not fail runs. Incorrect outcomes and execution errors do.
Missing FFmpeg or FFprobe skips video cases and marks coverage incomplete.

Compare the **actual run directories** printed by two runs:

```sh
cargo run --locked --release --features benchmarks --bin explorer-bench -- compare target/performance/run-BEFORE target/performance/run-AFTER
```

Comparison prints Markdown with absolute and percentage changes for matching
scenarios, and flags missing or incomplete cases. OS, architecture, CPU, build
profile, Rust version, display backend, scale factor, viewport, media tools,
fixture/scenario versions, and sampling preset must match. An intentionally
different environment requires `--allow-incompatible`. Commit and dirty state
are recorded but may differ: comparing revisions is the purpose of a baseline.
Criterion retains its own statistical estimates and raw artifacts.

### Native file icons

```sh
cargo run --locked --release --features benchmarks --bin explorer-bench -- run --filter ui/native_icons
cargo run --locked --release --features benchmarks --bin explorer-bench -- run --filter ui/native_icons/details/disk --diagnostic
```

These cases open a directory with 40 distinct file extensions in Details and
Large Icons. Each sample uses an isolated Explorer configuration. The cold
case starts with an empty Explorer cache and normal OS caching. The disk
case opens the folder, waits for persistence, leaves, clears memory caches
and returns. The memory case retains the decoded icons on return.

On Windows, the paths case opens 20 copies of the system `where.exe` and
20 shortcuts to it. The rapid case leaves that folder as soon as its rows
appear and measures opening the mixed file types. macOS runs the three
file-type cases. Linux uses bundled icons for regular file rows.

The clock starts at navigation. The runner records when the listing is applied,
the first submitted directory frame, the first frame with a visible native
icon and the first frame with native icons for every painted file. The last
of these is the submission metric used by `compare`. Placeholders do not
count. A disk-cached image counts while its Shell refresh continues. Check
`first_directory_frame_ms` against `action_to_submission_ms` in the memory
samples to verify that no extra frame was needed.

Use `--diagnostic` for per-worker stage logs in `stderr.log`, or launch
Explorer with `--debug=icons`. Queue wait, disk read, decode, platform
extraction, pixel preparation, publication and persistence overlap. The
first and last available times refer to the loader batch. The frame
measurements above include rendering and submission.

#### Windows measurements, 2026-12-12

Release builds on Windows 10.0.26300.10251, x86-64, Rust 1.94.0, 1024 × 820
viewport at 1× scale. The table shows median milliseconds from a repeat
after compilation and tests finished. Each case used one warm-up and five
measured runs with the same fixtures and frame checks.

| View | Case | First icon before | First icon after | All visible before | All visible after |
|---|---|---:|---:|---:|---:|
| Details | Cold | 41.23 | 42.09 | 505.29 | 76.21 |
| Details | Disk | 16.42 | 14.60 | 381.36 | 14.60 |
| Details | Memory | 5.90 | 6.53 | 5.90 | 6.53 |
| Details | Executables and shortcuts | 53.47 | 56.95 | 511.54 | 77.19 |
| Details | Rapid navigation | 512.67 | 38.39 | 981.93 | 66.12 |
| Large Icons | Cold | 42.26 | 48.22 | 875.34 | 96.13 |
| Large Icons | Disk | 17.83 | 18.22 | 718.78 | 18.22 |
| Large Icons | Memory | 8.45 | 7.75 | 8.45 | 7.75 |
| Large Icons | Executables and shortcuts | 53.82 | 59.35 | 921.96 | 105.89 |
| Large Icons | Rapid navigation | 900.13 | 39.90 | 1719.63 | 86.35 |

All visible icons arrived 85–89% sooner with a cold cache and 96–97%
sooner from disk. Every memory sample showed all icons on the first
directory frame. The first cold icon took 0.86 ms longer in Details and
5.96 ms longer in Large Icons. During rapid navigation the first icon
appeared in under 40 ms in both views, down from 513 and 900 ms.

Neither run recorded a foreground scheduling delay of 100 ms or more during
the measured steps. The maximum fell from 6.83 to 6.33 ms. Pooled p95 rose
from 1.76 to 3.42 ms, with 3,185 probes before and 274 after because the
actions finished sooner. In a separate 1,000-entry scroll test after the
change, foreground delay p95 was 0.88 ms in Details and 0.82 ms in Large
Icons. A debug run needed seven disk reads for 23 Details requests and
nine for 40 Large Icons requests.

### Coverage and timing boundaries

UI scenarios cover startup, opening a child folder, Back/Forward/Up/Refresh,
all four Details-view sort columns in both directions, local filtering,
recursive search, single/range/all selection, creating/switching/closing tabs,
and scrolling in both views. Empty folders cover startup and refresh. Media cases
cover opening a 12MP JPEG viewer, Alt-hover image/video/text/PDF/EPUB previews,
and visible image/video thumbnails in Large Icons. Details displays file icons
rather than a thumbnail grid, so it has no thumbnail-readiness scenario.

- **Action-to-submission** starts immediately before a production handler or
  GPUI input dispatch and ends after the renderer submits the first newly drawn
  scene containing the expected state. Directory completion checks the exact
  load generation, path, and entry count. Selection, sorting, search, and tab
  outcomes are checked; media checks reject loading placeholders and extraction
  failures. Startup starts before process creation and ends when the parent
  receives the directory-ready submission notification, including pipe transport.
- **CPU frame work** measures scene construction, excluding renderer submission
  and the readiness observer. **Renderer submission** includes CPU submission
  and any platform backpressure. These are not GPU execution times or physical
  display latency. Input starts inside GPUI, excluding OS event delivery.
- **Submission intervals** measure successive submissions on the relevant
  window, including replayed scenes. The interval crossing the action boundary
  is omitted. Reports keep sample counts and timing distributions, not an FPS
  claim. Refresh may require one benchmark-requested repaint after an unchanged
  directory load completes.
- Scrolling dispatches 120 wheel events of 20 logical pixels (2,400 pixels in
  each scenario's direction), paced over two/five seconds. Upward cases first
  scroll down. Bounds clamp naturally; completion requires actual movement.
  Event-loop delays can extend the elapsed workload; raw samples retain the
  input count. Alt-hover targets use recorded bounds of painted entries.

Ready-state checks and row-bound tracking add instrumentation overhead. Keep the
same harness version when comparing results. No instrumented code is included
when the `benchmarks` feature is disabled.

### Fixtures and isolation

Generated fixtures live under `target/performance-fixtures-v2`, or the Cargo
target directory selected by `CARGO_TARGET_DIR`. They are created before UI
process launch and outside measured Criterion regions. Folder fixtures include
numbered, Unicode, hidden, and long names, different file types, varied sizes
and modification times, and a nested search tree. Media is generated locally;
video generation requires `ffmpeg` and `ffprobe` on `PATH`. There are no downloads.

Each UI worker uses a dedicated settings/cache/window-state directory inside its
sample output. It does not route to a running Explorer instance. Fixed settings
disable tray behavior, remote locations, and device/clipboard polling.
Fonts, caches, rendering, loading, and Explorer handlers use production
initialization. The requested window is 1024 Ã— 820 logical pixels; reports record
the actual viewport and scale factor. Keep the display configuration stable.

`empty` media cases begin with empty application caches. `primed` cases first
complete the same production flow, then leave/reopen it outside the measured
region. Video hover starts a new playback session and image viewers decode again;
priming does not imply those flows have a decoded-content cache. Thumbnail cases
measure navigation plus readiness of the visible thumbnails, rather than all
files in a folder. Filesystem caches are not flushed; these are not cold-disk
benchmarks. Criterion children receive their own isolated cache roots too.

For a real Large Icons image grid, supply the count of all entries shown with
hidden files and dotfiles disabled. Only visible image files contribute to the
first, half and all thumbnail submission times. The target must have at least
one supported image in the first viewport.

```powershell
target/release/explorer-bench.exe run --preset full --filter ui/image_thumbnails --directory 'E:/path/to/photos' --expected-entries 19
```

Add `--diagnostic` for five samples with stage timings and file reads in each
worker's `stderr.log`. Read ranges are (offset, byte count) pairs below the
application buffer, limited to the first 32 calls per image. The operating
system can satisfy these reads from memory. The first iteration of a full run
is recorded separately as a warm-up in `samples.jsonl`.

Set `EXPLORER_BENCH_IMAGE_WORKERS` to a number from 1 through 8 to compare
worker counts for this scenario. Unset it for production limits. To check
pixel equality and total read counts against the full metadata reader, use
a directory of TIFFs containing sufficiently large embedded Photoshop JPEGs.

```powershell
$env:EXPLORER_TIFF_PREVIEW_DIR = 'E:/path/to/photos'
cargo test --locked --lib real_tiff_grid_matches_full_metadata_reader -- --ignored --nocapture
```

The Large Icons video grid uses 12 files in `video_thumbnails_mixed_v1`.
It includes landscape and portrait H.264 MP4, long-GOP MKV, TS, M2TS and a
two-second MP4. Generating this mix requires FFmpeg with `libx264`, `mpeg4`
and `mpeg2video` encoders. Compare runs using the same mix. Older video grid
runs used only two-second clips and exercised the opening-frame fallback.

The video table reports time from navigation to the first submitted frame
showing at least one, half and all visible thumbnails. On Windows it also
reports average CPU as a percentage of available logical CPUs and peak committed
memory for the entire worker process tree, including startup, preparation and
FFmpeg. The resource values for primed runs include the warm-up navigation.

```sh
cargo run --locked --release --features benchmarks --bin explorer-bench -- run --preset full --filter ui/video_thumbnails
cargo test --locked --features benchmarks --lib static_grid_matches_single_threaded_pixels_and_fallbacks -- --ignored
```

To add a scenario, extend the catalog in `src/performance/mod.rs`, its preparation
and expected outcome in `ui.rs`, and, if needed, a feature-gated adapter under
`explorer::benchmark_support`. Call production code and capture readiness before
scene construction. Add tests for preparation, completion, and failures. Change
the scenario version when measurement semantics change and the fixture version
when fixture contents change. Validate with:

```sh
cargo check --locked --all-targets --features benchmarks
cargo test --locked --all-targets --features benchmarks
cargo check --locked
```

Headless unit tests validate harness logic; they do not substitute for desktop
runs. There are no CI performance jobs or automatic regression thresholds.

### Validation record â€” 2026-10-08

Windows real-window validation passed the complete quick preset: 54 UI cases
with five measured repetitions each, plus four representative Criterion cases.
Additional full-preset checks passed all 14 primed media cases with 30 measured
repetitions and startup in both views at every fixture size. Missing-tool skips,
comparison rejection/override, and isolation from personal settings/caches and
an independently running Explorer instance were checked.

The three Cargo validation commands above passed. Library tests reported 2,250
passed and six existing ignored tests; all eight Criterion suites also passed
their test-mode smoke runs. The entire full preset was not run.

macOS and Linux graphical desktops were unavailable on this Windows host.
Real-window validation on those platforms remains outstanding; headless tests
do not establish their rendering or input behavior.

### Large Icons layout

Large Icons supplies its exact row heights, including gaps, through GPUI's
`ListState::reset_with_sizes`. The complete scroll geometry exists before the
first ready frame; only viewport and overdraw rows construct tile elements.
Supplied sizes must match the next layout width. A subsequent width change
requires supplying updated sizes again; other GPUI lists retain their existing
measurement behavior.

Row geometry and tile heights use shared immutable arrays. Each Explorer view
keeps an LRU cache of at most 10,000 displayed filename measurements. Font changes
invalidate those measurements; sorting, filtering, navigation, and resizing can
reuse them. Current layout heights remain available independently of eviction.
Filename wrapping uses the production font, fixed tile text width, and three-line
limit. Changing the grid width repacks rows without measuring filenames again.

Unchanged redraws use a constant-size layout key. When changing visible entries,
call `invalidate_visible_entries` after replacement, reordering, or a change that
affects displayed names. Extension visibility and font changes are separate keys.
Keep the existing scroll preservation, deletion, and reveal rules when rebuilding
geometry. Benchmark completion and timing boundaries are unchanged.

Focused list validation can run independently of Explorer:

```sh
cargo test --locked --manifest-path vendor/gpui/Cargo.toml --target-dir target/gpui-list-validation --lib --features test-support elements::list::test
cargo test --locked --lib --features benchmarks large_icon
```

### Large Icons optimization measurements â€” 2026-10-08

Full-preset startup measurements used three warm-ups and 30 measured repetitions
per case, in the same Windows x86_64 environment, release profile, Rust 1.94.0,
1024 Ã— 820 logical viewport, and scale factor 1. Fixture, scenario, and report
versions remain unchanged. CPU frame percentiles aggregate the observed drawing
frames, as in the original baseline; they exclude renderer submission.

| Large Icons fixture | CPU frame p95 before | After | Reduction | Startup median before | After |
|---|---:|---:|---:|---:|---:|
| 1,000 entries | 44.418 ms | 5.065 ms | 88.6% | 452.589 ms | 410.805 ms |
| 10,000 entries | 415.043 ms | 7.168 ms | 98.3% | 1,020.404 ms | 614.001 ms |

Both cases exceeded the local 80% CPU frame reduction goal. Size seeding and
shared arrays alone produced p95 values of 4.996 ms and 6.781 ms; the final cache
implementation keeps startup costs close to those results while reusing filename
metrics across subsequent actions and removing folder-sized redraw work.

Details remains the control: its startup CPU frame p95 changed from 5.189 to
5.231 ms at 1,000 entries and from 5.317 to 5.584 ms at 10,000 entries. Its final
startup medians were 409.319 and 614.081 ms, close to Large Icons. Remaining
end-to-end startup and navigation costs principally involve shared application
initialization and directory loading, outside this optimization's scope.

| Large Icons action | Entries | Median before | After | Reduction |
|---|---:|---:|---:|---:|
| Back | 1,000 | 61.908 ms | 30.366 ms | 51.0% |
| Back | 10,000 | 517.710 ms | 236.593 ms | 54.3% |
| Up | 1,000 | 60.900 ms | 31.496 ms | 48.3% |
| Up | 10,000 | 516.108 ms | 236.089 ms | 54.3% |
| New tab | 1,000 | 70.728 ms | 34.894 ms | 50.7% |
| New tab | 10,000 | 522.928 ms | 239.510 ms | 54.2% |
| Unchanged Refresh | 1,000 | 43.318 ms | 38.492 ms | 11.1% |
| Unchanged Refresh | 10,000 | 244.556 ms | 236.473 ms | 3.3% |

Full-preset scrolling uses the same 120 production wheel events over five seconds.
Final Large Icons frame work stays nearly independent of folder size:

| Entries | CPU frame p95 down | CPU frame p95 up | Submission-interval p95 down | Submission-interval p95 up |
|---|---:|---:|---:|---:|
| 100 | 2.639 ms | 2.568 ms | 9.233 ms | 9.240 ms |
| 1,000 | 2.616 ms | 2.608 ms | 9.131 ms | 9.153 ms |
| 10,000 | 2.729 ms | 2.706 ms | 9.210 ms | 9.217 ms |

Against the clean original baseline, 10,000-entry scrolling CPU frame p95 fell
from 3.893 to 2.729 ms downward (1.164 ms, 29.9%) and from 4.089 to 2.706 ms
upward (1.383 ms, 33.8%). Submission-interval p95 fell from 10.362 to 9.210 ms
downward (11.1%) and from 10.732 to 9.217 ms upward (14.1%). Renderer submission
remained approximately 0.085â€“0.087 ms at p95; this optimization primarily reduces
CPU scene construction rather than renderer submission.

The final full matrix passed all 46 startup, Back, Up, new-tab, Refresh, and
scrolling cases across both views and all applicable fixture sizes: 1,380 measured
samples, with no errors or skips. The preserved original startup baseline is
`target/performance/run-1791475314508559800-40628`; original navigation runs use
`target/performance-large-icons-before`, the intermediate build uses
`target/performance-large-icons-stage`, and final runs use
`target/performance-large-icons-after`.

The original executable was retained for every baseline case. Scrolling workers
whose lifetimes overlapped compilation/test CPU activity were repeated afterward
with that executable and three fresh warm-ups per affected case. Exactly 329
worker repetitions, including warm-ups, were replaced; unaffected samples and
original raw outputs remain preserved. Measurements still use empty application
caches and do not flush filesystem caches. Source requests/results and the
cleanup record live under `target/performance-large-icons-before/repeat-clean-*`.

Combined before/after summaries and comparisons live under
`target/performance-large-icons-comparison`. They contain 46 matching cases,
1,380 measured samples per revision, and no incompatible environment fields.
`all-metrics.md` includes absolute and percentage changes for median/p95 action
latency, CPU frame work, renderer submission, and submission intervals. Separate
comparisons retain the intermediate size-seeding build. Original run summaries
retain commit/dirty status and environment metadata; source directories are listed
in `sources.json`. Compare the combined summaries with:

```sh
target/release/explorer-bench compare target/performance-large-icons-comparison/before target/performance-large-icons-comparison/after
```

Final regression validation passed the complete quick preset: 54 real-window UI
cases with five measured repetitions each (270 samples), and four representative
directory-loading Criterion cases. There were no errors or skips. Its report is
`target/performance-large-icons-quick/run-1791484601748565600-42884/report.md`;
quick-run tail estimates remain exploratory.

Locked checks with all targets and benchmark features, the check without benchmark
features, and all-target tests passed. Library tests reported 2,256 passed and six
existing ignored tests; all eight Criterion suites passed their test-mode smoke
runs. The four focused vendored GPUI list tests also passed. Tests cover exact
supplied-size geometry and distant offsets, viewport-bounded construction at
10,000 entries, shared arrays, measurement reuse/LRU eviction, invalidation,
resizing, mixed/Unicode/long names, selection/reveal, rename, and deletion.
Desktop runs additionally checked production navigation, sorting, search,
selection, tabs, wheel dispatch, thumbnails, and all supported hover previews.

macOS and Linux graphical desktops were unavailable. Real-window validation on
those platforms remains outstanding. Steady viewport tile/text construction and
first-use filename measurement/row packing remain within Large Icons; shared
initialization, directory loading, and video performance were not optimized.

## Individual Criterion suites

The recursive-search benchmark suite measures scanning, cached filtering,
metadata materialization, cached and uncached full searches, and cancellation.
The navigation-pipeline benchmark measures directory entry loading for a small
Documents-like folder and empty/100/1,000/10,000-entry mixed folders, with hidden
entries both shown and hidden. The image-thumbnail benchmark
measures cold thumbnail extraction for large raster/SVG/TIFF files and parallel
JPEG batch extraction. The image-viewer benchmark measures native-resolution
opens, deferred ICC correction, and `RenderImage` construction. The properties
benchmark measures the initial Properties snapshot, full recursive totals and
uncached inline folder sizes separately.

Run it with:

```sh
cargo bench --features benchmarks --bench recursive_search
cargo bench --features benchmarks --bench navigation_pipeline
cargo bench --features benchmarks --bench image_thumbnails
cargo bench --features benchmarks --bench video_thumbnails
cargo bench --features benchmarks --bench image_viewer
cargo bench --features benchmarks --bench properties
cargo bench --features benchmarks --bench resumable_copy
```

The first run creates a deterministic 25,000-file fixture under
`target/recursive-search-benchmark-v3`. Save a baseline before changing the
pipeline and compare against it:

```sh
cargo bench --features benchmarks --bench recursive_search -- --save-baseline before
cargo bench --features benchmarks --bench recursive_search -- --baseline before
```

### Indexed recursive search

Set `EXPLORER_INDEX_BENCH_COUNT` to `100000`, `1000000`, or `10000000` to
enable the synthetic SQLite fixture. The largest size can use over a gigabyte
of temporary storage. In PowerShell, run

```powershell
$env:EXPLORER_INDEX_BENCH_COUNT = '1000000'
cargo bench --locked --features benchmarks --bench recursive_search -- recursive_search/indexed
Remove-Item Env:EXPLORER_INDEX_BENCH_COUNT
```

For a single debug measurement, run
`cargo test --locked --lib search_index::benchmark::measure_index -- --ignored --nocapture`.
It defaults to 100,000 entries. The fixture prints build time and database
bytes and creates physical files for the first page of matches. Remaining
results are synthetic IDs. The timings measure the query engine up to the
first verified page and through full ID collection. They exclude directory
enumeration, the UI debounce, drawing, and operations on all matched files.

#### Background index checks

Run `cargo test --locked --lib search_index::benchmark::measure_reconciliation -- --ignored --nocapture`
with `EXPLORER_INDEX_BENCH_COUNT` unset for a physical tree of 65,537 files
in one subfolder plus a searchable file at the root. This exceeds the live
event batch limit. Each trial repeatedly searches the published index for
the root file, with a 5 ms delay between queries. Setup and file renames
are outside the timed region.

One Windows debug run on 2026-12-14 gave the following results.

| Operation | Elapsed | Entry writes | Peak working set | Search p95 |
|---|---:|---:|---:|---:|
| Discover new subtree | 1.675 s | 65,538 | 47.9 MiB | 2.80 ms |
| Check unchanged tree | 0.293 s | 0 | 48.0 MiB | 4.95 ms |
| Check after 655 renames | 0.581 s | 1,310 | 48.6 MiB | 3.44 ms |
| Full rebuild | 2.152 s | 65,539 | 61.4 MiB | 10.68 ms |
| Remove missing subtree | 1.426 s | 65,538 | 49.1 MiB | 2.66 ms |

Entry writes count logical inserts, updates and deletes. A rename counts
twice. The test prints timings and write counts. Working set was sampled
separately from the test process using PowerShell `Get-Process` and
`WorkingSet64` during each trial. Trials shared a warm filesystem cache.
Results depend on the storage device, directory layout and other activity.

The navigation benchmark creates its fixture under
`target/navigation-pipeline-benchmark-v1`.

The image-thumbnail benchmark measures isolated Catmull-Rom RGBA resizing,
ready-for-display extraction at 128px and 400px, QOI disk-cache encoding and
decoding, batched cache writes with manifest persistence, full cache generation,
mixed-folder time-to-ready, queue cancellation, and parallel JPEG batches.
Fixtures cover opaque and transparent PNG, JPEG
(including 12MP), uncompressed/Deflate/LZW TIFF up to 48MP, pathological wide
TIFF, WebP, and SVG under `target/image-thumbnails-benchmark-v6`.

The video-thumbnail benchmark measures uncached sub-second, ordinary, long,
long-GOP Matroska, and malformed video thumbnails, the 20-frame Properties
strip, and Alt-hover time to first frame. The two 24-video batches measure
repeated ordinary MP4 extraction and the mixed grid above with distinct paths.
Both use the production local video worker limit. Fixtures live under
`target/video-thumbnails-benchmark-v2`. Put `ffmpeg` and `ffprobe` on `PATH`.

Set `EXPLORER_VIDEO_THUMBNAIL_BENCH_DIR` to include an optional real video
directory in the same benchmark run:

```sh
EXPLORER_VIDEO_THUMBNAIL_BENCH_DIR=/path/to/videos \
  cargo bench --profile release --features benchmarks --bench video_thumbnails
```

The image-viewer benchmark compares ICC-tagged native opens with synchronous
ICC, deferred first-ready opens, and ICC ignored; it also measures no-ICC native
opens, deferred ICC correction plus corrected `RenderImage` construction, and
`RenderImage` construction alone. Fixtures cover PNG, JPEG, TIFF, WebP, SVG,
and Display P3 ICC-tagged PNG/JPEG under `target/image-viewer-benchmark-v1`.

```sh
cargo bench --features benchmarks --bench image_viewer
```

Use the release profile when comparing shipped application performance:

```sh
cargo bench --profile release --features benchmarks --bench image_thumbnails
cargo bench --profile release --features benchmarks --bench video_thumbnails
```

The properties benchmark creates a deterministic large directory fixture under
`target/properties-benchmark-v1`. It also compares full Properties and inline
scans of empty, small, flat and deeply nested folders in a temporary directory.
Fixture creation is outside the timed part of each benchmark.

The resumable-copy benchmark creates deterministic large-file, many-small-file,
same-size edit, shifted insert, and cancel/resume fixtures under
`target/resumable-copy-benchmark-v1`. Fixture setup, destination checks, undo
backup removal, and output deletion are outside the timed intervals. Each case
sets optional read-back explicitly.

## Local copy throughput

Use the `copy-throughput` subcommand for storage comparisons. Pass existing,
writable directories on the source and destination volumes. The runner generates
a 4 GiB file, a nested tree of 10,000 4 KiB files, and a mixed tree of 128 files
between 4 KiB and 16 MiB. It creates and removes its own scratch directories
and needs free space for one source and one destination of the largest case.

```powershell
cargo build --locked --release --features benchmarks --bin explorer-bench
target/release/explorer-bench copy-throughput --source-root C:/scratch --destination-root D:/scratch > copy-cross-drive.json
target/release/explorer-bench copy-throughput --source-root C:/scratch --destination-root D:/scratch --case large --buffer-kib 1024 --compare-buffer-kib 32 > copy-buffer-comparison.json
target/release/explorer-bench copy-throughput --source-root C:/scratch --destination-root C:/scratch --case large --buffer-kib 256 --app-only > copy-buffer-256.json
target/release/explorer-bench copy-throughput --source-root C:/scratch --destination-root C:/scratch --case large --diagnostics 2> copy-stages.log
cargo bench --locked --features benchmarks --bench resumable_copy -- --test
```

The benchmark times paste planning and execution through destination
finalization. Explorer uses normal durability with optional read-back disabled.
On Windows it alternates Explorer with a headless Shell copy through
`IFileOperation` and checks for aborted operations. Each engine makes one
warm-up copy and seven measured copies per workload by default. JSON includes
each duration, median MiB/s and files/s for measured copies, scratch paths, and
experiment settings. OS filesystem caching is managed by the host. Compare
reports from the same machine, drive pair, and build profile. After each timed
copy, the runner checks the file count, relative paths, file types, lengths,
modification times, read-only flags and every byte. Use filesystems with
compatible timestamp precision. These checks warm the filesystem cache.
For the app, `preparation_ms` and `first_bytes_ms` measure time from the start
of planning through preparation and through the first positive progress
report, respectively. Both are included in `elapsed_ms`. The runner also
counts progress callbacks. A separate desktop paste includes the window
and clipboard path.
[Windows Shell API documentation](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ifileoperation-performoperations)

Use `--case large|small|mixed` for a single workload and `--samples N` to change
the sample count. Use `--buffer-kib 32|256|1024|4096`, `--batch-progress`, or
`--workers 1|4|8` to sweep one variable while holding the others fixed.
`--compare-buffer-kib` adds an Explorer control to each round on the same
fixture, using the requested buffer size. This helps compare buffer sizes
when drive throughput varies from run to run. Add `--compare-unbatched` with
`--batch-progress` to compare batched and unbatched progress in the same run.
Explicit `--buffer-kib` or `--batch-progress` options select the previous
buffered writer for that engine. Leave both unset and pass
`--compare-buffer-kib 32` to interleave the default transfer with the old
writer using the same folder planner. Use `--diagnostics` separately to log
directory creation, transfer method, writing, flush, metadata and publication.
A fallback can log multiple methods for one file. Worker timings overlap.
Keep diagnostics off when collecting throughput numbers.

### How new files are copied

For a new destination without a saved partial, the first choice is a
filesystem clone. macOS tries `fclonefileat`, Linux tries `FICLONE`, and
Windows tries duplicate extents on volumes advertising block refcounting.
Windows copies any unaligned tail separately. Report clones separately
from physical transfers. Their logical MiB/s can exceed device bandwidth.

On conventional filesystems Linux uses bounded `copy_file_range` requests.
For large files macOS can use `fcopyfile` and Windows can use unbuffered
`CopyFile2`. The portable loop uses up to 1 MiB per active file. Replacements,
resumes and copy-based moves retain their existing checks. A fresh copy
still waits for its normal flush and publishes the partial after metadata
and any requested read-back. The worker cap remains 16.

### Native copy measurements, 2026-12-24

The starting release was `a28da57`. The host ran Windows 11 Pro build 26300
on a Ryzen 9 9950X3D. The three NTFS volumes were on separate physical drives.
C: was a Crucial CT4000T705SSD3 NVMe drive with about 335 GiB free, D: a
Sabrent Rocket Q NVMe drive with 172 GiB free and H: a Seagate ST8000DM004
SATA hard drive with 5.2 TiB free. Caches were OS-managed. Security and
indexing settings stayed unchanged. Normal durability was on and optional
read-back was off. None of these results used a block clone.

#### Choosing the Windows transfer method

A separate 1 GiB screen rotated five strategies over three rounds. Each
time includes the final flush. SHA-256 was checked afterwards. Median times
in milliseconds were as follows.

| Destination from C: | 32 KiB | 1 MiB | Overlapped 1 MiB | Buffered CopyFile2 | Unbuffered CopyFile2 |
| --- | ---: | ---: | ---: | ---: | ---: |
| C: | 2,504 | 2,456 | 2,390 | 1,609 | 1,236 |
| D: | 924 | 802 | 769 | 706 | 451 |

Kernel file tracing was denied on this host, so Windows Explorer's exact
flush policy remains unconfirmed. The app keeps its existing flush before
publication. Windows cancellation probes found that stopping CopyFile2
could delete the destination. Pausing retained a restart record and
speculative bytes. The app restores the beginning from the source and trims
to the reported prefix. The resume test checks the prefix and verifies the
completed file.

#### Comparing the writers

An intermediate release build alternated the new transfer, the 32 KiB
control and headless `IFileOperation` on each fixture. Use
`--compare-buffer-kib 32` with no other tuning. One warm-up preceded seven
measured rounds. The two app paths shared the new planner. Subsequent changes
added a source-change check, cancellation handling and diagnostics. Builds
and unit tests ran during part of this screen. Treat these numbers as a
comparison of transfer strategies. Use the desktop results for comparisons
with Windows Explorer.

| Route | Data | New median (range), ms | 32 KiB median, ms | Shell median, ms | Wins vs 32 KiB | Wins vs Shell |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| C: → C: | 4 GiB | 5,862 (5,232–10,437) | 8,224 | 5,548 | 5/7 | 4/7 |
| C: → D: | 4 GiB | 3,735 (1,543–10,557) | 8,183 | 16,421 | 6/7 | 7/7 |
| C: → C: | Mixed | 894 (641–1,167) | 940 | 729 | 6/7 | 1/7 |
| C: → D: | Mixed | 342 (335–9,956) | 347 | 573 | 4/7 | 6/7 |

A 4 GiB transfer produced 4,106 app progress events, down from 131,082.
Mixed-tree medians differed by only 46 ms and 5 ms between writers. The
9,956 ms cross-drive outlier makes a general mixed-tree speedup uncertain.
The separate headless results and the earlier desktop trials both show
substantial variability on these drives.

Separate 4 GiB diagnostic runs logged `copyfile2` on both routes. On C: the
write took 3,582 ms and the flush took 2.55 ms. On D: the write took
1,558 ms and the flush took 0.96 ms. Metadata plus publication took less
than 2 ms on each. These are single observations outside the timed series.

#### Hard-drive check

The starting release copied the mixed tree on H: in 14.81 s after one
warm-up. Direct I/O for the 16 MiB files regressed that workload. A screen
with one warm-up and one measured run at each worker count took 28.33 s
with one worker, 30.35 s with four, 34.44 s with eight and 35.65 s with 16.

Windows now queries the [device seek penalty](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ns-winioctl-device_seek_penalty_descriptor)
on the actual mounts before using direct I/O. If either reports a seek
penalty, files of at least 1 MiB use cached 32 KiB transfers after checking
clone support. Diagnostics on H: confirmed 64 files on that path and 64 on
the small-file path. The worker limit stayed unchanged.

On the final release build, H: → H: took 13.15 s at the median against
13.60 s for the control. The three paired times in seconds were 13.15/13.60,
13.35/13.70 and 12.92/13.59 after warm-ups of 23.25/13.52. This addresses
the regression on the tested hard drive. The short run cannot establish a
speedup for other drives.

#### Desktop pastes

The desktop harness placed one file or one folder on the clipboard,
verified the destination window and timed Ctrl+V until all expected files
had the final names and lengths and could be opened exclusively. It polled
every 25 ms for single files and the mixed tree, and every 150 ms for the
small tree. This includes completion detection and opening every output
file. UI repaint time was not measured separately. Relative paths, SHA-256
and last-write times (within two seconds) were checked after each paste.
Each new paste started with an empty destination. Order alternated after a
warm-up pair. An interrupted sequence lost focus before a paste and was
discarded. Compilation overlapped parts of the session. The results include
outliers and describe a working desktop with OS-managed caches.

The starting release had one verified paste per case. The app and Windows
Explorer took 11.60/11.90 s on C: and 2.64/1.57 s across drives for 4 GiB.
The 10,000-file tree took 11.93/31.59 s and 8.17/22.39 s respectively.
The mixed tree took 1.09/0.71 s and 0.40/0.57 s. Single observations are
insufficient to estimate a before/after speedup. In particular, the app
already had a lead on small files.

The release series used the new copy engine. The single-file and small-tree
runs preceded the Windows seek-penalty check. The mixed-tree run included
it. Both NVMe drives reported no seek penalty. Each entry below gives the
median and full range in milliseconds for seven measured pairs.

| Route | Data | App, ms | Windows Explorer, ms | App wins |
| --- | --- | ---: | ---: | ---: |
| C: → C: | 4 GiB | 4843.7 (3795.7–10102.3) | 5807.3 (3647.4–9011.9) | 4/7 |
| C: → D: | 4 GiB | 1597.8 (1538.3–11277.7) | 1514.6 (1247.2–5838.3) | 2/7 |
| C: → C: | 10,000 files | 8909.8 (8628.6–17761.3) | 27199.0 (27037.0–52889.6) | 7/7 |
| C: → D: | 10,000 files | 7802.2 (7649.6–7857.8) | 21610.6 (21228.9–21726.0) | 7/7 |
| C: → C: | Mixed | 709.1 (256.0–1167.7) | 631.1 (605.3–636.1) | 3/7 |
| C: → D: | Mixed | 381.5 (369.3–403.0) | 578.8 (567.0–585.6) | 7/7 |
| C: → C: | 4 KiB | 34.5 (33.1–34.7) | 59.3 (58.3–69.0) | 7/7 |
| C: → D: | 4 KiB | 42.5 (33.3–44.0) | 58.5 (44.1–70.7) | 7/7 |

The app led all pairs for the small-file trees and the cross-drive mixed
tree. The same-drive 4 GiB median favoured the app but only four pairs did.
Windows Explorer led the cross-drive 4 GiB and same-drive mixed medians.
The 4 KiB differences are near the polling interval. Single-file copies
across drives and the variability of same-drive mixed writes remain the
main areas to investigate.

In a separate session the final build lost both 4 GiB checks. After one
warm-up, the app and Windows Explorer took 3.01/1.00 s on C: and 1.54/1.00 s
across drives. Warm-ups took 4.10/1.26 s and 1.53/1.23 s respectively.
The same-drive lead in the seven-pair series did not reproduce.

Final-build diagnostics selected CopyFile2 for all 32 large members of
each NVMe mixed tree. Separate headless 10,000-file samples took 16.79 s
and 7.27 s. Preparation took 12.8 and 11.1 ms, with first reported bytes
at 59.4 and 46.4 ms. Further scan parallelism would have had little effect
on these totals.

<details>
<summary>Warm-up and individual desktop paste times in milliseconds</summary>

| Route | Data | Engine | Warm-up | Measured rounds 1–7 |
| --- | --- | --- | ---: | --- |
| C: → C: | 4 GiB | App | 23563.8 | 6410.8, 4357.6, 4843.7, 7792.9, 10102.3, 4282.6, 3795.7 |
| C: → C: | 4 GiB | Windows | 23168.1 | 9011.9, 8178.8, 6391.2, 4606.3, 5807.3, 3647.4, 4764.2 |
| C: → D: | 4 GiB | App | 1561.0 | 1597.8, 1565.4, 1538.3, 11277.7, 1542.1, 4697.6, 1604.9 |
| C: → D: | 4 GiB | Windows | 1265.5 | 1247.2, 5838.3, 1514.6, 1351.7, 1313.4, 1537.9, 1782.4 |
| C: → C: | 10,000 files | App | 9108.8 | 8909.8, 8883.7, 9585.9, 8920.2, 8628.6, 17761.3, 8815.2 |
| C: → C: | 10,000 files | Windows | 27237.4 | 27073.2, 27045.8, 27037.0, 27199.0, 30316.8, 52889.6, 31270.9 |
| C: → D: | 10,000 files | App | 7890.6 | 7649.6, 7835.2, 7727.6, 7857.8, 7852.6, 7723.3, 7802.2 |
| C: → D: | 10,000 files | Windows | 23107.8 | 21228.9, 21610.6, 21631.7, 21726.0, 21557.5, 21619.0, 21518.3 |
| C: → C: | Mixed | App | 324.5 | 259.4, 256.0, 439.3, 1167.7, 1110.7, 713.9, 709.1 |
| C: → C: | Mixed | Windows | 682.6 | 631.1, 632.1, 632.3, 606.5, 605.3, 607.6, 636.1 |
| C: → D: | Mixed | App | 383.4 | 370.0, 403.0, 386.5, 381.3, 381.5, 369.3, 395.4 |
| C: → D: | Mixed | Windows | 602.8 | 585.5, 567.0, 585.6, 578.8, 578.8, 574.6, 569.6 |
| C: → C: | 4 KiB | App | 33.4 | 34.5, 34.7, 33.1, 34.6, 34.5, 33.3, 33.2 |
| C: → C: | 4 KiB | Windows | 74.2 | 59.3, 67.9, 58.8, 68.9, 58.8, 69.0, 58.3 |
| C: → D: | 4 KiB | App | 34.2 | 33.3, 33.4, 42.7, 42.7, 42.5, 44.0, 41.7 |
| C: → D: | 4 KiB | Windows | 58.6 | 44.4, 70.7, 44.1, 70.4, 58.5, 69.7, 58.2 |

</details>

#### Coverage and limits

- Windows passed `cargo check --locked`, the all-targets check with
  `benchmarks`, 2,633 tests with nine ignored on `cargo test --locked --all-targets`
  and 127 copy-related tests with `benchmarks`. The desktop trials exercised
  paste. Drag, conflict choices, pause, cancellation, termination, resume,
  undo and move safeguards were covered by automated tests. All 12
  `resumable_copy` Criterion smoke cases passed.
- Ubuntu 24.04 under WSL passed 123 copy-related tests. A diagnostic mixed
  tree used `copy_file_range` for all 128 files on ext4 and switched to
  buffered transfers for all 128 from ext4 to tmpfs. Both passed validation.
  Linux release throughput was not measured.
- The isolated macOS transfer module type-checked for Apple silicon.
  No macOS runtime, ReFS volume or reflink-capable Linux mount was available.
  Successful native clones need verification on those filesystems. Check
  method logs and confirm independent edits and deletion on each.
- Reverse-direction NVMe transfers, separate volumes on a single physical
  drive, cold-cache runs, sustained unverified back-to-back pastes and
  dedicated CPU, memory and pause-latency comparisons remain unmeasured.

### Windows measurements, 2026-12-10

The test host ran Windows build 26300 with NTFS on two NVMe drives (C: and D:)
and a SATA hard drive (H:). The pre-change baseline used the standard release
build, with optional read-back disabled for comparison. The buffer trials
used an optimized build with ThinLTO and compared settings within that build.
Each baseline median uses seven samples after one warm-up. Raw reports for
this run are under `target/copy-throughput-runs`. The baseline files start
with `baseline-nvme-` and `baseline-hdd-mixed`. The interleaved trials start
with `paired-` and `combined-`, and the desktop recordings are in
`ui-both.json`.

| Baseline workload | Explorer | Windows Shell |
| --- | ---: | ---: |
| C: â†’ C:, 4 GiB | 728 MiB/s | 3,221 MiB/s |
| C: â†’ C:, small tree | 571 files/s | 314 files/s |
| C: â†’ C:, mixed tree | 870 MiB/s | 981 MiB/s |
| C: â†’ D:, 4 GiB | 274 MiB/s | 515 MiB/s |
| C: â†’ D:, small tree | 1,125 files/s | 278 files/s |
| C: â†’ D:, mixed tree | 1,755 MiB/s | 845 MiB/s |
| H: â†’ H:, mixed tree | 52 MiB/s | 1,192 MiB/s |

In three-sample buffer screens, C: â†’ C: measured 446, 542, 652, and
681 MiB/s at 32 KiB, 256 KiB, 1 MiB, and 4 MiB. D: â†’ D: measured
144, 275, 264, and 304 MiB/s at the same settings. On C:, batching progress
with the 32 KiB buffer reduced callback counts from 131,082 to about 90
and measured 589 MiB/s in a separate run.

The HDD mixed-tree worker sweep measured 44, 46, 48, and 48 MiB/s at
1, 4, 8, and the host's default 16 workers. The application keeps its existing
worker policy.

Follow-up runs rotated the candidate and unbatched 32 KiB control through the
same fixture, with a Shell reference where shown. The individual 256 KiB and
4 MiB buffer screens, the HDD runs, and the first combined screen had three
measured samples per engine. Other rows had seven. Changes compare median
throughput.

| Interleaved workload | Candidate | Candidate MiB/s | Control MiB/s | Shell MiB/s | Change |
| --- | --- | ---: | ---: | ---: | ---: |
| C: â†’ C:, 4 GiB | 256 KiB | 563 | 546 | â€” | +3% |
| C: â†’ C:, 4 GiB | 1 MiB | 605 | 713 | 2,885 | âˆ’15% |
| C: â†’ C:, 4 GiB | 4 MiB | 745 | 693 | â€” | +8% |
| C: â†’ D:, 4 GiB | 1 MiB | 441 | 374 | 358 | +18% |
| C: â†’ C:, mixed tree | 1 MiB | 687 | 760 | 948 | âˆ’10% |
| C: â†’ D:, mixed tree | 1 MiB | 799 | 795 | 971 | +1% |
| H: â†’ H:, mixed tree | 1 MiB | 37 | 49 | â€” | âˆ’24% |
| C: â†’ C:, 4 GiB | 32 KiB with batching | 959 | 887 | 3,965 | +8% |
| C: â†’ C:, 4 GiB | 4 MiB with batching, three-sample screen | 780 | 704 | â€” | +11% |
| C: â†’ C:, 4 GiB | 4 MiB with batching, repeat | 955 | 904 | â€” | +6% |
| C: â†’ D:, 4 GiB | 4 MiB with batching | 796 | 690 | â€” | +15% |
| C: â†’ C:, mixed tree | 4 MiB with batching | 732 | 727 | â€” | +1% |
| H: â†’ H:, mixed tree | 4 MiB with batching | 38 | 47 | â€” | âˆ’20% |

The 1 MiB trial won five of seven large-file rounds on each NVMe drive pair.
Timing spread was large enough to reverse the same-drive median, and the
mixed-tree results fell on both the same-drive NVMe and HDD. The paired
256 KiB and 4 MiB trials fell short of the 10% improvement threshold.
Batching alone reduced the median 4 GiB callback count from 131,082 to 87.

The December 10 build shipped the new optional read-back default and retained its 32 KiB
buffer, progress cadence, and worker policy. The combined change fell below
the threshold in the same-drive repeat and slowed the HDD mixed tree in all
three measured pairs. In a 30-sample Criterion comparison on C: with normal
durability, the 32 MiB fresh-copy estimate rose from 532 MiB/s with read-back
to 635 MiB/s without it, a 19% throughput increase. The Windows Shell
comparisons disable optional Explorer read-back.

The 90% large-file target was missed on C: â†’ C:. The final-settings controls
measured 887 MiB/s against 3,965 MiB/s from Shell, or 22% of Shell throughput.
On C: â†’ D:, the control measured 374 MiB/s against 358 MiB/s from Shell in the
interleaved buffer trial. The pre-change trial on those drives measured 53% of
Shell throughput with the same verification and buffer settings, showing
substantial run-to-run variation on that route.

Stage diagnostics on C: measured 3.20 s writing and 4.95 s flushing at
32 KiB, compared with 2.25 s writing and 4.94 s flushing at 256 KiB.
The cross-drive 32 KiB diagnostic measured 2.07 s writing and 6.05 s
flushing. Setting the final length took 66â€“91 ms across all three
samples. Metadata and the final rename took under 2 ms combined in each
sample. Explorer waits for its durability flush before publishing the
destination file.

#### Desktop comparison

Actual Ctrl+C and Ctrl+V copied the 4 GiB fixture in Windows Explorer and
Explorer. All four outputs matched the source SHA-256. Each timing is one
interactive paste through destination publication, measured during the wider
benchmark session.

| Drive pair | Explorer | Windows Explorer |
| --- | ---: | ---: |
| C: â†’ C: | 8.96 s | 2.55 s |
| C: â†’ D: | 63.10 s | 16.16 s |

#### Validation

- Windows `cargo test --locked --all-targets` passed 2,476 tests with six
  ignored. Coverage includes omitted and explicit settings, fresh copy
  read-back, cancel/resume, replacement and undo, cross-volume moves, and
  progress reaching 100% after publication. Correctness tests check bytes
  independently of throughput runs. All 12 Criterion smoke cases passed.
- Ubuntu 24.04 under WSL passed 102 copy-related library tests with the
  benchmark feature enabled. Linux desktop and throughput checks were outside
  this run.
- The macOS ARM64 cross-check got past the native C dependencies with Zig.
  It stopped at `gpui_media`, which generates its macOS SDK bindings on a
  macOS build host. macOS runtime validation remains outstanding.

## Archive extraction

The archive-extraction suite measures one large file, many small files, and
many medium files through the same planning and execution pipeline used by the
application. It also compares AR, ZIP, and compressed TAR extraction and
isolates listing, planning, and progress-publication stages. Fixtures live
under `target/archive-extraction-benchmark-v2`.

```sh
cargo bench --features benchmarks --bench archive_extraction
cargo bench --features benchmarks --bench archive_extraction -- --save-baseline before
cargo bench --features benchmarks --bench archive_extraction -- --baseline before
```

Runtime diagnostics are JSONL on stderr:

```sh
cargo run -- --debug=archive
cargo run -- --debug=archive-verbose
```

Summary mode redacts archive and entry paths. Verbose mode additionally emits
path-bearing `slow_entry` records.
