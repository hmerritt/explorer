use super::super::protocol_tests::{faults, server};
use super::*;

fn edit(dir: &Path) -> (Arc<Edit>, mpsc::UnboundedReceiver<Command>) {
    fs::create_dir(dir.join("file")).unwrap();
    let remote = RemoteLocation::parse("sftp://user@edits.invalid/project%20notes.txt").unwrap();
    let key = endpoint(&remote.site).unwrap();
    Edit::new(dir.to_owned(), remote, key, SftpSettings::default()).unwrap()
}

fn digest(bytes: &[u8]) -> Fingerprint {
    Sha256::digest(bytes).into()
}

#[test]
fn edits_overwrite_changes_before_and_during_upload_and_reconcile_lost_replies() {
    remote_fs::runtime().block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("project notes.txt");
        fs::write(&file, b"original").unwrap();
        let (edit, _) = edit(dir.path());
        let faults = faults();
        let session = server(root.path(), faults.clone()).await;
        let mut saved = None;
        edit.download_from(&session, &mut saved).await.unwrap();
        assert_eq!(fs::read(&edit.local).unwrap(), b"original");
        assert_eq!(faults.written.load(Ordering::Relaxed), 0);

        fs::write(&file, b"another writer").unwrap();
        let data = vec![0xff; 32000];
        fs::write(&edit.local, &data).unwrap();
        *faults.change_during_write.lock().unwrap() = Some(file.clone());
        faults.lose_rename_reply.store(true, Ordering::Relaxed);
        let mut saved = saved.unwrap();
        let hash = digest(&data);
        let result = edit.publish(&session, &mut saved, &edit.local, hash).await;
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::ConnectionReset);
        assert_eq!(fs::read(&file).unwrap(), data);
        assert_eq!(saved.publishing, Some(hash));
        edit.publish(&session, &mut saved, &edit.local, hash)
            .await
            .unwrap();
        assert_eq!(faults.written.load(Ordering::Relaxed), data.len() as u64);
        assert_eq!(saved.synced, hash);
        assert_eq!(saved.publishing, None);
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);

        fs::write(&edit.local, b"").unwrap();
        edit.publish(&session, &mut saved, &edit.local, digest(b""))
            .await
            .unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"");
    });
}

#[test]
fn unsafe_replacement_never_truncates_or_recreates_the_target() {
    remote_fs::runtime().block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("project notes.txt");
        fs::write(&file, b"original").unwrap();
        let (edit, _) = edit(dir.path());
        let faults = faults();
        faults.atomic_rename.store(false, Ordering::Relaxed);
        let session = server(root.path(), faults.clone()).await;
        let mut saved = None;
        edit.download_from(&session, &mut saved).await.unwrap();
        fs::write(&edit.local, b"my changes").unwrap();
        let mut saved = saved.unwrap();
        let hash = digest(b"my changes");
        assert_eq!(
            edit.publish(&session, &mut saved, &edit.local, hash)
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(faults.written.load(Ordering::Relaxed), 0);
        faults.atomic_rename.store(true, Ordering::Relaxed);
        let session = server(root.path(), faults.clone()).await;
        faults.fail_close.store(true, Ordering::Relaxed);
        assert!(
            edit.publish(&session, &mut saved, &edit.local, hash)
                .await
                .is_err()
        );
        assert_eq!(fs::read(&file).unwrap(), b"original");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        faults.fail_close.store(false, Ordering::Relaxed);
        fs::remove_file(&file).unwrap();
        assert!(
            edit.publish(&session, &mut saved, &edit.local, hash)
                .await
                .is_err()
        );
        assert!(!file.exists());
        fs::create_dir(&file).unwrap();
        assert!(
            edit.publish(&session, &mut saved, &edit.local, hash)
                .await
                .is_err()
        );
        assert!(file.is_dir());
        assert_eq!(fs::read(&edit.local).unwrap(), b"my changes");
        assert_eq!(saved.synced, digest(b"original"));
    });
}

