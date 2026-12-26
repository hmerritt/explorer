use super::scan;
use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::AtomicBool,
};
use windows::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;

#[test]
fn hold_files() {
    let Some(dir) = std::env::var_os("EXPLORER_LOCKSMITH_TEST_DIR") else {
        return;
    };
    let dir = PathBuf::from(dir);
    let _folder = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(dir.join("Reports"))
        .unwrap();
    let _file = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(dir.join("Reports/Q4/résumé.txt"))
        .unwrap();
    let _other = File::open(dir.join("Reports-old.txt")).unwrap();
    println!("LOCKSMITH_READY");
    let _ = std::io::stdin().read(&mut [0]);
}

#[test]
fn finds_open_folder_and_nested_file_and_only_ends_the_verified_process() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let root = dir.join("Reports");
    let file = root.join("Q4/résumé.txt");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, b"held").unwrap();
    fs::write(dir.join("Reports-old.txt"), b"sibling").unwrap();

    // Give the helper its own executable path. Explorer protects its own image.
    let exe = std::env::current_exe().unwrap();
    let helper = dir.join("locksmith-test.exe");
    if fs::hard_link(&exe, &helper).is_err() {
        fs::copy(&exe, &helper).unwrap();
    }
    let mut child = Command::new(helper)
        .args([
            "--exact",
            "explorer::file_locksmith::tests::hold_files",
            "--nocapture",
        ])
        .env("EXPLORER_LOCKSMITH_TEST_DIR", dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    assert!(
        (&mut out)
            .lines()
            .any(|l| l.unwrap().contains("LOCKSMITH_READY"))
    );
    let cancel = AtomicBool::new(false);
    let paths = [dir.join("reports"), file.clone(), root.clone()];
    let results = scan::scan(&paths, &cancel).unwrap();
    let row = results
        .rows
        .iter()
        .find(|r| r.id.pid == child.id())
        .expect("helper missing");
    assert!(row.files.contains(&file), "{:?}", row.files);
    assert!(row.files.contains(&root), "{:?}", row.files);
    assert_eq!(row.files.len(), 2);
    assert!(row.can_end);
    assert!(row.user.is_some());
    let mut stale = row.id;
    stale.created += 1;
    assert!(scan::end_task(stale, &paths, &cancel).is_err());
    assert!(scan::end_task(row.id, &[dir.join("absent")], &cancel).is_err());
    assert!(scan::running(row.id));
    scan::end_task(row.id, &paths, &cancel).unwrap();
    assert!(!child.wait().unwrap().success());
    assert!(!scan::running(row.id));
    assert!(File::open(&file).is_ok());
}

#[test]
fn elevation_preserves_spaces_unicode_and_trailing_backslashes() {
    let paths = [
        PathBuf::from(r"C:\"),
        PathBuf::from(r"D:\My Reports\日本語\Q4.xlsx"),
    ];
    assert_eq!(
        super::parameters(&paths),
        r#"--file-locksmith "C:\\" "D:\My Reports\日本語\Q4.xlsx""#
    );
}

#[test]
fn supports_real_local_selections_only() {
    assert!(super::eligible([
        Path::new(r"C:\Work\report.txt"),
        Path::new(r"\\?\C:\Work\folder")
    ]));
    assert!(!super::eligible([]));
    for path in [
        r"\\server\share\report",
        r"\\wsl$\Ubuntu\file",
        "trash:///",
        "ftp://server/file",
        "relative",
        "C:relative",
    ] {
        assert!(!super::eligible([Path::new(path)]), "{path}");
    }
}
