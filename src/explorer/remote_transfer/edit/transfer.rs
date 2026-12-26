use super::*;

impl Edit {
    fn remote(&self) -> Location {
        Location::Remote(self.target.clone())
    }

    fn item(
        &self,
        source: Location,
        destination: Location,
        partial: Location,
        metadata: Metadata,
    ) -> Item {
        let item = Item {
            source,
            destination,
            metadata,
            partial: Some(partial),
            target_seen: false,
            target_before: None,
            source_removed: false,
            completed: false,
            committing: false,
            skipped: false,
            resume_prefix: None,
        };
        let mut data = self.job.data.lock().unwrap();
        data.total = item.metadata.size;
        data.items = vec![item.clone()];
        data.planned = true;
        *self.job.progress.lock().unwrap() = TransferProgress::default();
        item
    }

    async fn session(&self, lane: usize) -> io::Result<Arc<Session>> {
        set_state(&self.job, State::Connecting, "Connecting");
        if endpoint(&self.target.site)? != self.endpoint {
            return Err(io::Error::other(
                "The SSH host, port or account changed. Review the site settings.",
            ));
        }
        let session = remote_fs::session(&self.target.site, lane).await?;
        if session.endpoint.as_ref() != Some(&self.endpoint) {
            return Err(io::Error::other(
                "The SFTP connection belongs to a different host or account.",
            ));
        }
        Ok(session)
    }

    async fn target_metadata(&self, session: &Session) -> io::Result<Metadata> {
        let meta = metadata(session, &self.remote()).await?;
        if meta.kind != Kind::File {
            return Err(io::Error::other("The SFTP path must be a regular file."));
        }
        Ok(meta)
    }

    async fn with_session(
        &self,
        operation: impl AsyncFnOnce(&Session) -> io::Result<()>,
    ) -> io::Result<()> {
        let _reservation = reserve_locations(&self.job, self.id, vec![self.remote()]).await;
        let pool = pool(&self.target.site);
        let _permit = pool.semaphore.acquire().await.unwrap();
        let lane = pool.lanes.lock().unwrap().pop().unwrap();
        let result = async {
            let session = self.session(lane).await?;
            operation(&session).await
        }
        .await;
        if result.is_err() {
            remote_fs::disconnect(&self.target.site, lane).await;
        }
        pool.lanes.lock().unwrap().push(lane);
        result
    }

    pub(super) async fn download(&self, saved: &mut Option<Record>) -> io::Result<()> {
        self.with_session(async |session| self.download_from(session, saved).await)
            .await
    }

    pub(super) async fn download_from(
        &self,
        session: &Session,
        saved: &mut Option<Record>,
    ) -> io::Result<()> {
        let meta = self.target_metadata(session).await?;
        let dir = tempfile::tempdir_in(&self.dir)?;
        let path = dir.path().join("download");
        let mut item = self.item(
            self.remote(),
            Location::Local(self.local.clone()),
            Location::Local(path.clone()),
            meta,
        );
        copy_file_data(&self.job, session, &mut item, false).await?;
        if self.target_metadata(session).await? != item.metadata {
            return Err(io::Error::other(
                "File changed during download. Open it again.",
            ));
        }
        let local = self.local.clone();
        let baseline = saved.as_ref().map(|s| s.synced);
        let incoming = tokio::task::spawn_blocking(move || {
            let incoming = fingerprint(&path, None)?;
            if let Some(baseline) = baseline {
                // A save may have landed while the refresh was in flight.
                if incoming == baseline || fingerprint(&local, None)? != baseline {
                    return Ok::<_, io::Error>(None);
                }
            }
            Ok(Some(incoming))
        })
        .await??;
        if let Some(synced) = incoming {
            let record = Record {
                target: self.target.clone(),
                endpoint: self.endpoint.clone(),
                synced,
                publishing: None,
            };
            replace(
                session,
                item.partial.as_ref().unwrap(),
                &item.destination,
                saved.is_some(),
            )
            .await?;
            self.persist(&record)?;
            *saved = Some(record);
        }
        Ok(())
    }

    pub(super) async fn upload(&self, record: &mut Record) -> io::Result<()> {
        for attempt in 0..=3 {
            let local = self.local.clone();
            let dir = self.dir.clone();
            let (snapshot, hash) = tokio::task::spawn_blocking(move || {
                let mut file = tempfile::NamedTempFile::new_in(dir)?;
                let hash = fingerprint(&local, Some(file.as_file_mut()))?;
                Ok::<_, io::Error>((file.into_temp_path(), hash))
            })
            .await??;
            if hash == record.synced && record.publishing.is_none() {
                return Ok(());
            }
            let result = self
                .with_session(async |session| self.publish(session, record, &snapshot, hash).await)
                .await;
            match result {
                Err(e) if attempt < 3 && retryable(&e) => {
                    set_state(&self.job, State::Reconnecting, "Retrying saved changes");
                    tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
                }
                other => return other,
            }
        }
        unreachable!()
    }

    pub(super) async fn publish(
        &self,
        session: &Session,
        record: &mut Record,
        snapshot: &Path,
        hash: Fingerprint,
    ) -> io::Result<()> {
        let remote = self.remote();
        let before = self.target_metadata(session).await?;
        if let Some(previous) = record.publishing {
            // The rename can succeed even when its reply never arrives.
            let current = content_hash(session, &remote, before.size).await?;
            if current == previous || current == hash {
                self.confirm(record, current)?;
                if current == hash {
                    return Ok(());
                }
            }
        }
        if !session.extensions.contains_key("posix-rename@openssh.com") {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "This server cannot replace files safely. Your changes are saved locally.",
            ));
        }
        let source = Location::Local(snapshot.to_owned());
        let meta = metadata(session, &source).await?;
        let partial = remote
            .parent()?
            .child(&format!(".explorer-{}.filepart", next_id()))?;
        let mut item = self.item(source, remote.clone(), partial.clone(), meta);
        let result = async {
            copy_file_data(&self.job, session, &mut item, false).await?;
            set_state(&self.job, State::Finalizing, "Saving changes");
            // Content changes by other writers are intentional overwrites here.
            // Keep copy/move conflict detection separate from this policy.
            let latest = self.target_metadata(session).await?;
            set_attributes(session, &partial, &item.metadata, Some(&latest)).await?;
            record.publishing = Some(hash);
            self.persist(record)?;
            let final_meta = self.target_metadata(session).await?;
            if (final_meta.mode, final_meta.owner) != (latest.mode, latest.owner) {
                return Err(io::Error::other(
                    "Remote permissions changed during upload. Retry the save.",
                ));
            }
            replace(session, &partial, &remote, true).await
        }
        .await;
        if let Err(error) = result {
            // Only remove a partial we actually created with EXCLUDE.
            if item.resume_prefix.is_some() {
                let _ = remove(session, &partial, false).await;
            }
            return Err(error);
        }
        self.confirm(record, hash)
    }

    fn confirm(&self, record: &mut Record, hash: Fingerprint) -> io::Result<()> {
        let confirmed = Record {
            synced: hash,
            publishing: None,
            ..record.clone()
        };
        self.persist(&confirmed)?;
        *record = confirmed;
        COMPLETION_REVISION.fetch_add(1, Ordering::Release);
        Ok(())
    }
}
