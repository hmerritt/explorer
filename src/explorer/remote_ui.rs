use super::{
    app_icons::NativeIconSize,
    download::{DownloadNoticeKind, DownloadNoticeRow, DownloadNoticeStatus},
    entry::FileEntry,
    navigation::HistoryMode,
    remote_dialog::{open_remote_credentials_dialog, open_remote_host_key_dialog},
    remote_download::RemoteDownloadError,
    remote_fs,
    remote_transfer::{self, JobSnapshot, RevealTarget, State, edit::Status as EditStatus},
    tooltip::explorer_tooltip,
    view::{ExplorerView, PendingTransferReveal, TransferRevealJob},
};
use crate::settings::SettingsState;
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, ClickEvent, Context, FontWeight, IntoElement,
    MouseButton, SharedString, Window, div, prelude::*, px, relative, rgb,
};
use std::{
    collections::HashMap,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

const TRANSFER_UI_UPDATE_INTERVAL: Duration = Duration::from_millis(500);
pub(super) const TRANSFER_COMPLETION_RETENTION: Duration = Duration::from_secs(5);
const TRANSFER_PANEL_MAX_HEIGHT: f32 = 260.0;
const TRANSFER_TOOLBAR_HEIGHT: f32 = 36.0;
const TRANSFER_HEADER_HEIGHT: f32 = 28.0;
const TRANSFER_ROW_HEIGHT: f32 = super::constants::ROW_HEIGHT;
// Keep all three edit actions visible beside the sidebar at the default width.
const TRANSFER_NAME_MIN_WIDTH: f32 = 184.0;
const TRANSFER_PROGRESS_WIDTH: f32 = 280.0;
const TRANSFER_SPEED_WIDTH: f32 = 112.0;
const TRANSFER_REMAINING_WIDTH: f32 = 104.0;
const TRANSFER_ACTIONS_WIDTH: f32 = 104.0;
const TRANSFER_TABLE_MIN_WIDTH: f32 = TRANSFER_NAME_MIN_WIDTH
    + TRANSFER_PROGRESS_WIDTH
    + TRANSFER_SPEED_WIDTH
    + TRANSFER_REMAINING_WIDTH
    + TRANSFER_ACTIONS_WIDTH;
const TRANSFER_ACTION_BUTTON_SIZE: f32 = 22.0;
const TRANSFER_BORDER: u32 = 0xe7e7e7;
const TRANSFER_BORDER_SOFT: u32 = 0xf0f0f0;
const TRANSFER_SURFACE: u32 = 0xffffff;
const TRANSFER_SURFACE_MUTED: u32 = 0xf8f8f8;
const TRANSFER_SURFACE_HOVER: u32 = 0xf3f3f3;
const TRANSFER_ROW_HOVER: u32 = 0xfafafa;
const TRANSFER_TEXT_PRIMARY: u32 = 0x1f1f1f;
const TRANSFER_TEXT_SECONDARY: u32 = 0x595959;
const TRANSFER_TEXT_TERTIARY: u32 = 0x767676;
const TRANSFER_BLUE: u32 = 0x0067c0;
const TRANSFER_BLUE_HOVER: u32 = 0xe5f3ff;
const TRANSFER_GREEN: u32 = 0x36a646;
const TRANSFER_GREEN_TRACK: u32 = 0xe1f3e4;
const TRANSFER_AMBER: u32 = 0x946200;
const TRANSFER_AMBER_TRACK: u32 = 0xffedc2;
const TRANSFER_AMBER_SURFACE: u32 = 0xfff8e7;
const TRANSFER_AMBER_BORDER: u32 = 0xe2c06f;
const TRANSFER_AMBER_TEXT: u32 = 0x6f4b00;
const TRANSFER_DANGER: u32 = 0xb42318;
const TRANSFER_DANGER_HOVER: u32 = 0xffe8e6;
const TRANSFER_NEUTRAL_TRACK: u32 = 0xe5e5e5;
const TRANSFER_COLLAPSE_DOWN: &str = "\u{E70D}";
const TRANSFER_COLLAPSE_RIGHT: &str = "\u{E76C}";
const TRANSFER_ACTION_PAUSE: &str = "\u{E769}";
const TRANSFER_ACTION_RESUME: &str = "\u{E768}";
const TRANSFER_ACTION_CANCEL: &str = "\u{E711}";
const TRANSFER_ACTION_DISMISS: &str = "\u{E73E}";
const TRANSFER_ACTION_DISCARD: &str = "\u{E74D}";
const TRANSFER_BADGE_RADIUS: f32 = 2.0;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum TransferJobId {
    Download { owner: Option<u64>, id: u64 },
    Server(u64),
}

impl TransferJobId {
    fn selector(self) -> String {
        match self {
            Self::Download {
                owner: Some(owner),
                id,
            } => format!("download-{owner}-{id}"),
            Self::Download { owner: None, id } => format!("download-{id}"),
            Self::Server(id) => format!("server-{id}"),
        }
    }

    fn is_server(self) -> bool {
        matches!(self, Self::Server(_))
    }
}

#[derive(Clone)]
pub(super) struct TransferPanelJob {
    pub(super) id: TransferJobId,
    edit: Option<EditStatus>,
    state: State,
    message: String,
    bytes: u64,
    total: Option<u64>,
    warnings: Vec<String>,
    title: String,
    files: usize,
    retained_partials: bool,
    percentage: Option<u8>,
    indeterminate: bool,
    progress_status: String,
    speed: Option<f64>,
    remaining: Option<Duration>,
    icon_entry: FileEntry,
    download_active: bool,
}

impl TransferPanelJob {
    fn from_server(job: JobSnapshot) -> Self {
        let title = job.title();
        let files = job.files();
        Self {
            id: TransferJobId::Server(job.id),
            edit: job.edit,
            state: job.state,
            message: job.message,
            bytes: job.bytes,
            total: Some(job.total),
            warnings: job.warnings,
            title,
            files,
            retained_partials: job.retained_partials,
            percentage: job.percentage,
            indeterminate: job.percentage.is_none()
                && !(job.edit.is_some() && job.state == State::Attention),
            progress_status: "Preparing".to_owned(),
            speed: job.speed,
            remaining: job.remaining,
            icon_entry: job.icon_entry,
            download_active: false,
        }
    }

    fn from_download(row: &DownloadNoticeRow, owner: Option<u64>) -> Self {
        Self::from_download_at(row, owner, Instant::now())
    }

    fn from_download_at(row: &DownloadNoticeRow, owner: Option<u64>, now: Instant) -> Self {
        let (state, message, bytes, total, percentage, indeterminate, progress_status) =
            download_transfer_state(row);
        let (speed, remaining) = row.transfer_metrics(now);
        Self {
            id: TransferJobId::Download { owner, id: row.id },
            edit: None,
            state,
            message,
            bytes,
            total,
            warnings: Vec::new(),
            title: row.file_name.clone(),
            files: 1,
            retained_partials: false,
            percentage,
            indeterminate,
            progress_status,
            speed,
            remaining,
            icon_entry: FileEntry::from_provider(
                row.destination.join(&row.file_name),
                row.file_name.clone(),
                false,
                total,
                None,
            ),
            download_active: row.status.is_active(),
        }
    }

    fn is_server(&self) -> bool {
        self.id.is_server()
    }
}

fn download_transfer_state(
    row: &DownloadNoticeRow,
) -> (State, String, u64, Option<u64>, Option<u8>, bool, String) {
    match &row.status {
        DownloadNoticeStatus::Connecting => (
            State::Connecting,
            match &row.kind {
                DownloadNoticeKind::Video { site_domain } => {
                    format!("Downloading video from {site_domain}")
                }
                DownloadNoticeKind::File => format!("Downloading {}", row.file_name),
            },
            0,
            None,
            None,
            true,
            "Preparing".to_owned(),
        ),
        DownloadNoticeStatus::WaitingForCredentials => (
            State::Attention,
            format!("Waiting for sign-in to download {}", row.file_name),
            0,
            None,
            None,
            true,
            "Waiting".to_owned(),
        ),
        DownloadNoticeStatus::WaitingForHostConfirmation => (
            State::Attention,
            format!(
                "Waiting for server confirmation to download {}",
                row.file_name
            ),
            0,
            None,
            None,
            true,
            "Waiting".to_owned(),
        ),
        DownloadNoticeStatus::Downloading {
            downloaded_bytes,
            total_bytes,
        } => {
            let percentage = total_bytes.map(|total| {
                if total == 0 {
                    100
                } else {
                    downloaded_bytes
                        .saturating_mul(100)
                        .saturating_div(total)
                        .min(100) as u8
                }
            });
            (
                State::Transferring,
                "Downloading".to_owned(),
                *downloaded_bytes,
                *total_bytes,
                percentage,
                total_bytes.is_none(),
                "Preparing".to_owned(),
            )
        }
        DownloadNoticeStatus::Completed => (
            State::Completed,
            "Download completed".to_owned(),
            0,
            None,
            Some(100),
            false,
            "Completed".to_owned(),
        ),
        DownloadNoticeStatus::Failed(error) => (
            State::Attention,
            error.clone(),
            0,
            None,
            None,
            false,
            "Failed".to_owned(),
        ),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum TransferRevealSide {
    Source,
    Destination,
}

pub(super) type TransferRevealHandler =
    Rc<dyn Fn(TransferJobId, TransferRevealSide, &mut Window, &mut App) + 'static>;
pub(super) type TransferControlHandler =
    Rc<dyn Fn(TransferJobId, &'static str, &mut Window, &mut App) + 'static>;

#[derive(Default)]
pub(super) struct TransferPanelParts {
    pub(super) jobs: Vec<TransferPanelJob>,
    pub(super) native_icons: HashMap<TransferJobId, Arc<gpui::RenderImage>>,
}

impl TransferPanelParts {
    pub(super) fn extend(&mut self, other: Self) {
        self.jobs.extend(other.jobs);
        self.native_icons.extend(other.native_icons);
    }
}

#[derive(Default)]
struct TransferFeed {
    revision: u64,
    jobs: Vec<JobSnapshot>,
    completion: u64,
}
#[derive(Default)]
struct TransferControls(Option<gpui::Task<()>>);
impl gpui::Global for TransferControls {}
impl gpui::Global for TransferFeed {}

// Exactly one worker reads manifests and builds progress snapshots per application.
fn start_transfer_feed(cx: &mut App) {
    if cx.has_global::<TransferFeed>() {
        return;
    }
    cx.set_global(TransferFeed {
        completion: remote_transfer::completion_revision(),
        ..Default::default()
    });
    cx.spawn(async move |cx| {
        loop {
            let (completion, jobs) = cx
                .background_executor()
                .spawn(async {
                    (
                        remote_transfer::completion_revision(),
                        remote_transfer::snapshots(),
                    )
                })
                .await;
            if cx
                .update(|cx| {
                    let feed = cx.global::<TransferFeed>();
                    if feed.completion != completion || feed.jobs != jobs {
                        cx.set_global(TransferFeed {
                            revision: feed.revision.wrapping_add(1),
                            completion,
                            jobs,
                        });
                    }
                })
                .is_err()
            {
                break;
            }
            cx.background_executor()
                .timer(TRANSFER_UI_UPDATE_INTERVAL)
                .await;
        }
    })
    .detach();
}

impl ExplorerView {
    pub(super) fn request_transfer_panel_expansion(&mut self, cx: &mut Context<Self>) {
        self.remote_transfer_panel_collapsed = false;
        cx.emit(super::view::ExplorerViewEvent::ExpandTransfers);
    }

    pub(super) fn start_remote_events(&mut self, cx: &mut Context<Self>) {
        start_transfer_feed(cx);
        let feed = cx.global::<TransferFeed>();
        let mut revision = feed.revision;
        let mut completion = feed.completion;
        self.remote_transfer_snapshots = feed.jobs.clone();
        self.update_transfer_completion_retention(cx);
        cx.observe_global::<TransferFeed>(move |view, cx| {
            let feed = cx.global::<TransferFeed>();
            if revision == feed.revision {
                return;
            }
            revision = feed.revision;
            let snapshots = feed.jobs.clone();
            if completion != feed.completion {
                completion = feed.completion;
                if !view.complete_pending_transfer_reveal(&snapshots, cx) {
                    view.reload_with_entry_metadata_resolution(cx);
                }
                view.emit_filesystem_changed(cx);
            }
            view.apply_remote_transfer_snapshots(snapshots, cx);
        })
        .detach();

        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                if this
                    .update(cx, |view, cx| {
                        if view.active_dialog_window.is_some() {
                            return;
                        }
                        if let Some((id, error)) = remote_fs::take_prompt() {
                            let result = match error {
                                RemoteDownloadError::UnknownHost(key) => {
                                    open_remote_host_key_dialog(
                                        cx.entity(),
                                        view.dialog_placement,
                                        id,
                                        *key,
                                        cx,
                                    )
                                }
                                RemoteDownloadError::CredentialsRequired {
                                    host,
                                    username,
                                    message,
                                } => open_remote_credentials_dialog(
                                    cx.entity(),
                                    view.dialog_placement,
                                    id,
                                    host,
                                    username,
                                    message,
                                    false,
                                    cx,
                                ),
                                RemoteDownloadError::PassphraseRequired {
                                    host,
                                    username,
                                    key_path,
                                } => open_remote_credentials_dialog(
                                    cx.entity(),
                                    view.dialog_placement,
                                    id,
                                    host,
                                    username,
                                    Some(format!("Unlock private key {}", key_path.display())),
                                    true,
                                    cx,
                                ),
                                RemoteDownloadError::Fatal(message) => Err(message),
                            };
                            match result {
                                Ok(handle) => view.active_dialog_window = Some(handle),
                                Err(error) => {
                                    remote_fs::reply(id, remote_fs::PromptReply::Cancel);
                                    view.set_error_notice(error);
                                }
                            }
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn apply_remote_transfer_snapshots(
        &mut self,
        mut snapshots: Vec<JobSnapshot>,
        cx: &mut Context<Self>,
    ) {
        let previous = self.remote_transfer_snapshots.clone();
        let newly_completed = snapshots.iter().any(|job| {
            job.auto_dismiss
                && !previous
                    .iter()
                    .any(|previous_job| previous_job.id == job.id && previous_job.auto_dismiss)
        });
        let retained = previous
            .iter()
            .filter(|previous_job| {
                previous_job.auto_dismiss && !snapshots.iter().any(|job| job.id == previous_job.id)
            })
            .cloned()
            .collect::<Vec<_>>();
        snapshots.extend(retained);
        snapshots.sort_by_key(|job| job.id);

        if newly_completed {
            self.cancel_transfer_completion_cleanup();
        }
        if transfer_panel_should_expand(&previous, &snapshots) {
            self.request_transfer_panel_expansion(cx);
        }
        self.reconcile_pending_transfer_reveal(&snapshots, cx);
        let changed = snapshots != previous;
        self.remote_transfer_snapshots = snapshots;
        self.update_transfer_completion_retention(cx);
        if changed {
            cx.notify();
        }
    }

    pub(super) fn cancel_transfer_completion_cleanup(&mut self) {
        self.transfer_completion_cleanup_task = None;
    }

    fn has_unfinished_transfer(&self) -> bool {
        self.download_notice_rows
            .iter()
            .any(|row| row.status.is_active())
            || self
                .remote_transfer_snapshots
                .iter()
                .any(|job| !matches!(job.state, State::Completed | State::Cancelled))
    }

    fn has_auto_dismiss_transfer(&self) -> bool {
        self.download_notice_rows
            .iter()
            .any(|row| matches!(row.status, DownloadNoticeStatus::Completed))
            || self
                .remote_transfer_snapshots
                .iter()
                .any(|job| job.auto_dismiss)
    }

    pub(super) fn update_transfer_completion_retention(&mut self, cx: &mut Context<Self>) {
        if self.has_unfinished_transfer() || !self.has_auto_dismiss_transfer() {
            self.cancel_transfer_completion_cleanup();
            return;
        }
        if self.transfer_completion_cleanup_task.is_some() {
            return;
        }

        self.transfer_completion_cleanup_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(TRANSFER_COMPLETION_RETENTION)
                .await;
            let _ = this.update(cx, |view, cx| {
                view.transfer_completion_cleanup_task = None;
                let fresh = cx
                    .try_global::<TransferFeed>()
                    .map(|feed| feed.jobs.clone())
                    .unwrap_or_default();
                let has_new_completion = fresh.iter().any(|job| {
                    job.auto_dismiss
                        && !view
                            .remote_transfer_snapshots
                            .iter()
                            .any(|current| current.id == job.id && current.auto_dismiss)
                });
                view.apply_remote_transfer_snapshots(fresh, cx);
                view.cancel_transfer_completion_cleanup();
                if has_new_completion || view.has_unfinished_transfer() {
                    view.update_transfer_completion_retention(cx);
                    return;
                }

                view.download_notice_rows
                    .retain(|row| !matches!(row.status, DownloadNoticeStatus::Completed));
                let completed_server_ids = view
                    .remote_transfer_snapshots
                    .iter()
                    .filter(|job| job.auto_dismiss)
                    .map(|job| job.id)
                    .collect::<Vec<_>>();
                view.remote_transfer_snapshots
                    .retain(|job| !job.auto_dismiss);
                if !completed_server_ids.is_empty() {
                    cx.background_executor()
                        .spawn(async move {
                            remote_transfer::forget_clean_completions(&completed_server_ids);
                        })
                        .detach();
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn start_native_transfer(
        &mut self,
        paths: Vec<std::path::PathBuf>,
        destination: std::path::PathBuf,
        move_sources: bool,
        cx: &mut Context<Self>,
    ) {
        let sftp = cx.global::<SettingsState>().value.sftp;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(
                    async move { remote_transfer::enqueue(paths, destination, move_sources, sftp) },
                )
                .await;
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(_) => {
                        view.cancel_transfer_completion_cleanup();
                        view.request_transfer_panel_expansion(cx);
                        view.clear_operation_notice();
                    }
                    Err(error) => view.set_error_notice(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn cancel_pending_transfer_reveal(&mut self) {
        self.pending_transfer_reveal = None;
    }

    pub(super) fn download_reveal_target(&self, id: u64) -> Option<(RevealTarget, bool)> {
        let row = self.download_notice_rows.iter().find(|row| row.id == id)?;
        let directory = row
            .output_paths
            .first()
            .and_then(|path| path.parent())
            .unwrap_or(&row.destination)
            .to_path_buf();
        let paths = row
            .output_paths
            .iter()
            .filter(|path| path.parent() == Some(directory.as_path()))
            .cloned()
            .collect();
        Some((RevealTarget { directory, paths }, row.status.is_active()))
    }

    pub(super) fn reveal_download_transfer(
        &mut self,
        owner: gpui::EntityId,
        id: u64,
        target: RevealTarget,
        active: bool,
        cx: &mut Context<Self>,
    ) {
        self.cancel_pending_transfer_reveal();
        self.navigate_to_directory_with_watcher_selecting(
            target.directory.clone(),
            HistoryMode::Record,
            target.paths.clone(),
            cx,
        );
        if active {
            self.pending_transfer_reveal = Some(PendingTransferReveal {
                job_id: TransferRevealJob::Download { owner, id },
                target,
            });
        }
        cx.notify();
    }

    pub(super) fn complete_pending_download_reveal(
        &mut self,
        owner: gpui::EntityId,
        id: u64,
        paths: &[std::path::PathBuf],
        cx: &mut Context<Self>,
    ) {
        let Some(pending) = self.pending_transfer_reveal.as_ref() else {
            return;
        };
        if pending.job_id != (TransferRevealJob::Download { owner, id }) {
            return;
        }
        let pending = self.pending_transfer_reveal.take().unwrap();
        if self.path != pending.target.directory {
            return;
        }
        let paths = paths
            .iter()
            .filter(|path| path.parent() == Some(self.path.as_path()))
            .cloned()
            .collect::<Vec<_>>();
        if !paths.is_empty() {
            self.reload_with_entry_metadata_resolution_selecting(paths, cx);
            cx.notify();
        }
    }

    pub(super) fn reveal_remote_transfer(
        &mut self,
        id: u64,
        side: TransferRevealSide,
        cx: &mut Context<Self>,
    ) {
        let Some(job) = self
            .remote_transfer_snapshots
            .iter()
            .find(|job| job.id == id)
            .cloned()
        else {
            return;
        };
        let target = match side {
            TransferRevealSide::Source => job.source_reveal.clone(),
            TransferRevealSide::Destination => job.destination_reveal.clone(),
        };

        self.cancel_pending_transfer_reveal();
        self.navigate_to_directory_with_watcher_selecting(
            target.directory.clone(),
            HistoryMode::Record,
            target.paths.clone(),
            cx,
        );
        if side == TransferRevealSide::Destination
            && job.edit.is_none()
            && !matches!(job.state, State::Completed | State::Cancelled)
        {
            self.pending_transfer_reveal = Some(PendingTransferReveal {
                job_id: TransferRevealJob::Server(id),
                target,
            });
        }
        cx.notify();
    }

    fn reconcile_pending_transfer_reveal(
        &mut self,
        snapshots: &[JobSnapshot],
        cx: &mut Context<Self>,
    ) {
        let Some(pending) = self.pending_transfer_reveal.as_mut() else {
            return;
        };
        let TransferRevealJob::Server(job_id) = pending.job_id else {
            return;
        };
        if self.path != pending.target.directory {
            self.pending_transfer_reveal = None;
            return;
        }
        let Some(job) = snapshots.iter().find(|job| job.id == job_id) else {
            if let Some(target) = remote_transfer::take_completed_destination_reveal(job_id) {
                pending.target = target;
            }
            self.finish_pending_transfer_reveal(cx);
            return;
        };
        pending.target = job.destination_reveal.clone();
        if job.state == State::Completed {
            if let Some(target) = remote_transfer::take_completed_destination_reveal(job_id) {
                pending.target = target;
            }
            self.finish_pending_transfer_reveal(cx);
        } else if job.state == State::Cancelled {
            self.pending_transfer_reveal = None;
        }
    }

    fn complete_pending_transfer_reveal(
        &mut self,
        snapshots: &[JobSnapshot],
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(pending) = self.pending_transfer_reveal.as_mut() else {
            return false;
        };
        let TransferRevealJob::Server(job_id) = pending.job_id else {
            return false;
        };
        if self.path != pending.target.directory {
            self.pending_transfer_reveal = None;
            return false;
        }
        if let Some(job) = snapshots.iter().find(|job| job.id == job_id) {
            pending.target = job.destination_reveal.clone();
            if job.state != State::Completed {
                return false;
            }
        }
        if let Some(target) = remote_transfer::take_completed_destination_reveal(job_id) {
            pending.target = target;
        }
        self.finish_pending_transfer_reveal(cx);
        true
    }

    fn finish_pending_transfer_reveal(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_transfer_reveal.take() else {
            return;
        };
        if self.path == pending.target.directory {
            self.reload_with_entry_metadata_resolution_selecting(pending.target.paths, cx);
        }
    }

    pub(super) fn transfer_panel_parts(
        &mut self,
        owner: Option<u64>,
        include_remote: bool,
        cx: &mut Context<Self>,
    ) -> TransferPanelParts {
        let mut jobs = self
            .download_notice_rows
            .iter()
            .map(|row| TransferPanelJob::from_download(row, owner))
            .collect::<Vec<_>>();
        if include_remote {
            jobs.extend(
                self.remote_transfer_snapshots
                    .clone()
                    .into_iter()
                    .map(TransferPanelJob::from_server),
            );
        }
        let native_icons = jobs
            .iter()
            .filter_map(|job| {
                self.native_icon_for_entry(&job.icon_entry, NativeIconSize::Details, cx)
                    .map(|icon| (job.id, icon))
            })
            .collect();
        TransferPanelParts { jobs, native_icons }
    }

    pub(super) fn control_remote_transfer(
        &mut self,
        id: u64,
        action: &'static str,
        cx: &mut Context<Self>,
    ) {
        if action == "show_edit" {
            self.reveal_remote_transfer(id, TransferRevealSide::Source, cx);
            return;
        }
        let sftp = cx
            .try_global::<SettingsState>()
            .map(|settings| settings.value.sftp)
            .unwrap_or_default();
        // Order rapid pause/resume/discard requests even when the previous
        // command is waiting for a manifest write.
        let previous = cx
            .has_global::<TransferControls>()
            .then(|| cx.remove_global::<TransferControls>())
            .and_then(|state| state.0);
        let task = cx.background_executor().spawn(async move {
            if let Some(previous) = previous {
                previous.await;
            }
            remote_transfer::control(id, action, sftp);
        });
        cx.set_global(TransferControls(Some(task)));
    }

    pub(super) fn render_transfers(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let TransferPanelParts { jobs, native_icons } = self.transfer_panel_parts(None, true, cx);
        let entity = cx.entity();
        let on_reveal: TransferRevealHandler = Rc::new(move |id, side, _, cx| {
            let _ = entity.update(cx, |view, cx| match id {
                TransferJobId::Server(id) => view.reveal_remote_transfer(id, side, cx),
                TransferJobId::Download { id, .. } if side == TransferRevealSide::Destination => {
                    if let Some((target, active)) = view.download_reveal_target(id) {
                        view.reveal_download_transfer(cx.entity_id(), id, target, active, cx);
                    }
                }
                _ => {}
            });
        });
        let entity = cx.entity();
        let on_control: TransferControlHandler = Rc::new(move |id, action, _, cx| {
            let _ = entity.update(cx, |view, cx| match id {
                TransferJobId::Download { id, .. } if action == "cancel" => {
                    view.cancel_download(id, cx);
                }
                TransferJobId::Server(id) => {
                    view.control_remote_transfer(id, action, cx);
                }
                TransferJobId::Download { .. } => {}
            });
        });
        render_transfer_panel(
            TransferPanelParts { jobs, native_icons },
            self.remote_transfer_panel_collapsed,
            cx.listener(|view, _: &ClickEvent, _, cx| {
                view.remote_transfer_panel_collapsed = !view.remote_transfer_panel_collapsed;
                cx.stop_propagation();
                cx.notify();
            }),
            on_reveal,
            on_control,
            cx,
        )
    }
}

fn transfer_panel_should_expand(previous: &[JobSnapshot], next: &[JobSnapshot]) -> bool {
    next.iter().any(|job| {
        previous
            .iter()
            .find(|previous_job| previous_job.id == job.id)
            .map_or(true, |previous_job| {
                previous_job.state != State::Attention && job.state == State::Attention
            })
    })
}

pub(super) fn render_transfer_panel<V: 'static>(
    parts: TransferPanelParts,
    collapsed: bool,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_reveal: TransferRevealHandler,
    on_control: TransferControlHandler,
    _cx: &mut Context<V>,
) -> AnyElement {
    let TransferPanelParts { jobs, native_icons } = parts;
    if jobs.is_empty() {
        return div().into_any_element();
    }
    let attention_count = jobs
        .iter()
        .filter(|job| job.state == State::Attention)
        .count();

    div()
        .id("transfers")
        .debug_selector(|| "transfers".to_owned())
        .flex()
        .flex_col()
        .w_full()
        .max_h(px(TRANSFER_PANEL_MAX_HEIGHT))
        .overflow_hidden()
        .flex_shrink_0()
        .border_t_1()
        .border_color(rgb(TRANSFER_BORDER))
        .bg(rgb(TRANSFER_SURFACE))
        .text_size(px(12.0))
        .text_color(rgb(TRANSFER_TEXT_PRIMARY))
        .child(render_transfer_toolbar(
            jobs.len(),
            attention_count,
            collapsed,
            on_toggle,
        ))
        .when(!collapsed, |panel| {
            panel.child(
                div()
                    .id("transfer-table-scroll")
                    .debug_selector(|| "transfer-table-scroll".to_owned())
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_x_scroll()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .h_full()
                            .min_w(px(TRANSFER_TABLE_MIN_WIDTH))
                            .child(render_transfer_table_header())
                            .child(
                                div()
                                    .id("transfer-rows")
                                    .debug_selector(|| "transfer-rows".to_owned())
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_h(px(0.0))
                                    .overflow_y_scroll()
                                    .children(jobs.into_iter().map(|job| {
                                        let native_icon = native_icons.get(&job.id).cloned();
                                        render_transfer_job(
                                            job,
                                            native_icon,
                                            on_reveal.clone(),
                                            on_control.clone(),
                                        )
                                    })),
                            ),
                    ),
            )
        })
        .into_any_element()
}

fn render_transfer_toolbar(
    job_count: usize,
    attention_count: usize,
    collapsed: bool,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let chevron = if collapsed {
        TRANSFER_COLLAPSE_RIGHT
    } else {
        TRANSFER_COLLAPSE_DOWN
    };
    let tooltip = if collapsed {
        "Expand transfers"
    } else {
        "Collapse transfers"
    };

    div()
        .id("transfer-toggle")
        .debug_selector(|| "transfer-toggle".to_owned())
        .flex()
        .flex_row()
        .items_center()
        .h(px(TRANSFER_TOOLBAR_HEIGHT))
        .w_full()
        .flex_shrink_0()
        .px(px(12.0))
        .gap(px(8.0))
        .bg(rgb(TRANSFER_SURFACE_MUTED))
        .border_b_1()
        .border_color(rgb(TRANSFER_BORDER))
        .cursor_pointer()
        .hover(|style| style.bg(rgb(TRANSFER_SURFACE_HOVER)))
        .active(|style| style.opacity(0.78))
        .tooltip(explorer_tooltip(tooltip))
        .on_click(on_toggle)
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .w(px(16.0))
                .h(px(16.0))
                .font(super::icons::nav_icon_font())
                .text_size(px(9.0))
                .text_color(rgb(TRANSFER_TEXT_SECONDARY))
                .child(chevron),
        )
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(13.0))
                .child("Transfers"),
        )
        .child(div().flex_1())
        .when(attention_count > 0, |toolbar| {
            toolbar.child(
                div()
                    .id("transfer-attention-count")
                    .debug_selector(|| "transfer-attention-count".to_owned())
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(TRANSFER_BADGE_RADIUS))
                    .bg(rgb(TRANSFER_AMBER_TRACK))
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(TRANSFER_AMBER))
                    .child(attention_count_label(attention_count)),
            )
        })
        .child(
            div()
                .id("transfer-count")
                .debug_selector(|| "transfer-count".to_owned())
                .px(px(7.0))
                .py(px(2.0))
                .rounded(px(TRANSFER_BADGE_RADIUS))
                .bg(rgb(TRANSFER_NEUTRAL_TRACK))
                .text_size(px(11.0))
                .text_color(rgb(TRANSFER_TEXT_SECONDARY))
                .child(transfer_count_label(job_count)),
        )
        .into_any_element()
}

fn render_transfer_table_header() -> AnyElement {
    div()
        .id("transfer-columns")
        .debug_selector(|| "transfer-columns".to_owned())
        .flex()
        .flex_row()
        .h(px(TRANSFER_HEADER_HEIGHT))
        .w_full()
        .flex_shrink_0()
        .bg(rgb(TRANSFER_SURFACE))
        .border_b_1()
        .border_color(rgb(TRANSFER_BORDER_SOFT))
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(TRANSFER_TEXT_TERTIARY))
        .child(transfer_header_cell("name", "Name", None, true))
        .child(transfer_header_cell(
            "progress",
            "Progress",
            Some(TRANSFER_PROGRESS_WIDTH),
            true,
        ))
        .child(transfer_header_cell(
            "speed",
            "Speed",
            Some(TRANSFER_SPEED_WIDTH),
            true,
        ))
        .child(transfer_header_cell(
            "remaining",
            "Remaining",
            Some(TRANSFER_REMAINING_WIDTH),
            true,
        ))
        .child(transfer_header_cell(
            "actions",
            "Actions",
            Some(TRANSFER_ACTIONS_WIDTH),
            false,
        ))
        .into_any_element()
}

fn transfer_header_cell(
    key: &'static str,
    label: &'static str,
    width: Option<f32>,
    separator: bool,
) -> AnyElement {
    let cell = div()
        .id(SharedString::from(format!("transfer-column-{key}")))
        .debug_selector(move || format!("transfer-column-{key}"))
        .flex()
        .items_center()
        .h_full()
        .min_w(px(0.0))
        .when(key == "name", |cell| cell.pl(px(36.0)).pr(px(12.0)))
        .when(key != "name", |cell| cell.px(px(12.0)))
        .when(separator, |cell| {
            cell.border_r_1().border_color(rgb(TRANSFER_BORDER_SOFT))
        })
        .child(label);
    if let Some(width) = width {
        cell.w(px(width)).flex_shrink_0().into_any_element()
    } else {
        cell.flex_1()
            .min_w(px(TRANSFER_NAME_MIN_WIDTH))
            .into_any_element()
    }
}

fn render_transfer_job(
    job: TransferPanelJob,
    native_icon: Option<Arc<gpui::RenderImage>>,
    on_reveal: TransferRevealHandler,
    on_control: TransferControlHandler,
) -> AnyElement {
    let has_detail = job.state == State::Attention || !job.warnings.is_empty();
    let detail_job = has_detail.then(|| job.clone());
    let selector = job.id.selector();

    div()
        .id(SharedString::from(format!("transfer-job-{selector}")))
        .debug_selector(move || format!("transfer-job-{selector}"))
        .flex()
        .flex_col()
        .w_full()
        .border_b_1()
        .border_color(rgb(TRANSFER_BORDER_SOFT))
        .child(render_transfer_row(
            job,
            native_icon,
            on_reveal,
            on_control.clone(),
        ))
        .when_some(detail_job, |item, job| {
            item.child(render_transfer_detail_band(job, on_control))
        })
        .into_any_element()
}

fn render_transfer_row(
    job: TransferPanelJob,
    native_icon: Option<Arc<gpui::RenderImage>>,
    on_reveal: TransferRevealHandler,
    on_control: TransferControlHandler,
) -> AnyElement {
    let id = job.id;
    let selector = id.selector();
    let title = job.title.clone();
    let file_count = job.files;
    let tooltip = transfer_name_tooltip(&title, &job.message);
    let icon = super::render::entry_icon(&job.icon_entry, native_icon);
    let reveal_job_id = id;
    let reveal_destination = on_reveal.clone();

    div()
        .id(SharedString::from(format!("transfer-row-{selector}")))
        .debug_selector(move || format!("transfer-row-{}", id.selector()))
        .flex()
        .flex_row()
        .items_center()
        .h(px(TRANSFER_ROW_HEIGHT))
        .w_full()
        .bg(rgb(TRANSFER_SURFACE))
        .cursor_pointer()
        .hover(|style| style.bg(rgb(TRANSFER_ROW_HOVER)))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            reveal_destination(reveal_job_id, TransferRevealSide::Destination, window, cx);
            cx.stop_propagation();
        })
        .when(job.is_server(), |row| {
            row.on_mouse_down(MouseButton::Right, move |_, window, cx| {
                on_reveal(reveal_job_id, TransferRevealSide::Source, window, cx);
                cx.stop_propagation();
            })
        })
        .child(
            div()
                .id(SharedString::from(format!("transfer-filename-{selector}")))
                .debug_selector(move || format!("transfer-filename-{}", id.selector()))
                .flex()
                .items_center()
                .flex_1()
                .min_w(px(TRANSFER_NAME_MIN_WIDTH))
                .h_full()
                .pl(px(16.0))
                .pr(px(12.0))
                .gap(px(8.0))
                .tooltip(explorer_tooltip(tooltip))
                .child(
                    div()
                        .id(SharedString::from(format!("transfer-icon-{selector}")))
                        .debug_selector(move || format!("transfer-icon-{}", id.selector()))
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(super::constants::FILE_ICON_SLOT_WIDTH))
                        .h(px(super::constants::FILE_ICON_SLOT_HEIGHT))
                        .flex_shrink_0()
                        .child(icon),
                )
                .child(div().flex_1().min_w(px(0.0)).truncate().child(title))
                .when(file_count > 1, |name| {
                    name.child(
                        div()
                            .ml(px(8.0))
                            .flex_shrink_0()
                            .text_size(px(11.0))
                            .text_color(rgb(TRANSFER_TEXT_TERTIARY))
                            .child(format!("{file_count} items")),
                    )
                }),
        )
        .child(render_transfer_progress_cell(&job))
        .child(render_transfer_speed_cell(&job))
        .child(
            div()
                .id(SharedString::from(format!("transfer-remaining-{selector}")))
                .debug_selector(move || format!("transfer-remaining-{}", id.selector()))
                .flex()
                .items_center()
                .w(px(TRANSFER_REMAINING_WIDTH))
                .h_full()
                .flex_shrink_0()
                .px(px(12.0))
                .text_color(rgb(TRANSFER_TEXT_SECONDARY))
                .child(transfer_remaining_text(&job)),
        )
        .child(render_transfer_actions(&job, on_control))
        .into_any_element()
}

fn render_transfer_speed_cell(job: &TransferPanelJob) -> AnyElement {
    let id = job.id;
    let selector = id.selector();
    div()
        .id(SharedString::from(format!("transfer-speed-{selector}")))
        .debug_selector(move || format!("transfer-speed-{selector}"))
        .flex()
        .items_center()
        .w(px(TRANSFER_SPEED_WIDTH))
        .h_full()
        .flex_shrink_0()
        .px(px(12.0))
        .text_color(rgb(TRANSFER_TEXT_SECONDARY))
        .child(transfer_speed_text(job))
        .into_any_element()
}

fn render_transfer_progress_cell(job: &TransferPanelJob) -> AnyElement {
    let id = job.id;
    let selector = id.selector();
    let labels = transfer_progress_labels(job);

    div()
        .id(SharedString::from(format!("transfer-progress-{selector}")))
        .debug_selector(move || format!("transfer-progress-{selector}"))
        .flex()
        .items_center()
        .w(px(TRANSFER_PROGRESS_WIDTH))
        .h_full()
        .flex_shrink_0()
        .px(px(12.0))
        .gap(px(10.0))
        .child(transfer_progress_bar(job))
        .child(
            div()
                .w(px(34.0))
                .flex_shrink_0()
                .text_color(rgb(TRANSFER_TEXT_PRIMARY))
                .child(labels.primary),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(11.0))
                .text_color(rgb(TRANSFER_TEXT_TERTIARY))
                .child(labels.secondary),
        )
        .into_any_element()
}

fn transfer_progress_bar(job: &TransferPanelJob) -> AnyElement {
    let (color, track) = transfer_progress_colors(job.state);
    let id = job.id;
    let selector = job.id.selector();
    let bar = div()
        .id(SharedString::from(format!(
            "transfer-progress-bar-{selector}"
        )))
        .debug_selector(move || format!("transfer-progress-bar-{}", id.selector()))
        .relative()
        .w(px(92.0))
        .h(px(4.0))
        .flex_shrink_0()
        .overflow_hidden()
        .rounded(px(2.0))
        .bg(rgb(track));

    if let Some(percentage) = job.percentage {
        bar.child(
            div()
                .absolute()
                .left(px(0.0))
                .top(px(0.0))
                .bottom(px(0.0))
                .w(relative(f32::from(percentage) / 100.0))
                .bg(rgb(color)),
        )
        .into_any_element()
    } else if job.indeterminate {
        let animation_id = SharedString::from(format!("transfer-indeterminate-{selector}"));
        bar.child(
            div()
                .absolute()
                .top(px(0.0))
                .bottom(px(0.0))
                .bg(rgb(color))
                .with_animation(
                    animation_id,
                    Animation::new(Duration::from_millis(1_400)).repeat(),
                    |segment, delta| {
                        let left = -0.30 + (1.30 * delta);
                        segment.left(relative(left)).w(relative(0.30))
                    },
                ),
        )
        .into_any_element()
    } else {
        bar.into_any_element()
    }
}

fn render_transfer_actions(
    job: &TransferPanelJob,
    on_control: TransferControlHandler,
) -> AnyElement {
    let id = job.id;
    let selector = id.selector();
    div()
        .id(SharedString::from(format!("transfer-actions-{selector}")))
        .debug_selector(move || format!("transfer-actions-{selector}"))
        .flex()
        .items_center()
        .justify_end()
        .w(px(TRANSFER_ACTIONS_WIDTH))
        .h_full()
        .flex_shrink_0()
        .px(px(8.0))
        .gap(px(4.0))
        .children(
            transfer_row_actions(job)
                .into_iter()
                .map(|action| render_transfer_action_button(id, action, on_control.clone())),
        )
        .into_any_element()
}

fn render_transfer_action_button(
    id: TransferJobId,
    action: TransferAction,
    on_control: TransferControlHandler,
) -> AnyElement {
    let selector = id.selector();
    div()
        .id(SharedString::from(format!(
            "transfer-{}-{selector}",
            action.key
        )))
        .debug_selector(move || format!("transfer-{}-{selector}", action.key))
        .flex()
        .items_center()
        .justify_center()
        .w(px(TRANSFER_ACTION_BUTTON_SIZE))
        .h(px(TRANSFER_ACTION_BUTTON_SIZE))
        .flex_shrink_0()
        .rounded(px(2.0))
        .cursor_pointer()
        .font(super::icons::nav_icon_font())
        .text_size(px(12.0))
        .text_color(rgb(if action.destructive {
            TRANSFER_DANGER
        } else {
            TRANSFER_BLUE
        }))
        .hover(move |style| {
            style.bg(rgb(if action.destructive {
                TRANSFER_DANGER_HOVER
            } else {
                TRANSFER_BLUE_HOVER
            }))
        })
        .active(|style| style.opacity(0.72))
        .tooltip(explorer_tooltip(action.label))
        .child(action.glyph)
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_mouse_down(MouseButton::Right, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_click(move |event: &ClickEvent, window, cx| {
            if !event.standard_click() {
                cx.stop_propagation();
                return;
            }
            on_control(id, action.key, window, cx);
            cx.stop_propagation();
        })
        .into_any_element()
}

fn render_transfer_detail_band(
    job: TransferPanelJob,
    on_control: TransferControlHandler,
) -> AnyElement {
    let id = job.id;
    let selector = id.selector();
    let show_conflict_actions =
        job.state == State::Attention && job.is_server() && job.edit.is_none();
    div()
        .id(SharedString::from(format!("transfer-detail-{selector}")))
        .debug_selector(move || format!("transfer-detail-{selector}"))
        .flex()
        .flex_row()
        .items_center()
        .w_full()
        .min_h(px(36.0))
        .px(px(12.0))
        .py(px(6.0))
        .gap(px(12.0))
        .bg(rgb(TRANSFER_AMBER_SURFACE))
        .border_t_1()
        .border_color(rgb(TRANSFER_AMBER_TRACK))
        .text_size(px(11.0))
        .text_color(rgb(TRANSFER_AMBER))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .when(job.state == State::Attention, |details| {
                    details.child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(job.message.clone()),
                    )
                })
                .children(job.warnings.into_iter().map(|warning| div().child(warning))),
        )
        .when(show_conflict_actions, |details| {
            details.child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap(px(6.0))
                    .children(conflict_actions().into_iter().map(|action| {
                        render_conflict_action_button(id, action, on_control.clone())
                    })),
            )
        })
        .into_any_element()
}