#[test]
fn watch_tracks_editor_replacements_and_leaves_save_as_alone() {
    remote_fs::runtime().block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("project notes.txt");
        fs::write(&file, b"original").unwrap();
        let (edit, rx) = edit(dir.path());
        let faults = faults();
        let mut session = server(root.path(), faults.clone()).await;
        session.endpoint = Some(edit.endpoint.clone());
        let session = Arc::new(session);
        for lane in 1..=2 {
            remote_fs::install_test_session(&edit.target.site, lane, session.clone());
        }
        let worker = tokio::spawn(edit.clone().run(rx, None));
        let open = || async {
            let (tx, rx) = oneshot::channel();
            edit.commands.send(Command::Open(tx)).unwrap();
            tokio::time::timeout(Duration::from_secs(5), rx)
                .await
                .unwrap()
                .unwrap()
                .unwrap()
        };
        let prepared = open().await;
        assert_eq!(prepared.path, edit.local);
        prepared.opened();
        let other = edit.local.with_file_name("save as.txt");
        fs::write(&other, b"keep me").unwrap();
        fs::write(&edit.local, b"original").unwrap();
        tokio::time::sleep(SETTLE * 2).await;
        assert_eq!(faults.written.load(Ordering::Relaxed), 0);
        assert!(!root.path().join("save as.txt").exists());

        let wait_for_upload = |expected: &'static [u8]| {
            let file = file.clone();
            async move {
                tokio::time::timeout(Duration::from_secs(6), async {
                    while fs::read(&file).unwrap() != expected {
                        tokio::time::sleep(Duration::from_millis(30)).await;
                    }
                })
                .await
                .unwrap();
            }
        };
        let temp = edit.local.with_file_name(".editor");
        fs::write(&temp, b"replaced").unwrap();
        fs::rename(&temp, &edit.local).unwrap();
        wait_for_upload(b"replaced").await;
        fs::write(&edit.local, b"quick save").unwrap();
        fs::write(&edit.local, b"last save").unwrap();
        let again = open().await;
        assert_eq!(again.path, edit.local);
        again.opened();
        wait_for_upload(b"last save").await;
        // The next save arrives after the first upload has started. The
        // in-flight snapshot must stay stable and the worker must send both.
        *faults.change_during_write.lock().unwrap() = Some(edit.local.clone());
        fs::write(&edit.local, b"start upload").unwrap();
        wait_for_upload(b"changed while uploading").await;
        fs::write(&file, b"fresh from remote").unwrap();
        open().await.opened();
        assert_eq!(fs::read(&edit.local).unwrap(), b"fresh from remote");
        edit.commands.send(Command::Stop).unwrap();
        tokio::time::timeout(Duration::from_secs(5), worker)
            .await
            .unwrap()
            .unwrap();
        assert!(!edit.local.exists());
        assert_eq!(fs::read(other).unwrap(), b"keep me");
        // A cancelled Open with picker should release its unused copy.
        let cancelled = tempfile::tempdir().unwrap();
        let (second, rx) = self::edit(cancelled.path());
        let worker = tokio::spawn(second.clone().run(rx, None));
        let (tx, rx) = oneshot::channel();
        second.commands.send(Command::Open(tx)).unwrap();
        drop(rx.await.unwrap().unwrap());
        worker.await.unwrap();
        assert!(!second.local.exists());
        for lane in 1..=2 {
            remote_fs::disconnect(&edit.target.site, lane).await;
        }
    });
}

#[test]
fn recovery_keeps_the_newest_unsent_file_and_waits_for_review() {
    remote_fs::runtime().block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let (edit, _) = edit(dir.path());
        let saved = Record {
            target: edit.target.clone(),
            endpoint: edit.endpoint.clone(),
            synced: digest(b"original"),
            publishing: Some(digest(b"older save")),
        };
        fs::write(&edit.local, b"newest save").unwrap();
        edit.persist(&saved).unwrap();
        let entries = Registry::default();
        recover(&entries, dir.path().to_owned()).unwrap();
        let recovered = entries.lock().unwrap().values().next().unwrap().clone();
        assert_eq!(recovered.job.data.lock().unwrap().state, State::Attention);
        assert!(!recovered.watching.load(Ordering::Acquire));
        assert_eq!(fs::read(&recovered.local).unwrap(), b"newest save");
        let (tx, rx) = oneshot::channel();
        recovered.commands.send(Command::Quit(tx)).unwrap();
        rx.await.unwrap();
        assert_eq!(fs::read(&recovered.local).unwrap(), b"newest save");
        edit.persist(&Record {
            synced: digest(b"newest save"),
            publishing: None,
            ..saved
        })
        .unwrap();
        let clean = Registry::default();
        recover(&clean, dir.path().to_owned()).unwrap();
        assert!(clean.lock().unwrap().is_empty());
        assert!(!edit.local.exists());
    });
}