fn render_conflict_action_button(
    id: TransferJobId,
    action: TransferAction,
    on_control: TransferControlHandler,
) -> AnyElement {
    let selector = id.selector();
    div()
        .id(SharedString::from(format!(
            "transfer-{}-{selector}",
            action.key
        )))
        .debug_selector(move || format!("transfer-{}-{selector}", action.key))
        .flex()
        .items_center()
        .justify_center()
        .h(px(26.0))
        .px(px(9.0))
        .flex_shrink_0()
        .rounded(px(2.0))
        .border_1()
        .border_color(rgb(TRANSFER_AMBER_BORDER))
        .bg(rgb(TRANSFER_SURFACE))
        .cursor_pointer()
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(TRANSFER_AMBER_TEXT))
        .hover(|style| style.bg(rgb(TRANSFER_AMBER_TRACK)))
        .active(|style| style.opacity(0.72))
        .child(action.label)
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_mouse_down(MouseButton::Right, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_click(move |event: &ClickEvent, window, cx| {
            if !event.standard_click() {
                cx.stop_propagation();
                return;
            }
            on_control(id, action.key, window, cx);
            cx.stop_propagation();
        })
        .into_any_element()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct TransferAction {
    key: &'static str,
    label: &'static str,
    glyph: &'static str,
    destructive: bool,
}

fn transfer_row_actions(job: &TransferPanelJob) -> Vec<TransferAction> {
    if let Some(edit) = job.edit {
        let mut actions = Vec::new();
        if job.state == State::Attention {
            actions.push(TransferAction {
                key: "retry_edit",
                label: "Retry upload",
                glyph: TRANSFER_ACTION_RESUME,
                destructive: false,
            });
        }
        if edit != EditStatus::Opening {
            actions.push(TransferAction {
                key: "show_edit",
                label: "Show local copy",
                glyph: "\u{E838}",
                destructive: false,
            });
        }
        if matches!(edit, EditStatus::Watching | EditStatus::Uploading) {
            actions.push(TransferAction {
                key: "stop_edit",
                label: "Stop watching",
                glyph: TRANSFER_ACTION_DISMISS,
                destructive: false,
            });
        }
        return actions;
    }
    if !job.is_server() {
        return job
            .download_active
            .then_some(TransferAction {
                key: "cancel",
                label: "Cancel",
                glyph: TRANSFER_ACTION_CANCEL,
                destructive: true,
            })
            .into_iter()
            .collect();
    }
    let idle = matches!(
        job.state,
        State::Paused | State::Attention | State::Cancelled
    );
    let mut actions = Vec::with_capacity(3);
    if idle {
        actions.push(TransferAction {
            key: "resume",
            label: "Resume",
            glyph: TRANSFER_ACTION_RESUME,
            destructive: false,
        });
    } else if job.state != State::Completed {
        actions.push(TransferAction {
            key: "pause",
            label: "Pause",
            glyph: TRANSFER_ACTION_PAUSE,
            destructive: false,
        });
    }
    if !matches!(job.state, State::Completed | State::Cancelled) {
        actions.push(TransferAction {
            key: "cancel",
            label: "Cancel",
            glyph: TRANSFER_ACTION_CANCEL,
            destructive: true,
        });
    }
    if matches!(job.state, State::Completed | State::Cancelled) && !job.retained_partials {
        actions.push(TransferAction {
            key: "dismiss",
            label: "Dismiss",
            glyph: TRANSFER_ACTION_DISMISS,
            destructive: false,
        });
    }
    if (idle || job.state == State::Completed) && job.retained_partials {
        actions.push(TransferAction {
            key: "discard",
            label: "Discard partials",
            glyph: TRANSFER_ACTION_DISCARD,
            destructive: true,
        });
    }
    actions
}

fn conflict_actions() -> [TransferAction; 4] {
    [
        TransferAction {
            key: "replace",
            label: "Replace all",
            glyph: "",
            destructive: false,
        },
        TransferAction {
            key: "skip",
            label: "Skip conflicts",
            glyph: "",
            destructive: false,
        },
        TransferAction {
            key: "keep",
            label: "Keep both",
            glyph: "",
            destructive: false,
        },
        TransferAction {
            key: "skip_item",
            label: "Skip this item",
            glyph: "",
            destructive: false,
        },
    ]
}

fn transfer_progress_colors(state: State) -> (u32, u32) {
    match state {
        State::Attention => (TRANSFER_AMBER, TRANSFER_AMBER_TRACK),
        State::Paused | State::Cancelled => (TRANSFER_TEXT_TERTIARY, TRANSFER_NEUTRAL_TRACK),
        _ => (TRANSFER_GREEN, TRANSFER_GREEN_TRACK),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct TransferProgressLabels {
    primary: String,
    secondary: String,
}

fn transfer_progress_labels(job: &TransferPanelJob) -> TransferProgressLabels {
    if let Some(edit) = job.edit
        && job.state != State::Transferring
    {
        return TransferProgressLabels {
            primary: String::new(),
            secondary: match (edit, job.state) {
                (_, State::Attention) => "Upload pending",
                (EditStatus::Watching, _) => "Watching for changes",
                (EditStatus::Opening, _) => "Opening",
                _ => "Saving changes",
            }
            .into(),
        };
    }
    match job.percentage {
        Some(percentage) => TransferProgressLabels {
            primary: format!("{percentage}%"),
            secondary: job
                .total
                .map(|total| transfer_size_pair(job.bytes, total))
                .unwrap_or_else(|| job.progress_status.clone()),
        },
        None => TransferProgressLabels {
            primary: String::new(),
            secondary: if job.bytes > 0 {
                transfer_size(job.bytes)
            } else {
                job.progress_status.clone()
            },
        },
    }
}

fn transfer_size(bytes: u64) -> String {
    use super::formatting::format_size_parts;
    let (value, unit) = format_size_parts(bytes);
    format!("{value} {unit}")
}

fn transfer_size_pair(bytes: u64, total: u64) -> String {
    use super::formatting::format_size_parts;
    let (bytes_value, bytes_unit) = format_size_parts(bytes);
    let (total_value, total_unit) = format_size_parts(total);
    if bytes_unit == total_unit {
        format!("{bytes_value} / {total_value} {total_unit}")
    } else {
        format!("{bytes_value} {bytes_unit} / {total_value} {total_unit}")
    }
}

fn transfer_speed_text(job: &TransferPanelJob) -> String {
    use super::formatting::format_size_parts;
    if job.state != State::Transferring {
        return "~".to_owned();
    }
    let Some(speed) = job.speed.filter(|speed| speed.is_finite() && *speed >= 0.0) else {
        return "~".to_owned();
    };
    let (value, unit) = format_size_parts(speed.round() as u64);
    format!("{value} {unit}/s")
}

fn transfer_name_tooltip(title: &str, message: &str) -> String {
    let message = message.trim();
    if message.is_empty() || message == title {
        title.to_owned()
    } else {
        format!("{title}\n{message}")
    }
}

fn transfer_remaining_text(job: &TransferPanelJob) -> String {
    use super::formatting::format_transfer_remaining;
    if job.state != State::Transferring {
        return "~".to_owned();
    }
    job.remaining
        .map(format_transfer_remaining)
        .unwrap_or_else(|| "~".to_owned())
}

fn transfer_count_label(count: usize) -> String {
    count.to_string()
}

fn attention_count_label(count: usize) -> String {
    format!(
        "{count} need{} attention",
        if count == 1 { "s" } else { "" }
    )
}

#[cfg(test)]
mod tests {
    use super::super::remote_transfer::{JobSnapshot, State};
    use super::*;
    use crate::explorer::{
        selection::SelectionModifiers,
        test_support::{TempDir, selected_names, test_view_entity_at_path, test_view_with_entries},
    };
    use std::{fs, path::PathBuf};

    #[test]
    fn edit_rows_only_offer_edit_actions() {
        let mut snapshot = JobSnapshot::for_test(State::Completed);
        snapshot.edit = Some(EditStatus::Watching);
        let mut job = TransferPanelJob::from_server(snapshot);
        let actions = |job: &TransferPanelJob| {
            transfer_row_actions(job)
                .into_iter()
                .map(|a| a.key)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            transfer_progress_labels(&job).secondary,
            "Watching for changes"
        );
        assert_eq!(actions(&job), ["show_edit", "stop_edit"]);
        job.state = State::Attention;
        assert_eq!(actions(&job), ["retry_edit", "show_edit", "stop_edit"]);
        job.edit = Some(EditStatus::Stopped);
        assert_eq!(actions(&job), ["retry_edit", "show_edit"]);
    }

    #[test]
    fn transfer_ui_updates_are_limited_to_twice_per_second() {
        assert_eq!(TRANSFER_UI_UPDATE_INTERVAL, Duration::from_millis(500));
    }

    #[gpui::test]
    fn mixed_transfer_completion_waits_for_the_last_unfinished_row(cx: &mut gpui::TestAppContext) {
        let temp = tempfile::tempdir().expect("temp directory");
        let (view, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.download_notice_rows = vec![download_row(7, DownloadNoticeStatus::Connecting)];
                view.apply_remote_transfer_snapshots(
                    vec![JobSnapshot::for_test(State::Completed)],
                    cx,
                );
            });
        });
        cx.executor().advance_clock(TRANSFER_COMPLETION_RETENTION);
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.download_notice_rows.len(), 1);
            assert_eq!(view.remote_transfer_snapshots.len(), 1);
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.download_notice_rows[0].status = DownloadNoticeStatus::Completed;
                view.update_transfer_completion_retention(cx);
            });
        });
        cx.executor().advance_clock(Duration::from_secs(4));
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.download_notice_rows.len(), 1);
            assert_eq!(view.remote_transfer_snapshots.len(), 1);
        });
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert!(view.download_notice_rows.is_empty());
            assert!(view.remote_transfer_snapshots.is_empty());
        });
    }

    #[gpui::test]
    fn server_completion_restarts_retention_and_preserves_collapsed_state(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = tempfile::tempdir().expect("temp directory");
        let (view, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                let mut first = JobSnapshot::for_test(State::Transferring);
                first.id = 1;
                view.apply_remote_transfer_snapshots(vec![first], cx);
                view.remote_transfer_panel_collapsed = true;
                let mut first = JobSnapshot::for_test(State::Completed);
                first.id = 1;
                view.apply_remote_transfer_snapshots(vec![first], cx);
            });
        });
        cx.executor().advance_clock(Duration::from_secs(4));
        cx.run_until_parked();

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                let mut first = JobSnapshot::for_test(State::Completed);
                first.id = 1;
                let mut second = JobSnapshot::for_test(State::Transferring);
                second.id = 2;
                view.apply_remote_transfer_snapshots(vec![first, second], cx);
                view.remote_transfer_panel_collapsed = true;
                let mut first = JobSnapshot::for_test(State::Completed);
                first.id = 1;
                let mut second = JobSnapshot::for_test(State::Completed);
                second.id = 2;
                view.apply_remote_transfer_snapshots(vec![first, second], cx);
            });
        });
        cx.executor().advance_clock(Duration::from_secs(4));
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.remote_transfer_snapshots.len(), 2);
            assert!(view.remote_transfer_panel_collapsed);
        });
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert!(view.remote_transfer_snapshots.is_empty());
            assert!(view.remote_transfer_panel_collapsed);
        });
    }

    #[gpui::test]
    fn warning_and_attention_server_rows_are_not_auto_dismissed(cx: &mut gpui::TestAppContext) {
        let temp = tempfile::tempdir().expect("temp directory");
        let (view, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                let mut warning = JobSnapshot::for_test(State::Completed);
                warning.id = 1;
                warning.auto_dismiss = false;
                warning.warnings = vec!["Timestamp could not be preserved".to_owned()];
                let mut attention = JobSnapshot::for_test(State::Attention);
                attention.id = 2;
                view.apply_remote_transfer_snapshots(vec![warning, attention], cx);
            });
        });
        cx.executor().advance_clock(TRANSFER_COMPLETION_RETENTION);
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.remote_transfer_snapshots.len(), 2);
            assert!(view.transfer_completion_cleanup_task.is_none());
        });
    }

    struct Panel {
        jobs: Vec<TransferPanelJob>,
        collapsed: bool,
    }

    impl gpui::Render for Panel {
        fn render(&mut self, _: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                div()
                    .debug_selector(|| "transfer-space".into())
                    .w_full()
                    .child(render_transfer_panel(
                        TransferPanelParts {
                            jobs: self.jobs.clone(),
                            native_icons: HashMap::new(),
                        },
                        self.collapsed,
                        cx.listener(|panel, _: &ClickEvent, _, cx| {
                            panel.collapsed = !panel.collapsed;
                            cx.notify();
                        }),
                        Rc::new(|_, _, _, _| {}),
                        Rc::new(|_, _, _, _| {}),
                        cx,
                    )),
            )
        }
    }

    struct InteractivePanel {
        job: TransferPanelJob,
        reveals: Vec<(TransferJobId, TransferRevealSide)>,
    }

    impl gpui::Render for InteractivePanel {
        fn render(&mut self, _: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
            let entity = cx.entity();
            div().size_full().child(render_transfer_panel(
                TransferPanelParts {
                    jobs: vec![self.job.clone()],
                    native_icons: HashMap::new(),
                },
                false,
                cx.listener(|_, _: &ClickEvent, _, cx| cx.stop_propagation()),
                Rc::new(move |id, side, _, cx| {
                    let _ = entity.update(cx, |panel, cx| {
                        panel.reveals.push((id, side));
                        cx.notify();
                    });
                }),
                Rc::new(|_, _, _, _| {}),
                cx,
            ))
        }
    }

    #[gpui::test]
    fn transfer_rows_map_primary_and_secondary_clicks_without_activating_from_controls(
        cx: &mut gpui::TestAppContext,
    ) {
        let (panel, cx) = cx.add_window_view(|_, _| InteractivePanel {
            job: TransferPanelJob::from_server(JobSnapshot::for_test(State::Transferring)),
            reveals: Vec::new(),
        });
        cx.run_until_parked();

        let row = cx.debug_bounds("transfer-row-server-123").unwrap();
        let row_position = gpui::point(row.origin.x + px(180.0), row.center().y);
        cx.simulate_mouse_down(row_position, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_up(row_position, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_down(row_position, MouseButton::Right, gpui::Modifiers::default());
        cx.simulate_mouse_up(row_position, MouseButton::Right, gpui::Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&panel, |panel, _| {
            assert_eq!(
                panel.reveals,
                vec![
                    (TransferJobId::Server(123), TransferRevealSide::Destination),
                    (TransferJobId::Server(123), TransferRevealSide::Source),
                ]
            );
        });

        let pause = cx
            .debug_bounds("transfer-pause-server-123")
            .unwrap()
            .center();
        cx.simulate_mouse_down(pause, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_up(pause, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_down(pause, MouseButton::Right, gpui::Modifiers::default());
        cx.simulate_mouse_up(pause, MouseButton::Right, gpui::Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&panel, |panel, _| assert_eq!(panel.reveals.len(), 2));
    }

    #[gpui::test]
    fn download_rows_reveal_on_left_click_but_not_right_click_or_cancel(
        cx: &mut gpui::TestAppContext,
    ) {
        let row = download_row(7, DownloadNoticeStatus::Connecting);
        let (panel, cx) = cx.add_window_view(|_, _| InteractivePanel {
            job: TransferPanelJob::from_download(&row, Some(1)),
            reveals: Vec::new(),
        });
        cx.run_until_parked();
        let row = cx.debug_bounds("transfer-row-download-1-7").unwrap();
        let position = gpui::point(row.origin.x + px(180.0), row.center().y);
        cx.simulate_click(position, gpui::Modifiers::default());
        cx.simulate_mouse_down(position, MouseButton::Right, gpui::Modifiers::default());
        cx.simulate_mouse_up(position, MouseButton::Right, gpui::Modifiers::default());
        cx.run_until_parked();
        let cancel = cx
            .debug_bounds("transfer-cancel-download-1-7")
            .unwrap()
            .center();
        cx.simulate_click(cancel, gpui::Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&panel, |panel, _| {
            assert_eq!(
                panel.reveals,
                vec![(
                    TransferJobId::Download {
                        owner: Some(1),
                        id: 7
                    },
                    TransferRevealSide::Destination
                )]
            )
        });
    }

    #[gpui::test]
    fn url_row_opens_destination_then_selects_the_collision_renamed_file(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::super::download::DownloadResult;
        let temp = TempDir::new();
        let initial = temp.path().join("initial");
        let destination = temp.path().join("destination");
        fs::create_dir_all(&initial).unwrap();
        fs::create_dir_all(&destination).unwrap();
        fs::write(destination.join("file.zip"), b"existing").unwrap();
        let (view, cx) = test_view_entity_at_path(cx, initial.clone());
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                let mut row = download_row(7, DownloadNoticeStatus::Connecting);
                row.destination = destination.clone();
                row.file_name = "file.zip".to_owned();
                view.download_notice_rows.push(row);
                cx.notify();
            })
        });
        cx.run_until_parked();
        let row = cx.debug_bounds("transfer-row-download-7").unwrap();
        cx.simulate_click(row.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.path, destination);
            assert!(view.selected_paths().is_empty());
            assert!(view.pending_transfer_reveal.is_some());
            assert_eq!(view.back_stack.last(), Some(&initial.clone().into()));
        });
        let final_path = destination.join("file (2).zip");
        fs::write(&final_path, b"downloaded").unwrap();
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.complete_download(7, Ok(DownloadResult::File(final_path.clone())), cx)
            })
        });
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.selected_paths(), vec![final_path.clone()]);
            assert_eq!(
                view.download_notice_rows[0].output_paths,
                vec![final_path.clone()]
            );
            assert!(view.pending_transfer_reveal.is_none());
        });
        let history_length = cx.read_entity(&view, |view, _| view.back_stack.len());
        let row = cx.debug_bounds("transfer-row-download-7").unwrap();
        cx.simulate_click(row.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.selected_paths(), vec![final_path]);
            assert_eq!(view.back_stack.len(), history_length);
        });
    }

    #[gpui::test]
    fn video_row_reveals_final_media_in_its_actual_output_directory(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let initial = temp.path().join("initial");
        let actual = temp.path().join("custom output");
        fs::create_dir_all(&initial).unwrap();
        fs::create_dir_all(&actual).unwrap();
        let media = actual.join("Final video.mkv");
        let audio = actual.join("Final audio.m4a");
        let elsewhere = initial.join("Other.mp4");
        for path in [&media, &audio, &elsewhere] {
            fs::write(path, b"media").unwrap();
        }
        let (view, cx) = test_view_entity_at_path(cx, initial.clone());
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                let mut row = download_row(7, DownloadNoticeStatus::Completed);
                row.kind = DownloadNoticeKind::Video {
                    site_domain: "example.com".to_owned(),
                };
                row.destination = initial.clone();
                row.output_paths = vec![media.clone(), audio.clone(), elsewhere];
                view.download_notice_rows.push(row);
                cx.notify();
            })
        });
        cx.run_until_parked();
        let row = cx.debug_bounds("transfer-row-download-7").unwrap();
        cx.simulate_click(row.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.path, actual);
            let selected = view.selected_paths();
            assert_eq!(selected.len(), 2);
            assert!(selected.contains(&media) && selected.contains(&audio));
            assert!(view.pending_transfer_reveal.is_none());
        });
    }

    #[gpui::test]
    fn download_reveal_handles_missing_rows_metadata_and_destinations(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = TempDir::new();
        let missing = temp.path().join("removed folder");
        let (view, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                assert!(view.download_reveal_target(999).is_none());
                let mut row = download_row(7, DownloadNoticeStatus::Completed);
                row.kind = DownloadNoticeKind::Video {
                    site_domain: "example.com".to_owned(),
                };
                row.destination = missing.clone();
                view.download_notice_rows.push(row);
                let (target, active) = view.download_reveal_target(7).unwrap();
                assert_eq!(target.directory, missing);
                assert!(target.paths.is_empty());
                view.reveal_download_transfer(cx.entity_id(), 7, target, active, cx);
            })
        });
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.path, missing);
            assert!(view.read_error.is_some());
            assert!(view.pending_transfer_reveal.is_none());
        });
    }

    #[gpui::test]
    fn download_completion_respects_manual_navigation_selection_and_failure(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::super::download::DownloadResult;
        let temp = TempDir::new();
        let destination = temp.path().join("destination");
        fs::create_dir_all(&destination).unwrap();
        let other = destination.join("other.txt");
        let final_path = destination.join("final.mp4");
        fs::write(&other, b"existing").unwrap();
        fs::write(&final_path, b"media").unwrap();
        let (view, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());
        for (id, action) in [(1, "select"), (2, "navigate"), (3, "fail"), (4, "cancel")] {
            cx.update(|_, app| {
                view.update(app, |view, cx| {
                    let mut row = download_row(id, DownloadNoticeStatus::Connecting);
                    row.destination = destination.clone();
                    row.kind = DownloadNoticeKind::Video {
                        site_domain: "example.com".to_owned(),
                    };
                    view.download_notice_rows.push(row);
                    let (target, active) = view.download_reveal_target(id).unwrap();
                    view.reveal_download_transfer(cx.entity_id(), id, target, active, cx);
                    // Remote polling must leave pending download reveals intact.
                    view.reconcile_pending_transfer_reveal(&[], cx);
                    assert!(view.pending_transfer_reveal.is_some());
                    cx.notify();
                })
            });
            cx.run_until_parked();
            cx.update(|_, app| {
                view.update(app, |view, cx| {
                    match action {
                        "select" => {
                            let entry = view
                                .entries
                                .iter()
                                .find(|entry| entry.path == other)
                                .unwrap()
                                .clone();
                            view.apply_entry_mouse_down_selection(
                                &entry,
                                SelectionModifiers::default(),
                            );
                        }
                        "navigate" => view.navigate_to_directory_with_watcher(
                            temp.path().to_path_buf(),
                            HistoryMode::Record,
                            cx,
                        ),
                        _ => {}
                    }
                    if action == "cancel" {
                        view.cancel_download(id, cx);
                    } else if action == "fail" {
                        view.complete_download(id, Err("failed".to_owned()), cx);
                    } else {
                        view.complete_download(
                            id,
                            Ok(DownloadResult::Video(vec![final_path.clone()])),
                            cx,
                        );
                    }
                })
            });
            cx.run_until_parked();
            cx.read_entity(&view, |view, _| {
                assert!(view.pending_transfer_reveal.is_none());
                if action == "select" {
                    assert_eq!(view.selected_paths(), vec![other.clone()]);
                }
                if action == "navigate" {
                    assert_eq!(view.path, temp.path());
                }
                assert!(!view.selected_paths().contains(&final_path));
            });
        }
    }

    #[gpui::test]
    fn transfer_reveal_navigates_current_view_and_selects_top_level_items(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = TempDir::new();
        let initial = temp.path().join("initial");
        let source = temp.path().join("source");
        let destination = temp.path().join("destination");
        fs::create_dir_all(&initial).unwrap();
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&destination).unwrap();
        for directory in [&source, &destination] {
            fs::write(directory.join("a.txt"), b"a").unwrap();
            fs::write(directory.join("b.txt"), b"b").unwrap();
        }
        let (view, cx) = test_view_entity_at_path(cx, initial.clone());

        cx.update(|_, app| {
            view.update(app, |explorer, cx| {
                let mut job = JobSnapshot::for_test(State::Completed);
                job.source_reveal.directory = source.clone();
                job.source_reveal.paths = vec![source.join("a.txt"), source.join("b.txt")];
                job.destination_reveal.directory = destination.clone();
                job.destination_reveal.paths =
                    vec![destination.join("a.txt"), destination.join("b.txt")];
                explorer.remote_transfer_snapshots = vec![job];
                explorer.reveal_remote_transfer(123, TransferRevealSide::Destination, cx);
            });
        });
        cx.run_until_parked();
        cx.read_entity(&view, |explorer, _| {
            assert_eq!(explorer.path, destination);
            assert_eq!(selected_names(explorer), vec!["a.txt", "b.txt"]);
            assert_eq!(explorer.back_stack.last(), Some(&initial.clone().into()));
        });

        let history_len = cx.read_entity(&view, |explorer, _| explorer.back_stack.len());
        cx.update(|_, app| {
            view.update(app, |explorer, cx| {
                explorer.clear_selection();
                explorer.reveal_remote_transfer(123, TransferRevealSide::Destination, cx);
            });
        });
        cx.run_until_parked();
        cx.read_entity(&view, |explorer, _| {
            assert_eq!(explorer.path, destination);
            assert_eq!(selected_names(explorer), vec!["a.txt", "b.txt"]);
            assert_eq!(explorer.back_stack.len(), history_len);
        });

        cx.update(|_, app| {
            view.update(app, |explorer, cx| {
                explorer.reveal_remote_transfer(123, TransferRevealSide::Source, cx);
            });
        });
        cx.run_until_parked();
        cx.read_entity(&view, |explorer, _| {
            assert_eq!(explorer.path, source);
            assert_eq!(selected_names(explorer), vec!["a.txt", "b.txt"]);
        });
    }

    #[gpui::test]
    fn in_flight_destination_reveal_selects_the_item_after_completion(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = TempDir::new();
        let initial = temp.path().join("initial");
        let destination = temp.path().join("destination");
        fs::create_dir_all(&initial).unwrap();
        fs::create_dir_all(&destination).unwrap();
        let target = destination.join("later.txt");
        let (view, cx) = test_view_entity_at_path(cx, initial);

        cx.update(|_, app| {
            view.update(app, |explorer, cx| {
                let mut job = JobSnapshot::for_test(State::Transferring);
                job.destination_reveal.directory = destination.clone();
                job.destination_reveal.paths = vec![target.clone()];
                explorer.remote_transfer_snapshots = vec![job];
                explorer.reveal_remote_transfer(123, TransferRevealSide::Destination, cx);
            });
        });
        cx.run_until_parked();
        cx.read_entity(&view, |explorer, _| {
            assert_eq!(explorer.path, destination);
            assert!(selected_names(explorer).is_empty());
            assert!(explorer.pending_transfer_reveal.is_some());
        });

        fs::write(&target, b"arrived").unwrap();
        cx.update(|_, app| {
            view.update(app, |explorer, cx| {
                assert!(explorer.complete_pending_transfer_reveal(&[], cx));
            });
        });
        cx.run_until_parked();
        cx.read_entity(&view, |explorer, _| {
            assert_eq!(selected_names(explorer), vec!["later.txt"]);
            assert!(explorer.pending_transfer_reveal.is_none());
        });
    }

    #[gpui::test]
    fn manual_navigation_cancels_an_in_flight_destination_reveal(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let initial = temp.path().join("initial");
        let destination = temp.path().join("destination");
        fs::create_dir_all(&initial).unwrap();
        fs::create_dir_all(&destination).unwrap();
        let (view, cx) = test_view_entity_at_path(cx, initial.clone());

        cx.update(|_, app| {
            view.update(app, |explorer, cx| {
                let mut job = JobSnapshot::for_test(State::Transferring);
                job.destination_reveal.directory = destination.clone();
                job.destination_reveal.paths = vec![destination.join("later.txt")];
                explorer.remote_transfer_snapshots = vec![job];
                explorer.reveal_remote_transfer(123, TransferRevealSide::Destination, cx);
            });
        });
        cx.run_until_parked();

        cx.update(|_, app| {
            view.update(app, |explorer, cx| {
                explorer.navigate_to_directory_with_watcher(
                    initial.clone(),
                    HistoryMode::Record,
                    cx,
                );
            });
        });
        cx.run_until_parked();
        cx.read_entity(&view, |explorer, _| {
            assert_eq!(explorer.path, initial);
            assert!(explorer.pending_transfer_reveal.is_none());
        });
    }

    #[test]
    fn explicit_entry_selection_cancels_a_pending_transfer_reveal() {
        let mut view = test_view_with_entries(&["other.txt"]);
        view.pending_transfer_reveal = Some(PendingTransferReveal {
            job_id: TransferRevealJob::Server(123),
            target: super::super::remote_transfer::RevealTarget {
                directory: PathBuf::from("selection"),
                paths: vec![PathBuf::from("selection/later.txt")],
            },
        });
        let entry = view.entries[0].clone();
        view.apply_entry_mouse_down_selection(&entry, SelectionModifiers::default());
        assert!(view.pending_transfer_reveal.is_none());
    }

    #[test]
    fn transfer_progress_remaining_and_speed_copy_is_compact_and_separator_free() {
        let mut job = TransferPanelJob::from_server(JobSnapshot::for_test(State::Transferring));
        let labels = transfer_progress_labels(&job);
        assert_eq!(labels.primary, "50%");
        assert_eq!(labels.secondary, "512 bytes / 1.0 KB");
        assert_eq!(transfer_speed_text(&job), "512 bytes/s");
        for forbidden in ["...", "â€¦", "Â·"] {
            assert!(!labels.primary.contains(forbidden));
            assert!(!labels.secondary.contains(forbidden));
            assert!(!transfer_speed_text(&job).contains(forbidden));
        }
        assert_eq!(transfer_remaining_text(&job), "1s");

        job.bytes = 2 * super::super::constants::MB_BYTES;
        job.total = Some(10 * super::super::constants::MB_BYTES);
        assert_eq!(transfer_progress_labels(&job).secondary, "2.00 / 10.00 MB");

        job.remaining = None;
        assert_eq!(transfer_remaining_text(&job), "~");
        job.state = State::Paused;
        assert_eq!(transfer_remaining_text(&job), "~");
        assert_eq!(transfer_speed_text(&job), "~");

        job.percentage = None;
        job.bytes = 0;
        assert_eq!(
            transfer_progress_labels(&job),
            TransferProgressLabels {
                primary: String::new(),
                secondary: "Preparing".to_owned(),
            }
        );
    }

    #[test]
    fn transfer_speed_uses_file_size_units_and_handles_unavailable_samples() {
        use super::super::constants::{GB_BYTES, KB_BYTES, MB_BYTES, TB_BYTES};

        let mut job = TransferPanelJob::from_server(JobSnapshot::for_test(State::Transferring));
        for (speed, expected) in [
            (0.0, "0 bytes/s"),
            (512.0, "512 bytes/s"),
            ((KB_BYTES + KB_BYTES / 2) as f64, "1.5 KB/s"),
            ((MB_BYTES + 512 * KB_BYTES) as f64, "1.50 MB/s"),
            ((GB_BYTES + 512 * MB_BYTES) as f64, "1.50 GB/s"),
            ((TB_BYTES + 512 * GB_BYTES) as f64, "1.50 TB/s"),
        ] {
            job.speed = Some(speed);
            assert_eq!(transfer_speed_text(&job), expected);
        }

        job.speed = None;
        assert_eq!(transfer_speed_text(&job), "~");
        job.speed = Some(f64::NAN);
        assert_eq!(transfer_speed_text(&job), "~");
        job.speed = Some(-1.0);
        assert_eq!(transfer_speed_text(&job), "~");
        job.state = State::Verifying;
        job.speed = Some(MB_BYTES as f64);
        assert_eq!(transfer_speed_text(&job), "~");
    }

    #[test]
    fn transfer_name_tooltip_keeps_the_file_name_and_state_message() {
        assert_eq!(
            transfer_name_tooltip("report.zip", "Reconnecting"),
            "report.zip\nReconnecting"
        );
        assert_eq!(transfer_name_tooltip("report.zip", ""), "report.zip");
    }

    fn download_row(id: u64, status: DownloadNoticeStatus) -> DownloadNoticeRow {
        DownloadNoticeRow {
            speed_tracker: Default::default(),
            output_paths: Vec::new(),
            id,
            kind: DownloadNoticeKind::File,
            file_name: format!("download-{id}.zip"),
            destination: PathBuf::from("downloads"),
            status,
        }
    }

    #[test]
    fn download_columns_show_live_metrics_and_hide_them_outside_transfers() {
        use super::super::download::DownloadProgress;
        let now = Instant::now();
        let mut row = download_row(1, DownloadNoticeStatus::Connecting);
        row.record_progress(
            DownloadProgress {
                downloaded_bytes: 0,
                total_bytes: None,
            },
            now,
        );
        let initial = TransferPanelJob::from_download_at(&row, None, now);
        assert_eq!(transfer_speed_text(&initial), "~");
        assert_eq!(transfer_remaining_text(&initial), "~");
        row.record_progress(
            DownloadProgress {
                downloaded_bytes: 512,
                total_bytes: None,
            },
            now + Duration::from_secs(1),
        );
        let unknown = TransferPanelJob::from_download_at(&row, None, now + Duration::from_secs(1));
        assert_eq!(transfer_speed_text(&unknown), "512 bytes/s");
        assert_eq!(transfer_remaining_text(&unknown), "~");
        row.record_progress(
            DownloadProgress {
                downloaded_bytes: 512,
                total_bytes: Some(1536),
            },
            now + Duration::from_secs(1),
        );
        let known = TransferPanelJob::from_download_at(&row, None, now + Duration::from_secs(1));
        assert_eq!(transfer_speed_text(&known), "512 bytes/s");
        assert_eq!(transfer_remaining_text(&known), "2s");
        let stalled = TransferPanelJob::from_download_at(&row, None, now + Duration::from_secs(6));
        assert_eq!(transfer_speed_text(&stalled), "0 bytes/s");
        assert_eq!(transfer_remaining_text(&stalled), "~");
        for status in [
            DownloadNoticeStatus::Connecting,
            DownloadNoticeStatus::WaitingForCredentials,
            DownloadNoticeStatus::WaitingForHostConfirmation,
            DownloadNoticeStatus::Completed,
            DownloadNoticeStatus::Failed("failed".to_owned()),
        ] {
            row.status = status;
            let job = TransferPanelJob::from_download_at(&row, None, now + Duration::from_secs(1));
            assert_eq!(transfer_speed_text(&job), "~");
            assert_eq!(transfer_remaining_text(&job), "~");
        }
    }

    #[test]
    fn download_metrics_are_independent_for_concurrent_rows_and_tab_owners() {
        use super::super::download::DownloadProgress;
        let now = Instant::now();
        let mut left = download_row(7, DownloadNoticeStatus::Connecting);
        let mut right = download_row(7, DownloadNoticeStatus::Connecting);
        let mut concurrent = download_row(8, DownloadNoticeStatus::Connecting);
        for (row, bytes, total) in [
            (&mut left, 512, Some(1536)),
            (&mut right, 1024, Some(4096)),
            (&mut concurrent, 256, None),
        ] {
            row.record_progress(
                DownloadProgress {
                    downloaded_bytes: 0,
                    total_bytes: total,
                },
                now,
            );
            row.record_progress(
                DownloadProgress {
                    downloaded_bytes: bytes,
                    total_bytes: total,
                },
                now + Duration::from_secs(1),
            );
        }
        let left = TransferPanelJob::from_download_at(&left, Some(1), now + Duration::from_secs(1));
        let right =
            TransferPanelJob::from_download_at(&right, Some(2), now + Duration::from_secs(1));
        let concurrent =
            TransferPanelJob::from_download_at(&concurrent, Some(1), now + Duration::from_secs(1));
        assert_ne!(left.id, right.id);
        assert_ne!(left.id, concurrent.id);
        assert_eq!(transfer_speed_text(&left), "512 bytes/s");
        assert_eq!(transfer_remaining_text(&left), "2s");
        assert_eq!(transfer_speed_text(&right), "1.0 KB/s");
        assert_eq!(transfer_remaining_text(&right), "3s");
        assert_eq!(transfer_speed_text(&concurrent), "256 bytes/s");
        assert_eq!(transfer_remaining_text(&concurrent), "~");
    }

    #[test]
    fn download_rows_map_progress_attention_and_cancel_capabilities() {
        let known = TransferPanelJob::from_download(
            &download_row(
                1,
                DownloadNoticeStatus::Downloading {
                    downloaded_bytes: 25,
                    total_bytes: Some(100),
                },
            ),
            None,
        );
        assert_eq!(known.id, TransferJobId::Download { owner: None, id: 1 });
        assert_eq!(known.state, State::Transferring);
        assert_eq!(known.percentage, Some(25));
        assert!(!known.indeterminate);
        assert_eq!(
            transfer_progress_labels(&known),
            TransferProgressLabels {
                primary: "25%".to_owned(),
                secondary: "25 / 100 bytes".to_owned(),
            }
        );
        assert_eq!(transfer_speed_text(&known), "~");
        assert_eq!(transfer_remaining_text(&known), "~");
        assert_eq!(
            transfer_row_actions(&known)
                .into_iter()
                .map(|action| action.key)
                .collect::<Vec<_>>(),
            ["cancel"]
        );

        let unknown = TransferPanelJob::from_download(
            &download_row(
                2,
                DownloadNoticeStatus::Downloading {
                    downloaded_bytes: 512,
                    total_bytes: None,
                },
            ),
            None,
        );
        assert_eq!(unknown.percentage, None);
        assert!(unknown.indeterminate);
        assert_eq!(transfer_progress_labels(&unknown).secondary, "512 bytes");

        let waiting = TransferPanelJob::from_download(
            &download_row(3, DownloadNoticeStatus::WaitingForCredentials),
            None,
        );
        assert_eq!(waiting.state, State::Attention);
        assert_eq!(waiting.progress_status, "Waiting");
        assert!(waiting.download_active);

        let failed = TransferPanelJob::from_download(
            &download_row(
                4,
                DownloadNoticeStatus::Failed("Download failed".to_owned()),
            ),
            None,
        );
        assert_eq!(failed.state, State::Attention);
        assert_eq!(failed.message, "Download failed");
        assert!(!failed.indeterminate);
        assert!(transfer_row_actions(&failed).is_empty());

        let completed = TransferPanelJob::from_download(
            &download_row(5, DownloadNoticeStatus::Completed),
            None,
        );
        assert_eq!(completed.state, State::Completed);
        assert_eq!(completed.percentage, Some(100));
        assert_eq!(transfer_progress_labels(&completed).secondary, "Completed");
        assert!(transfer_row_actions(&completed).is_empty());
    }

    #[gpui::test]
    fn mixed_download_and_server_jobs_share_the_transfer_table_and_toolbar(
        cx: &mut gpui::TestAppContext,
    ) {
        let download = TransferPanelJob::from_download(
            &download_row(
                1,
                DownloadNoticeStatus::Downloading {
                    downloaded_bytes: 25,
                    total_bytes: Some(100),
                },
            ),
            None,
        );
        let failed = TransferPanelJob::from_download(
            &download_row(
                2,
                DownloadNoticeStatus::Failed("Download failed".to_owned()),
            ),
            None,
        );
        let server = TransferPanelJob::from_server(JobSnapshot::for_test(State::Transferring));
        let (_, cx) = cx.add_window_view(|_, _| Panel {
            jobs: vec![download, failed, server],
            collapsed: false,
        });
        cx.simulate_resize(gpui::size(px(900.0), px(400.0)));
        cx.run_until_parked();

        let download_row = cx.debug_bounds("transfer-row-download-1").unwrap();
        let failed_row = cx.debug_bounds("transfer-row-download-2").unwrap();
        let server_row = cx.debug_bounds("transfer-row-server-123").unwrap();
        assert!(download_row.origin.y < failed_row.origin.y);
        assert!(failed_row.origin.y < server_row.origin.y);
        assert!(cx.debug_bounds("transfer-cancel-download-1").is_some());
        assert!(cx.debug_bounds("transfer-detail-download-2").is_some());
        assert!(cx.debug_bounds("transfer-replace-download-2").is_none());
        assert!(cx.debug_bounds("transfer-pause-server-123").is_some());

        let toolbar = cx.debug_bounds("transfer-toggle").unwrap();
        let attention = cx.debug_bounds("transfer-attention-count").unwrap();
        let count = cx.debug_bounds("transfer-count").unwrap();
        assert!(attention.origin.x < count.origin.x);
        assert_eq!(
            count.origin.x + count.size.width,
            toolbar.origin.x + toolbar.size.width - px(12.0)
        );
        assert_eq!(TRANSFER_BADGE_RADIUS, 2.0);
    }

    #[gpui::test]
    fn download_cancel_action_from_the_shared_panel_cancels_only_that_download(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        cx.set_global(SettingsState::for_test(
            crate::settings::ExplorerSettings::default(),
        ));
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view = ExplorerView::new_with_focus_handle_for_test(path.clone(), focus_handle);
            view.download_notice_rows = vec![
                DownloadNoticeRow {
                    destination: path.clone(),
                    ..download_row(
                        10,
                        DownloadNoticeStatus::Downloading {
                            downloaded_bytes: 25,
                            total_bytes: Some(100),
                        },
                    )
                },
                DownloadNoticeRow {
                    destination: path,
                    ..download_row(
                        11,
                        DownloadNoticeStatus::Downloading {
                            downloaded_bytes: 50,
                            total_bytes: Some(100),
                        },
                    )
                },
            ];
            view.download_tasks = vec![(10, gpui::Task::ready(())), (11, gpui::Task::ready(()))];
            view
        });
        cx.run_until_parked();

        let cancel = cx
            .debug_bounds("transfer-cancel-download-10")
            .expect("download cancel action")
            .center();
        cx.simulate_mouse_down(cancel, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_up(cancel, MouseButton::Left, gpui::Modifiers::default());
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert_eq!(
                view.download_notice_rows
                    .iter()
                    .map(|row| row.id)
                    .collect::<Vec<_>>(),
                [11]
            );
            assert_eq!(view.download_tasks.len(), 1);
        });
    }

    #[test]
    fn transfer_action_model_preserves_existing_controls() {
        let action_keys = |job: &TransferPanelJob| {
            transfer_row_actions(job)
                .into_iter()
                .map(|action| action.key)
                .collect::<Vec<_>>()
        };
        let mut job = TransferPanelJob::from_server(JobSnapshot::for_test(State::Transferring));
        assert_eq!(action_keys(&job), vec!["pause", "cancel"]);

        job.state = State::Attention;
        assert_eq!(action_keys(&job), vec!["resume", "cancel"]);
        assert_eq!(
            conflict_actions().map(|action| action.key),
            ["replace", "skip", "keep", "skip_item"]
        );

        job.state = State::Cancelled;
        assert_eq!(action_keys(&job), vec!["resume", "dismiss"]);
        job.retained_partials = true;
        assert_eq!(action_keys(&job), vec!["resume", "discard"]);
    }

    #[test]
    fn transfer_counts_are_named_without_punctuation_separators() {
        assert_eq!(transfer_count_label(1), "1");
        assert_eq!(transfer_count_label(3), "3");
        assert_eq!(attention_count_label(1), "1 needs attention");
        assert_eq!(attention_count_label(2), "2 need attention");
    }

    #[test]
    fn transfer_panel_auto_expands_for_new_jobs_and_attention_transitions() {
        let active = JobSnapshot::for_test(State::Transferring);
        assert!(transfer_panel_should_expand(
            &[],
            std::slice::from_ref(&active)
        ));
        assert!(!transfer_panel_should_expand(
            std::slice::from_ref(&active),
            std::slice::from_ref(&active)
        ));

        let mut attention = active.clone();
        attention.state = State::Attention;
        assert!(transfer_panel_should_expand(
            std::slice::from_ref(&active),
            std::slice::from_ref(&attention)
        ));
        assert!(!transfer_panel_should_expand(
            std::slice::from_ref(&attention),
            std::slice::from_ref(&attention)
        ));
        assert!(!transfer_panel_should_expand(&[active], &[]));
    }

    #[gpui::test]
    fn recovered_edit_actions_fit_beside_the_sidebar(cx: &mut gpui::TestAppContext) {
        let mut snapshot = JobSnapshot::for_test(State::Attention);
        snapshot.edit = Some(EditStatus::Stopped);
        snapshot.percentage = None;
        let job = TransferPanelJob::from_server(snapshot);
        assert!(!job.indeterminate);
        let (_, cx) = cx.add_window_view(|_, _| Panel {
            jobs: vec![job],
            collapsed: false,
        });
        cx.simulate_resize(gpui::size(px(800.0), px(240.0)));
        cx.run_until_parked();
        let panel = cx.debug_bounds("transfers").unwrap();
        for action in [
            "transfer-retry_edit-server-123",
            "transfer-show_edit-server-123",
        ] {
            let button = cx.debug_bounds(action).unwrap();
            assert!(button.right() <= panel.right());
        }
        assert!(cx.debug_bounds("transfer-replace-server-123").is_none());
    }

    #[gpui::test]
    fn transfer_panel_renders_details_table_and_attention_band_at_small_width(
        cx: &mut gpui::TestAppContext,
    ) {
        let (panel, cx) = cx.add_window_view(|_, _| Panel {
            jobs: vec![TransferPanelJob::from_server(JobSnapshot::for_test(
                State::Attention,
            ))],
            collapsed: false,
        });
        cx.simulate_resize(gpui::size(px(320.0), px(240.0)));
        cx.run_until_parked();
        let bounds = cx.debug_bounds("transfers").expect("transfer panel");
        assert!(bounds.size.width <= px(320.0));
        assert!(cx.debug_bounds("transfer-filename-server-123").is_some());
        assert!(cx.debug_bounds("transfer-icon-server-123").is_some());
        assert_eq!(
            cx.debug_bounds("transfer-row-server-123")
                .unwrap()
                .size
                .height,
            px(super::super::constants::ROW_HEIGHT)
        );
        assert!(cx.debug_bounds("transfer-columns").is_some());
        for selector in [
            "transfer-column-name",
            "transfer-column-progress",
            "transfer-column-speed",
            "transfer-column-remaining",
            "transfer-column-actions",
        ] {
            assert!(cx.debug_bounds(selector).is_some());
        }
        assert!(cx.debug_bounds("transfer-column-status").is_none());
        assert!(cx.debug_bounds("transfer-status-server-123").is_none());
        assert!(cx.debug_bounds("transfer-progress-server-123").is_some());
        assert!(cx.debug_bounds("transfer-speed-server-123").is_some());
        assert!(cx.debug_bounds("transfer-detail-server-123").is_some());
        assert!(cx.debug_bounds("transfer-replace-server-123").is_some());
        assert!(cx.debug_bounds("transfer-table-scroll").is_some());
        assert!(cx.debug_bounds("transfer-space").unwrap().size.height > px(0.0));

        let toggle = cx
            .debug_bounds("transfer-toggle")
            .expect("transfer tray toggle")
            .center();
        cx.simulate_mouse_down(toggle, gpui::MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_up(toggle, gpui::MouseButton::Left, gpui::Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&panel, |panel, _| assert!(panel.collapsed));
        assert_eq!(
            cx.debug_bounds("transfers").unwrap().size.height,
            px(TRANSFER_TOOLBAR_HEIGHT + 1.0)
        );

        panel.update(cx, |panel, cx| {
            panel.jobs.clear();
            cx.notify();
        });
        cx.run_until_parked();
        // GPUI retains old debug selectors across frames; measure reclaimed layout space.
        assert_eq!(
            cx.debug_bounds("transfer-space").unwrap().size.height,
            px(0.0)
        );
    }

    #[gpui::test]
    fn expanded_transfer_rows_scroll_within_the_capped_tray(cx: &mut gpui::TestAppContext) {
        let jobs = (0..12)
            .map(|id| {
                let mut job = JobSnapshot::for_test(State::Transferring);
                job.id = id;
                TransferPanelJob::from_server(job)
            })
            .collect();
        let (_, cx) = cx.add_window_view(|_, _| Panel {
            jobs,
            collapsed: false,
        });
        cx.simulate_resize(gpui::size(px(900.0), px(700.0)));
        cx.run_until_parked();

        let panel = cx.debug_bounds("transfers").unwrap();
        let rows = cx.debug_bounds("transfer-rows").unwrap();
        assert!(panel.size.height <= px(TRANSFER_PANEL_MAX_HEIGHT + 1.0));
        assert!(rows.size.height < px(12.0 * TRANSFER_ROW_HEIGHT));
    }

    #[gpui::test]
    fn collapsed_transfer_panel_renders_only_the_toolbar(cx: &mut gpui::TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Panel {
            jobs: vec![TransferPanelJob::from_server(JobSnapshot::for_test(
                State::Transferring,
            ))],
            collapsed: true,
        });
        cx.run_until_parked();

        assert!(cx.debug_bounds("transfer-toggle").is_some());
        assert!(cx.debug_bounds("transfer-columns").is_none());
        assert_eq!(
            cx.debug_bounds("transfers").unwrap().size.height,
            px(TRANSFER_TOOLBAR_HEIGHT + 1.0)
        );
    }
}
