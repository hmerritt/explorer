use std::{
    collections::{HashMap, HashSet},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::SystemTime,
};

use bytes::Bytes;
use chrono::{TimeZone, Utc};
use futures::{
    Stream,
    channel::{mpsc, oneshot},
    executor::block_on,
    stream,
};
use mtp_rs::mtp::{
    ByteRange, Capabilities, DownloadPacing, MtpDevice, MtpDeviceInfo, NewObjectInfo, ObjectHandle,
    StorageId,
};
use xxhash_rust::xxh3::xxh3_64;

use crate::explorer::entry::FileEntry;

mod copy;
pub(super) use copy::CopyPlan;

const PORTABLE_OPEN_CACHE_DIRECTORY: &str = "portable-open-v1";
const TRANSFER_BLOCK_SIZE: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct LocationCapabilities {
    pub(super) can_upload: bool,
    pub(super) can_delete: bool,
    pub(super) can_rename: bool,
    pub(super) can_move: bool,
    pub(super) can_copy: bool,
    pub(super) can_create_folder: bool,
    pub(super) supports_partial_download: bool,
    pub(super) supports_thumbnails: bool,
    pub(super) supports_events: bool,
}

impl LocationCapabilities {
    pub(super) fn can_mutate(self) -> bool {
        self.can_upload
            || self.can_delete
            || self.can_rename
            || self.can_move
            || self.can_copy
            || self.can_create_folder
    }

    fn from_mtp(value: Capabilities, writable: bool) -> Self {
        Self {
            can_upload: writable && value.can_upload,
            can_delete: writable && value.can_delete,
            can_rename: writable && value.can_rename,
            can_move: writable && value.can_move,
            can_copy: writable && value.can_copy,
            can_create_folder: writable && value.can_create_folder,
            supports_partial_download: value.supports_partial_download,
            supports_thumbnails: value.supports_thumbnails,
            supports_events: value.supports_events,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PortableDeviceRoot {
    pub(super) label: String,
    pub(super) path: PathBuf,
    pub(super) unavailable_reason: Option<String>,
}

#[derive(Clone, Debug)]
struct PortableNode {
    device_location_id: u64,
    generation: u64,
    storage_id: Option<StorageId>,
    object_handle: Option<ObjectHandle>,
    labels: Vec<String>,
    is_directory: bool,
    size: Option<u64>,
    modified: Option<SystemTime>,
    capabilities: LocationCapabilities,
}

#[derive(Clone, Debug)]
pub(super) struct PortableMetadata {
    pub(super) name: String,
    pub(super) is_directory: bool,
    pub(super) size: Option<u64>,
    pub(super) modified: Option<SystemTime>,
}

#[derive(Clone)]
struct DeviceSession {
    generation: u64,
    device: MtpDevice,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum DeviceOpenTarget {
    #[cfg(not(target_os = "windows"))]
    Serial(String),
    Location(u64),
}

#[derive(Default)]
struct PortableDeviceService {
    state: Mutex<PortableDeviceState>,
}

#[derive(Default)]
struct PortableDeviceState {
    generation: u64,
    discovered: HashMap<u64, MtpDeviceInfo>,
    sessions: HashMap<u64, DeviceSession>,
    queues: HashMap<u64, Arc<DeviceQueue>>,
    workers: HashMap<(u64, Priority), std::sync::mpsc::Sender<DeviceJob>>,
    events: HashMap<u64, EventListener>,
    nodes: HashMap<PathBuf, PortableNode>,
    errors: HashMap<u64, String>,
}

// WPD serializes requests after submission. Arbitrate before submitting, and
// release the turn at each object boundary, never across a recursive copy.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Priority {
    Interactive,
    Transfer,
    Background,
}

#[derive(Default)]
struct Pending {
    busy: bool,
    waiting: [usize; 3],
    consecutive_interactive: usize,
}

#[derive(Default)]
struct DeviceQueue {
    pending: Mutex<Pending>,
    ready: Condvar,
}

struct Turn(Arc<DeviceQueue>);

impl DeviceQueue {
    fn acquire(self: &Arc<Self>, priority: Priority) -> Turn {
        const MAX_INTERACTIVE_BURST: usize = 8;
        let index = priority as usize;
        let transfer = Priority::Transfer as usize;
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.waiting[index] += 1;
        loop {
            // Even continuous navigation must occasionally let a copy advance.
            let next = if pending.consecutive_interactive >= MAX_INTERACTIVE_BURST
                && pending.waiting[transfer] > 0
            {
                transfer
            } else {
                pending.waiting.iter().position(|n| *n > 0).unwrap()
            };
            if !pending.busy && next == index {
                break;
            }
            pending = self.ready.wait(pending).unwrap_or_else(|e| e.into_inner());
        }
        pending.busy = true;
        pending.waiting[index] -= 1;
        pending.consecutive_interactive =
            if priority == Priority::Interactive && pending.waiting[transfer] > 0 {
                pending.consecutive_interactive + 1
            } else {
                0
            };
        Turn(self.clone())
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.0
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .busy = false;
        self.0.ready.notify_all();
    }
}

struct EventListener {
    _stop: oneshot::Sender<()>,
    subscribers: Vec<mpsc::Sender<Vec<PathBuf>>>,
}

fn state_lock() -> MutexGuard<'static, PortableDeviceState> {
    service()
        .state
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

fn service() -> &'static PortableDeviceService {
    static SERVICE: OnceLock<PortableDeviceService> = OnceLock::new();
    SERVICE.get_or_init(PortableDeviceService::default)
}

#[cfg(target_os = "windows")]
const VIRTUAL_ROOT: &str = r"\\explorer.portable\devices";
#[cfg(not(target_os = "windows"))]
const VIRTUAL_ROOT: &str = "/__explorer_portable__/devices";

pub(super) fn virtual_root() -> PathBuf {
    PathBuf::from(VIRTUAL_ROOT)
}

fn device_root(location_id: u64) -> PathBuf {
    virtual_root().join(format!("device-{location_id:016x}"))
}

fn stable_device_id(info: &MtpDeviceInfo) -> u64 {
    if let Some(serial) = info
        .serial_number
        .as_deref()
        .filter(|serial| !serial.trim().is_empty())
    {
        return xxh3_64(
            format!("{:04x}:{:04x}:{serial}", info.vendor_id, info.product_id).as_bytes(),
        );
    }
    // Devices without a serial cannot be followed across USB ports. Their
    // topology location is nevertheless stable across reconnects to the same port.
    xxh3_64(
        format!(
            "{:04x}:{:04x}:location:{:016x}",
            info.vendor_id, info.product_id, info.location_id
        )
        .as_bytes(),
    )
}

fn object_path(parent: &Path, handle: ObjectHandle, name: &str) -> PathBuf {
    let safe_name = name
        .chars()
        .map(|character| {
            if matches!(character, '/' | '\\' | '\0') {
                '_'
            } else {
                character
            }
        })
        .collect::<String>();
    parent.join(format!("object-{:016x}-{safe_name}", handle.0))
}

fn device_label(info: &MtpDeviceInfo) -> String {
    info.product
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .or(info.manufacturer.as_deref())
        .unwrap_or("Portable device")
        .trim()
        .to_owned()
}

pub(super) fn is_portable_path(path: &Path) -> bool {
    path.starts_with(VIRTUAL_ROOT)
}

pub(super) fn portable_device_roots() -> Vec<PortableDeviceRoot> {
    discover_portable_device_roots().unwrap_or_default()
}

pub(super) fn discover_portable_device_roots() -> Option<Vec<PortableDeviceRoot>> {
    let devices = match MtpDevice::list_devices() {
        Ok(devices) => devices,
        Err(error) => {
            eprintln!("portable device discovery failed: {error}");
            return None;
        }
    };
    Some(apply_device_discovery(devices))
}

fn apply_device_discovery(devices: Vec<MtpDeviceInfo>) -> Vec<PortableDeviceRoot> {
    let mut state = service()
        .state
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let present: HashMap<_, _> = devices
        .iter()
        .map(|d| (stable_device_id(d), d.location_id))
        .collect();
    let removed: HashSet<_> = state
        .discovered
        .iter()
        .filter(|(id, info)| present.get(id) != Some(&info.location_id))
        .map(|(&id, _)| id)
        .collect();
    // Dropping the last WPD handle can join a COM thread. Never do that
    // while UI metadata lookups are waiting for this lock.
    let mut retired = Vec::new();
    for id in &removed {
        state.discovered.remove(id);
        state.queues.remove(id);
        state.workers.retain(|(device, _), _| device != id);
        state.events.remove(id);
        state.errors.remove(id);
        if let Some(session) = state.sessions.remove(id) {
            retired.push(session);
        }
    }
    if !removed.is_empty() {
        state
            .nodes
            .retain(|_, node| !removed.contains(&node.device_location_id));
    }

    for device in devices {
        let device_id = stable_device_id(&device);
        let label = device_label(&device);
        let path = device_root(device_id);
        state.nodes.insert(
            path,
            PortableNode {
                device_location_id: device_id,
                generation: 0,
                storage_id: None,
                object_handle: None,
                labels: vec!["This PC".to_owned(), label],
                is_directory: true,
                size: None,
                modified: None,
                capabilities: LocationCapabilities::default(),
            },
        );
        state.discovered.insert(device_id, device);
    }

    let mut roots = state
        .discovered
        .iter()
        .map(|(device_id, device)| PortableDeviceRoot {
            label: device_label(device),
            path: device_root(*device_id),
            unavailable_reason: state.errors.get(device_id).cloned(),
        })
        .collect::<Vec<_>>();
    drop(state);
    drop(retired);
    roots.sort_by(|left, right| {
        left.label
            .to_ascii_lowercase()
            .cmp(&right.label.to_ascii_lowercase())
            .then_with(|| left.path.cmp(&right.path))
    });
    roots
}

fn node(path: &Path) -> Option<PortableNode> {
    if !is_portable_path(path) {
        return None;
    }
    state_lock().nodes.get(path).cloned()
}

fn device_open_target(serial_number: Option<&str>, location_id: u64) -> DeviceOpenTarget {
    #[cfg(target_os = "windows")]
    {
        let _ = serial_number;
        DeviceOpenTarget::Location(location_id)
    }

    #[cfg(not(target_os = "windows"))]
    {
        serial_number
            .filter(|serial| !serial.trim().is_empty())
            .map(str::to_owned)
            .map(DeviceOpenTarget::Serial)
            .unwrap_or(DeviceOpenTarget::Location(location_id))
    }
}

fn device_request(
    current: &PortableNode,
    priority: Priority,
) -> Result<(DeviceSession, Turn), String> {
    let device_id = current.device_location_id;
    let queue = {
        let mut state = state_lock();
        if !state.discovered.contains_key(&device_id) {
            return Err("This portable device is no longer connected.".into());
        }
        state.queues.entry(device_id).or_default().clone()
    };
    let turn = queue.acquire(priority);
    let session = device_session(device_id, &queue)?;
    validate_node_session(current, &session)?;
    Ok((session, turn))
}

fn check_connection(
    state: &PortableDeviceState,
    device_id: u64,
    queue: &Arc<DeviceQueue>,
) -> Result<(), String> {
    if state
        .queues
        .get(&device_id)
        .is_some_and(|q| Arc::ptr_eq(q, queue))
    {
        Ok(())
    } else {
        Err("The portable device was disconnected. Reopen it from Drives.".into())
    }
}

fn current_state(
    device_id: u64,
    turn: &Turn,
) -> Result<MutexGuard<'static, PortableDeviceState>, String> {
    let state = state_lock();
    check_connection(&state, device_id, &turn.0)?;
    Ok(state)
}

fn device_session(device_id: u64, queue: &Arc<DeviceQueue>) -> Result<DeviceSession, String> {
    let device_info;
    {
        let state = service()
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        check_connection(&state, device_id, queue)?;
        if let Some(session) = state.sessions.get(&device_id) {
            return Ok(session.clone());
        }
        device_info = state
            .discovered
            .get(&device_id)
            .cloned()
            .ok_or_else(|| "This portable device is no longer connected.".to_owned())?;
    }

    let opened = match device_open_target(
        device_info.serial_number.as_deref(),
        device_info.location_id,
    ) {
        #[cfg(not(target_os = "windows"))]
        DeviceOpenTarget::Serial(serial) => block_on(MtpDevice::open_by_serial(&serial)),
        DeviceOpenTarget::Location(location_id) => {
            block_on(MtpDevice::open_by_location(location_id))
        }
    };
    let mut state = service()
        .state
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    check_connection(&state, device_id, queue)?;
    match opened {
        Ok(device) => {
            state.generation = state.generation.wrapping_add(1).max(1);
            let session = DeviceSession {
                generation: state.generation,
                device,
            };
            state.errors.remove(&device_id);
            state.sessions.insert(device_id, session.clone());
            Ok(session)
        }
        Err(error) => {
            let message = guidance_for_error(&error);
            state.errors.insert(device_id, message.clone());
            Err(message)
        }
    }
}

fn validate_node_session(node: &PortableNode, session: &DeviceSession) -> Result<(), String> {
    if node.generation != 0 && node.generation != session.generation {
        return Err(
            "This portable-device location is stale. Reopen the device from Drives.".into(),
        );
    }
    Ok(())
}

type DeviceJob = Box<dyn FnOnce() + Send>;

// Bound blocking work to one worker per active class on each device.
// A transfer or a background refresh must never sit ahead of navigation
// in the same FIFO. DeviceQueue chooses between them at each MTP call.
fn worker_for(
    path: &Path,
    priority: Priority,
) -> Result<std::sync::mpsc::Sender<DeviceJob>, String> {
    let mut state = state_lock();
    let id = state
        .nodes
        .get(path)
        .ok_or("Portable device is no longer connected.")?
        .device_location_id;
    if let Some(worker) = state.workers.get(&(id, priority)) {
        return Ok(worker.clone());
    }
    let (tx, rx) = std::sync::mpsc::channel::<DeviceJob>();
    std::thread::Builder::new()
        .name(format!("mtp-{priority:?}"))
        .spawn(move || {
            for job in rx {
                job();
            }
        })
        .map_err(|err| err.to_string())?;
    state.workers.insert((id, priority), tx.clone());
    Ok(tx)
}

pub(super) async fn run_command<T: Send + 'static>(
    path: &Path,
    action: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    run_work(path, Priority::Interactive, action).await
}

fn transfer_device<'a>(source: &'a Path, destination: &'a Path) -> &'a Path {
    if is_portable_path(source) {
        source
    } else {
        destination
    }
}

pub(super) async fn transfer_item(
    source: PathBuf,
    destination: PathBuf,
    move_source: bool,
    cancel: Arc<AtomicBool>,
    plan: &mut Option<CopyPlan>,
) -> Result<PathBuf, String> {
    let device = transfer_device(&source, &destination).to_owned();
    let mut active = plan.take();
    let (path, updated) = run_work(&device, Priority::Transfer, move || {
        let path = copy_item(
            &source,
            &destination,
            move_source,
            &cancel,
            &mut Vec::new(),
            active.as_mut(),
        )?;
        Ok((path, active))
    })
    .await?;
    *plan = updated;
    Ok(path)
}

// Every thumbnail must send a completion, even when a phone disappears
// between dispatch and execution. A missing node will fail without device I/O.
pub(super) fn dispatch_thumbnail(path: &Path, job: impl FnOnce() + Send + 'static) {
    match worker_for(path, Priority::Background) {
        Ok(worker) => {
            if let Err(error) = worker.send(Box::new(job)) {
                (error.0)();
            }
        }
        Err(_) => job(),
    }
}

async fn run_work<T: Send + 'static>(
    path: &Path,
    priority: Priority,
    action: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let worker = worker_for(path, priority)?;
    let (tx, rx) = oneshot::channel();
    worker
        .send(Box::new(move || {
            if !tx.is_canceled() {
                let _ = tx.send(action());
            }
        }))
        .map_err(|_| "Portable device worker stopped.")?;
    rx.await.map_err(|_| "Portable device worker stopped.")?
}

pub(super) async fn list_for_view(path: &Path, automatic: bool) -> io::Result<Vec<FileEntry>> {
    struct CancelOnDrop(mtp_rs::CancelToken);
    impl Drop for CancelOnDrop {
        fn drop(&mut self) {
            self.0.cancel();
        }
    }
    let cancel = CancelOnDrop(mtp_rs::CancelToken::new());
    let token = cancel.0.clone();
    let directory = path.to_owned();
    let priority = if automatic {
        Priority::Background
    } else {
        Priority::Interactive
    };
    run_work(path, priority, move || {
        list_objects(&directory, priority, Some(&token)).map_err(|e| e.to_string())
    })
    .await
    .map_err(io::Error::other)
}

pub(super) fn list_dir(path: &Path) -> io::Result<Vec<FileEntry>> {
    list_with_priority(path, Priority::Interactive)
}

fn list_with_priority(path: &Path, priority: Priority) -> io::Result<Vec<FileEntry>> {
    list_objects(path, priority, None)
}

fn list_objects(
    path: &Path,
    priority: Priority,
    cancel: Option<&mtp_rs::CancelToken>,
) -> io::Result<Vec<FileEntry>> {
    let current = node(path)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "portable location not found"))?;
    let (session, turn) = device_request(&current, priority).map_err(io::Error::other)?;

    if cancel.is_some_and(mtp_rs::CancelToken::is_cancelled) {
        return Err(io::Error::from(io::ErrorKind::Interrupted));
    }
    if current.storage_id.is_none() {
        let storages = block_on(session.device.storages())
            .map_err(|error| io::Error::other(guidance_for_error(&error)))?;
        let device_caps = session.device.capabilities();
        let mut entries = Vec::with_capacity(storages.len());
        let mut state =
            current_state(current.device_location_id, &turn).map_err(io::Error::other)?;
        for storage in storages {
            let info = storage.info();
            let name = if info.description.trim().is_empty() {
                "Storage".to_owned()
            } else {
                info.description.trim().to_owned()
            };
            let child_path = path.join(format!(
                "storage-g{:016x}-{:016x}",
                session.generation, info.id.0
            ));
            let mut labels = current.labels.clone();
            labels.push(name.clone());
            state.nodes.insert(
                child_path.clone(),
                PortableNode {
                    device_location_id: current.device_location_id,
                    generation: session.generation,
                    storage_id: Some(info.id),
                    object_handle: None,
                    labels,
                    is_directory: true,
                    size: None,
                    modified: None,
                    capabilities: LocationCapabilities::from_mtp(*device_caps, info.is_writable),
                },
            );
            entries.push(FileEntry::from_provider(child_path, name, true, None, None));
        }
        return Ok(entries);
    }

    let storage_id = current.storage_id.expect("checked above");
    let storage = block_on(session.device.storage(storage_id))
        .map_err(|error| io::Error::other(guidance_for_error(&error)))?;
    let objects = block_on(storage.list_objects_with_cancel(current.object_handle, cancel))
        .map_err(|error| io::Error::other(guidance_for_error(&error)))?;
    let device_caps = session.device.capabilities();
    let writable = storage.info().is_writable;
    let mut entries = Vec::with_capacity(objects.len());
    let mut nodes = Vec::with_capacity(128);
    for object in objects {
        let child_path = object_path(path, object.handle, &object.filename);
        let mut labels = current.labels.clone();
        labels.push(object.filename.clone());
        let is_directory = object.is_folder();
        let modified = object.modified.and_then(mtp_datetime_to_system_time);
        nodes.push((
            child_path.clone(),
            PortableNode {
                device_location_id: current.device_location_id,
                generation: session.generation,
                storage_id: Some(storage_id),
                object_handle: Some(object.handle),
                labels,
                is_directory,
                size: (!is_directory).then_some(object.size),
                modified,
                capabilities: LocationCapabilities::from_mtp(*device_caps, writable),
            },
        ));
        if nodes.len() == 128 {
            current_state(current.device_location_id, &turn)
                .map_err(io::Error::other)?
                .nodes
                .extend(nodes.drain(..));
        }
        entries.push(FileEntry::from_provider(
            child_path,
            object.filename,
            is_directory,
            Some(object.size),
            modified,
        ));
    }
    current_state(current.device_location_id, &turn)
        .map_err(io::Error::other)?
        .nodes
        .extend(nodes);
    Ok(entries)
}

fn mtp_datetime_to_system_time(value: mtp_rs::mtp::DateTime) -> Option<SystemTime> {
    Utc.with_ymd_and_hms(
        value.year.into(),
        value.month.into(),
        value.day.into(),
        value.hour.into(),
        value.minute.into(),
        value.second.into(),
    )
    .single()
    .map(Into::into)
}

pub(super) fn volume_key(path: &Path) -> Option<String> {
    let item = node(path)?;
    Some(format!(
        "mtp:{}:{}:{}",
        item.device_location_id, item.generation, item.storage_id?.0
    ))
}

pub(super) fn exists(path: &Path) -> bool {
    node(path).is_some()
}

pub(super) fn is_dir(path: &Path) -> bool {
    node(path).is_some_and(|node| node.is_directory)
}

pub(super) fn capabilities(path: &Path) -> LocationCapabilities {
    node(path).map(|node| node.capabilities).unwrap_or_default()
}

pub(super) fn metadata(path: &Path) -> Option<PortableMetadata> {
    node(path).map(|node| PortableMetadata {
        name: node.labels.last().cloned().unwrap_or_default(),
        is_directory: node.is_directory,
        size: node.size,
        modified: node.modified,
    })
}

pub(super) fn labels(path: &Path) -> Option<Vec<String>> {
    node(path).map(|node| node.labels)
}

pub(super) fn display_address(path: &Path) -> Option<String> {
    labels(path).map(|labels| labels.join(r"\"))
}

pub(super) fn parent(path: &Path) -> Option<PathBuf> {
    let parent = path.parent()?;
    (parent != virtual_root() && is_portable_path(parent)).then(|| parent.to_path_buf())
}

#[allow(dead_code)]
pub(super) fn device_root_for_path(path: &Path) -> Option<PathBuf> {
    let first = path
        .strip_prefix(virtual_root())
        .ok()?
        .components()
        .next()?;
    Some(virtual_root().join(first.as_os_str()))
}

pub(super) fn breadcrumb_segments(path: &Path) -> Option<Vec<(String, PathBuf)>> {
    let labels = labels(path)?;
    let relative = path.strip_prefix(virtual_root()).ok()?;
    let components = relative.components().collect::<Vec<_>>();
    let device = components.first()?;
    let mut target = virtual_root();
    target.push(device.as_os_str());

    let mut segments = vec![(labels.first()?.clone(), target.clone())];
    for (index, label) in labels.into_iter().enumerate().skip(1) {
        if index > 1 {
            let component = components.get(index - 1)?;
            target.push(component.as_os_str());
        }
        segments.push((label, target.clone()));
    }
    Some(segments)
}

pub(super) fn path_for_display_address(address: &str) -> Option<PathBuf> {
    let normalized = address.replace('/', r"\");
    let components = normalized
        .split('\\')
        .filter(|component| !component.is_empty())
        .collect::<Vec<_>>();
    if components.len() < 2 || !components[0].eq_ignore_ascii_case("This PC") {
        return None;
    }
    // Avoid formatting every cached path under the lock shared with rendering.
    // Walk current listings so a rename cannot resolve to a stale object.
    let known = state_lock().discovered.iter().find_map(|(&id, info)| {
        device_label(info)
            .eq_ignore_ascii_case(components[1])
            .then(|| device_root(id))
    });
    let mut current = known.or_else(|| {
        portable_device_roots()
            .into_iter()
            .find(|root| root.label.eq_ignore_ascii_case(components[1]))
            .map(|root| root.path)
    })?;
    for component in components.into_iter().skip(2) {
        current = list_dir(&current)
            .ok()?
            .into_iter()
            .find(|entry| entry.name.eq_ignore_ascii_case(component))?
            .path;
    }
    Some(current)
}

pub(super) fn create_folder(parent: &Path, name: &str) -> Result<PathBuf, String> {
    create_folder_with_priority(parent, name, Priority::Interactive)
}

fn create_folder_with_priority(
    parent: &Path,
    name: &str,
    priority: Priority,
) -> Result<PathBuf, String> {
    let current = node(parent).ok_or_else(|| "Portable location not found.".to_owned())?;
    let storage_id = current
        .storage_id
        .ok_or_else(|| "Choose a storage location before creating a folder.".to_owned())?;
    if !current.capabilities.can_create_folder {
        return Err("This device does not support creating folders here.".to_owned());
    }
    let (session, turn) = device_request(&current, priority)?;
    let storage =
        block_on(session.device.storage(storage_id)).map_err(|error| guidance_for_error(&error))?;
    let handle = block_on(storage.create_folder(current.object_handle, name))
        .map_err(|error| guidance_for_error(&error))?;
    let path = object_path(parent, handle, name);
    let mut labels = current.labels;
    labels.push(name.to_owned());
    current_state(current.device_location_id, &turn)?
        .nodes
        .insert(
            path.clone(),
            PortableNode {
                device_location_id: current.device_location_id,
                generation: session.generation,
                storage_id: Some(storage_id),
                object_handle: Some(handle),
                labels,
                is_directory: true,
                size: None,
                modified: None,
                capabilities: current.capabilities,
            },
        );
    Ok(path)
}

pub(super) fn write_file(parent: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let payload = Bytes::copy_from_slice(bytes);
    let input = stream::once(async move { Ok::<Bytes, io::Error>(payload) });
    upload_stream(parent, name, bytes.len() as u64, Box::pin(input))
}

fn upload_local_file(
    parent: &Path,
    name: &str,
    source: &Path,
    mut plan: Option<&mut CopyPlan>,
) -> Result<PathBuf, String> {
    let file = std::fs::File::open(source)
        .map_err(|error| format!("Could not open {}: {error}", source.display()))?;
    let size = file.metadata().map_err(|error| error.to_string())?.len();
    if let Some(plan) = plan.as_deref_mut() {
        plan.upload_size(size);
    }
    let input = stream::unfold(file, |mut file| async move {
        let mut buffer = vec![0; TRANSFER_BLOCK_SIZE];
        match file.read(&mut buffer) {
            Ok(0) => None,
            Ok(read) => {
                buffer.truncate(read);
                Some((Ok(Bytes::from(buffer)), file))
            }
            Err(error) => Some((Err(error), file)),
        }
    });
    upload_with_priority(
        parent,
        name,
        size,
        Box::pin(input),
        Priority::Transfer,
        plan,
    )
}

fn upload_stream(
    parent: &Path,
    name: &str,
    size: u64,
    input: Pin<Box<dyn Stream<Item = Result<Bytes, io::Error>> + Send>>,
) -> Result<PathBuf, String> {
    upload_with_priority(parent, name, size, input, Priority::Interactive, None)
}

fn upload_with_priority(
    parent: &Path,
    name: &str,
    size: u64,
    input: Pin<Box<dyn Stream<Item = Result<Bytes, io::Error>> + Send>>,
    priority: Priority,
    plan: Option<&mut CopyPlan>,
) -> Result<PathBuf, String> {
    let current = node(parent).ok_or_else(|| "Portable location not found.".to_owned())?;
    let storage_id = current
        .storage_id
        .ok_or_else(|| "Choose a storage location before creating a file.".to_owned())?;
    if !current.capabilities.can_upload {
        return Err("This device does not support writing files here.".to_owned());
    }
    let (session, turn) = device_request(&current, priority)?;
    let storage =
        block_on(session.device.storage(storage_id)).map_err(|error| guidance_for_error(&error))?;
    let info = NewObjectInfo::file(name, size);
    let result = if let Some(plan) = plan {
        block_on(
            storage.upload_with_progress(current.object_handle, info, input, |progress| {
                if plan.cancelled() {
                    return std::ops::ControlFlow::Break(());
                }
                plan.transferred(progress.bytes_transferred);
                std::ops::ControlFlow::Continue(())
            }),
        )
    } else {
        block_on(storage.upload(current.object_handle, info, input))
    };
    let handle = match result {
        Ok(handle) => handle,
        Err(error) => {
            let message = guidance_for_error(&error.source);
            if let Some(partial) = error.partial {
                if current.capabilities.can_delete {
                    if let Err(cleanup) = block_on(storage.delete(partial)) {
                        return Err(format!(
                            "{message} A partial item remains on the device because cleanup failed: {cleanup}"
                        ));
                    }
                } else {
                    return Err(format!(
                        "{message} A partial item remains on the device because deletion is not supported."
                    ));
                }
            }
            return Err(message);
        }
    };
    let path = object_path(parent, handle, name);
    let mut labels = current.labels.clone();
    labels.push(name.to_owned());
    current_state(current.device_location_id, &turn)?
        .nodes
        .insert(
            path.clone(),
            PortableNode {
                device_location_id: current.device_location_id,
                generation: session.generation,
                storage_id: Some(storage_id),
                object_handle: Some(handle),
                labels,
                is_directory: false,
                size: Some(size),
                modified: Some(SystemTime::now()),
                capabilities: current.capabilities,
            },
        );
    Ok(path)
}

pub(super) fn can_rename_object(path: &Path) -> bool {
    node(path).is_some_and(|item| item.capabilities.can_rename && item.object_handle.is_some())
}

pub(super) fn rename_siblings(parent: &Path) -> Result<Vec<String>, String> {
    let folder = node(parent).ok_or("Missing portable parent.")?;
    let (session, _turn) = device_request(&folder, Priority::Interactive)?;
    let storage = block_on(
        session
            .device
            .storage(folder.storage_id.ok_or("Missing storage.")?),
    )
    .map_err(|e| guidance_for_error(&e))?;
    let listing = block_on(storage.collect_objects(folder.object_handle))
        .map_err(|e| guidance_for_error(&e))?;
    if !listing.skipped.is_empty() {
        return Err("Could not verify all names in the portable folder.".into());
    }
    Ok(listing
        .objects
        .into_iter()
        .map(|object| object.filename)
        .collect())
}

// Provider paths contain the object handle. Never derive the display name from them.
pub(super) fn rename_info(
    path: &Path,
    expected: &str,
) -> Result<(String, Option<SystemTime>, Option<SystemTime>, u64), String> {
    let current = node(path).ok_or("Portable item no longer available.")?;
    let (session, _turn) = device_request(&current, Priority::Interactive)?;
    let storage = block_on(
        session
            .device
            .storage(current.storage_id.ok_or("Missing storage.")?),
    )
    .map_err(|e| guidance_for_error(&e))?;
    let handle = current.object_handle.ok_or("Cannot rename device roots.")?;
    let info = block_on(storage.get_object_info(handle)).map_err(|e| guidance_for_error(&e))?;
    if info.filename != expected
        || info.parent
            != path
                .parent()
                .and_then(node)
                .and_then(|n| n.object_handle)
                .unwrap_or(ObjectHandle::ROOT)
    {
        return Err("The portable item changed. Reopen the selection.".into());
    }
    let id = format!(
        "{}:{}:{}:{}:{:?}",
        current.device_location_id, session.generation, info.storage_id.0, handle.0, info.created
    );
    Ok((
        id,
        info.created.and_then(mtp_datetime_to_system_time),
        info.modified.and_then(mtp_datetime_to_system_time),
        info.size,
    ))
}

pub(super) fn photo_header(path: &Path, limit: u32) -> Result<Vec<u8>, String> {
    let current = node(path).ok_or("Portable item no longer available.")?;
    let (session, _turn) = device_request(&current, Priority::Background)?;
    let storage = block_on(
        session
            .device
            .storage(current.storage_id.ok_or("Missing storage.")?),
    )
    .map_err(|e| guidance_for_error(&e))?;
    let handle = current.object_handle.ok_or("Missing file.")?;
    if current.capabilities.supports_partial_download {
        let len = current.size.unwrap_or(limit as u64).min(limit as u64) as u32;
        return block_on(storage.read_range(handle, 0, len)).map_err(|e| guidance_for_error(&e));
    }
    block_on(async {
        let mut download = storage
            .download_with_pacing(handle, ByteRange::Full, DownloadPacing::HeldOpen)
            .await
            .map_err(|e| guidance_for_error(&e))?;
        let mut data = Vec::new();
        while let Some(chunk) = download.next_chunk().await {
            let chunk = chunk.map_err(|e| guidance_for_error(&e))?;
            data.extend_from_slice(&chunk[..chunk.len().min(limit as usize - data.len())]);
            if data.len() == limit as usize {
                break;
            }
        }
        Ok(data)
    })
}

pub(super) fn rename(path: &Path, new_name: &str) -> Result<PathBuf, String> {
    rename_inner(path, new_name, None)
}

pub(super) fn rename_checked(
    path: &Path,
    old_name: &str,
    new_name: &str,
) -> Result<PathBuf, String> {
    rename_inner(path, new_name, Some(old_name))
}

fn rename_inner(path: &Path, new_name: &str, expected: Option<&str>) -> Result<PathBuf, String> {
    let current = node(path).ok_or_else(|| "Portable location not found.".to_owned())?;
    if !current.capabilities.can_rename {
        return Err("This device does not support renaming this item.".to_owned());
    }
    let storage_id = current
        .storage_id
        .ok_or_else(|| "Storage not found.".to_owned())?;
    let handle = current
        .object_handle
        .ok_or_else(|| "This item cannot be renamed.".to_owned())?;
    let (session, turn) = device_request(&current, Priority::Interactive)?;
    let storage =
        block_on(session.device.storage(storage_id)).map_err(|error| guidance_for_error(&error))?;
    let parent = path.parent().ok_or("Missing portable parent.")?;
    if let Some(expected) = expected {
        // Hold the queue turn through the check and the rename. MTP has no
        // exclusive rename flag, and the cached paths are keyed by handle.
        let parent_handle = node(parent)
            .ok_or("Missing portable parent.")?
            .object_handle;
        let listing =
            block_on(storage.collect_objects(parent_handle)).map_err(|e| guidance_for_error(&e))?;
        if !listing.skipped.is_empty()
            || !listing
                .objects
                .iter()
                .any(|o| o.handle == handle && o.filename == expected)
        {
            return Err("Could not verify the portable folder contents.".into());
        }
        let key = new_name.to_lowercase();
        if listing
            .objects
            .iter()
            .any(|o| o.handle != handle && o.filename.to_lowercase() == key)
        {
            return Err("An item with this name already exists.".into());
        }
    }
    let result = block_on(storage.rename(handle, new_name));
    if let Some(expected) = expected {
        // A device can apply the change but lose the reply. Reconcile it
        // by the object handle before deciding what to record for undo.
        match (block_on(storage.get_object_info(handle)), result) {
            (Ok(info), _) if info.filename == new_name => {}
            (Ok(info), Err(error)) if info.filename == expected => {
                return Err(guidance_for_error(&error));
            }
            _ => {
                return Err(format!(
                    "Could not confirm the device rename. Check for both {expected} and {new_name}."
                ));
            }
        }
    } else {
        result.map_err(|error| guidance_for_error(&error))?;
    }
    let renamed = object_path(parent, handle, new_name);
    let mut state = current_state(current.device_location_id, &turn)?;
    // Nested batches need the children's updated provider paths for undo,
    // even if the renamed folder has not been opened again.
    if current.is_directory && expected.is_some() {
        let children: Vec<_> = state
            .nodes
            .keys()
            .filter(|p| *p != path && p.starts_with(path))
            .cloned()
            .collect();
        for old in children {
            let mut child = state.nodes.remove(&old).unwrap();
            if let Some(label) = child.labels.get_mut(current.labels.len() - 1) {
                *label = new_name.into();
            }
            state
                .nodes
                .insert(renamed.join(old.strip_prefix(path).unwrap()), child);
        }
    }
    let mut updated = current;
    updated.labels.pop();
    updated.labels.push(new_name.to_owned());
    state.nodes.remove(path);
    state.nodes.insert(renamed.clone(), updated);
    Ok(renamed)
}

pub(super) fn delete(path: &Path) -> Result<(), String> {
    let current = node(path).ok_or_else(|| "Portable location not found.".to_owned())?;
    if !current.capabilities.can_delete {
        return Err("This device does not support deleting this item.".to_owned());
    }
    let storage_id = current
        .storage_id
        .ok_or_else(|| "Storage not found.".to_owned())?;
    let handle = current
        .object_handle
        .ok_or_else(|| "This item cannot be deleted.".to_owned())?;
    let (session, turn) = device_request(&current, Priority::Interactive)?;
    let storage =
        block_on(session.device.storage(storage_id)).map_err(|error| guidance_for_error(&error))?;
    block_on(storage.delete(handle)).map_err(|error| guidance_for_error(&error))?;
    current_state(current.device_location_id, &turn)?
        .nodes
        .remove(path);
    Ok(())
}

#[cfg(test)]
pub(super) fn download(path: &Path) -> Result<Vec<u8>, String> {
    let current = node(path).ok_or_else(|| "Portable location not found.".to_owned())?;
    let storage_id = current
        .storage_id
        .ok_or_else(|| "Storage not found.".to_owned())?;
    let handle = current
        .object_handle
        .ok_or_else(|| "Choose a file to open.".to_owned())?;
    let (session, _turn) = device_request(&current, Priority::Interactive)?;
    let storage =
        block_on(session.device.storage(storage_id)).map_err(|error| guidance_for_error(&error))?;
    block_on(storage.download_to_vec(handle)).map_err(|error| guidance_for_error(&error))
}

fn download_to_path(
    path: &Path,
    target: &Path,
    priority: Priority,
    mut plan: Option<&mut CopyPlan>,
) -> Result<(), String> {
    let current = node(path).ok_or_else(|| "Portable location not found.".to_owned())?;
    let storage_id = current
        .storage_id
        .ok_or_else(|| "Storage not found.".to_owned())?;
    let handle = current
        .object_handle
        .ok_or_else(|| "Choose a file to copy.".to_owned())?;
    let (session, mut turn) = device_request(&current, priority)?;
    let storage =
        block_on(session.device.storage(storage_id)).map_err(|error| guidance_for_error(&error))?;
    let mut output = std::fs::File::create_new(target)
        .map_err(|error| format!("Could not create {}: {error}", target.display()))?;
    let result = block_on(async {
        let mut written = 0;
        let mut write = |data: &[u8], mut plan: Option<&mut CopyPlan>| -> Result<(), String> {
            // A provider can hand us a whole read window (or file) at once.
            // Bound local writes so cancellation and progress follow actual I/O.
            for block in data.chunks(TRANSFER_BLOCK_SIZE) {
                if plan.as_ref().is_some_and(|plan| plan.cancelled()) {
                    return Err("Transfer cancelled.".into());
                }
                output
                    .write_all(block)
                    .map_err(|e| format!("Could not write {}: {e}", target.display()))?;
                written += block.len() as u64;
                if let Some(plan) = plan.as_deref_mut() {
                    plan.transferred(written);
                }
            }
            Ok(())
        };
        // Forward-only WPD streams may re-read the entire prefix on each seek.
        // Use bounded reads only for providers with native partial reads.
        let pacing = if !cfg!(windows)
            && current.capabilities.supports_partial_download
            && current
                .size
                .and_then(copy::device_size)
                .is_some_and(|size| size > 8 * 1024 * 1024)
        {
            DownloadPacing::default()
        } else {
            DownloadPacing::HeldOpen
        };
        let mut download = storage
            .download_with_pacing(handle, ByteRange::Full, pacing)
            .await
            .map_err(|error| guidance_for_error(&error))?;
        let expected = download.size();
        if let Some(plan) = plan.as_deref_mut() {
            plan.download_size(expected);
        }
        while let Some(chunk) = download.next_chunk().await {
            write(
                &chunk.map_err(|error| guidance_for_error(&error))?,
                plan.as_deref_mut(),
            )?;
            // Yield only between windows. Another operation cannot use the device
            // while this transfer still holds its session.
            if !download.holds_session() && download.offset() < expected {
                let queue = turn.0.clone();
                drop(turn);
                turn = queue.acquire(priority);
                check_connection(&state_lock(), current.device_location_id, &turn.0)?;
            }
        }
        check_connection(&state_lock(), current.device_location_id, &turn.0)?;
        output
            .flush()
            .map_err(|error| format!("Could not write {}: {error}", target.display()))?;
        if output
            .metadata()
            .map_err(|error| format!("Could not verify {}: {error}", target.display()))?
            .len()
            != expected
        {
            return Err("Downloaded file size did not match device metadata.".to_owned());
        }
        Ok::<(), String>(())
    });
    drop(output);
    if let Err(error) = result {
        let _ = std::fs::remove_file(target);
        return Err(error);
    }
    Ok(())
}

// Local move cleanup must never recursively delete a file that appeared
// during the copy. Record only the items actually copied, in postorder.
struct CopiedItem {
    path: PathBuf,
    directory: bool,
    size: u64,
    modified: Option<SystemTime>,
}

fn local_source_metadata(source: &Path) -> Result<std::fs::Metadata, String> {
    let meta = std::fs::symlink_metadata(source)
        .map_err(|error| format!("Could not inspect {}: {error}", source.display()))?;
    if !meta.is_file() && !meta.is_dir() {
        return Err(format!(
            "Cannot transfer link or special item {}.",
            source.display()
        ));
    }
    Ok(meta)
}

fn source_children(
    source: &Path,
    cancel: Option<&mtp_rs::CancelToken>,
) -> Result<Vec<PathBuf>, String> {
    if is_portable_path(source) {
        return list_objects(source, Priority::Transfer, cancel)
            .map(|entries| entries.into_iter().map(|entry| entry.path).collect())
            .map_err(|error| error.to_string());
    }
    std::fs::read_dir(source)
        .map_err(|error| format!("Could not read {}: {error}", source.display()))?
        .map(|entry| {
            if cancel.is_some_and(mtp_rs::CancelToken::is_cancelled) {
                return Err("Transfer cancelled.".to_owned());
            }
            entry
                .map(|e| e.path())
                .map_err(|e| format!("Could not enumerate {}: {e}", source.display()))
        })
        .collect()
}

fn copy_item(
    source: &Path,
    destination: &Path,
    move_source: bool,
    cancel: &AtomicBool,
    copied_items: &mut Vec<CopiedItem>,
    mut plan: Option<&mut CopyPlan>,
) -> Result<PathBuf, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Transfer cancelled.".into());
    }
    if destination.starts_with(source) {
        return Err("Cannot copy a folder into itself.".into());
    }
    let name = item_name(source)?;
    if name.contains(['/', '\\'])
        || !matches!(
            Path::new(&name).components().next(),
            Some(std::path::Component::Normal(_))
        )
    {
        return Err("Invalid item name from device.".into());
    }
    if destination_child(destination, &name)?.is_some() {
        return Err(format!(
            "An item named {name} already exists in the destination."
        ));
    }

    if cancel.load(Ordering::Relaxed) {
        return Err("Transfer cancelled.".into());
    }
    if let Some(result) = native_portable_transfer(source, destination, move_source, cancel) {
        return result;
    }

    let local = if is_portable_path(source) {
        None
    } else {
        Some(local_source_metadata(source)?)
    };
    let source_is_dir = local
        .as_ref()
        .map_or_else(|| is_dir(source), std::fs::Metadata::is_dir);
    let scanned = plan
        .as_deref_mut()
        .map(|plan| plan.begin(source, source_is_dir))
        .transpose()?;
    let copied = if source_is_dir {
        let folder = create_destination_folder(destination, &name)?;
        let children = match scanned {
            Some(children) => children,
            None => source_children(source, None)?,
        };
        for child in children {
            copy_item(
                &child,
                &folder,
                false,
                cancel,
                copied_items,
                plan.as_deref_mut(),
            )?;
        }
        folder
    } else if is_portable_path(destination) {
        if is_portable_path(source) {
            let temporary = transfer_temporary_path(&name);
            download_to_path(source, &temporary, Priority::Transfer, None)?;
            let result = upload_local_file(destination, &name, &temporary, None);
            let _ = std::fs::remove_file(&temporary);
            result?
        } else {
            upload_local_file(destination, &name, source, plan.as_deref_mut())?
        }
    } else {
        let target = destination.join(&name);
        if is_portable_path(source) {
            download_to_path(source, &target, Priority::Transfer, plan.as_deref_mut())?;
        } else {
            let mut input = std::fs::File::open(source).map_err(|e| e.to_string())?;
            let mut output = std::fs::File::create_new(&target).map_err(|e| e.to_string())?;
            io::copy(&mut input, &mut output).map_err(|e| e.to_string())?;
        }
        target
    };

    if let Some(plan) = plan {
        if !source_is_dir {
            plan.finish_file();
        }
    } else if let Some(meta) = local {
        copied_items.push(CopiedItem {
            path: source.to_owned(),
            directory: meta.is_dir(),
            size: meta.len(),
            modified: meta.modified().ok(),
        });
    }
    if move_source {
        if cancel.load(Ordering::Relaxed) {
            return Err("Transfer cancelled. The copy completed and the source was kept.".into());
        }
        if is_portable_path(source) {
            delete(source)?;
        } else {
            remove_copied_items(copied_items)?;
        }
    }
    Ok(copied)
}

fn item_name(path: &Path) -> Result<String, String> {
    if is_portable_path(path) {
        return labels(path)
            .and_then(|labels| labels.last().cloned())
            .ok_or_else(|| "Portable item name was not found.".to_owned());
    }
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
        .ok_or_else(|| format!("Could not determine the name of {}.", path.display()))
}

fn destination_child(destination: &Path, name: &str) -> Result<Option<PathBuf>, String> {
    if is_portable_path(destination) {
        return list_with_priority(destination, Priority::Transfer)
            .map_err(|error| error.to_string())
            .map(|entries| {
                entries
                    .into_iter()
                    .find(|entry| entry.name.eq_ignore_ascii_case(name))
                    .map(|entry| entry.path)
            });
    }
    let child = destination.join(name);
    Ok(child.exists().then_some(child))
}

fn create_destination_folder(destination: &Path, name: &str) -> Result<PathBuf, String> {
    if is_portable_path(destination) {
        create_folder_with_priority(destination, name, Priority::Transfer)
    } else {
        let path = destination.join(name);
        std::fs::create_dir(&path)
            .map_err(|error| format!("Could not create {}: {error}", path.display()))?;
        Ok(path)
    }
}

fn remove_copied_items(items: &[CopiedItem]) -> Result<(), String> {
    for item in items {
        let meta = std::fs::symlink_metadata(&item.path).map_err(|e| e.to_string())?;
        if meta.is_dir() != item.directory
            || meta.modified().ok() != item.modified
            || (!item.directory && (!meta.is_file() || meta.len() != item.size))
        {
            return Err(format!(
                "{} changed during transfer. The source was kept.",
                item.path.display()
            ));
        }
    }
    for item in items {
        let result = if item.directory {
            std::fs::remove_dir(&item.path)
        } else {
            std::fs::remove_file(&item.path)
        };
        result.map_err(|e| format!("Copied but could not remove {}: {e}", item.path.display()))?;
    }
    Ok(())
}

fn native_portable_transfer(
    source: &Path,
    destination: &Path,
    move_source: bool,
    cancel: &AtomicBool,
) -> Option<Result<PathBuf, String>> {
    let source_node = node(source)?;
    let destination_node = node(destination)?;
    if source_node.device_location_id != destination_node.device_location_id {
        return None;
    }
    let supported = if move_source {
        source_node.capabilities.can_move
    } else {
        source_node.capabilities.can_copy
    };
    if !supported {
        return None;
    }
    Some((|| {
        let source_storage_id = source_node
            .storage_id
            .ok_or_else(|| "Source storage was not found.".to_owned())?;
        let destination_storage_id = destination_node
            .storage_id
            .ok_or_else(|| "Destination storage was not found.".to_owned())?;
        let source_handle = source_node
            .object_handle
            .ok_or_else(|| "Source object was not found.".to_owned())?;
        let destination_parent = destination_node.object_handle.unwrap_or(ObjectHandle::ROOT);
        let (session, turn) = device_request(&source_node, Priority::Transfer)?;
        validate_node_session(&destination_node, &session)?;
        let storage = block_on(session.device.storage(source_storage_id))
            .map_err(|error| guidance_for_error(&error))?;
        if cancel.load(Ordering::Relaxed) {
            return Err("Transfer cancelled.".into());
        }
        let handle = if move_source {
            block_on(storage.move_object(
                source_handle,
                destination_parent,
                Some(destination_storage_id),
            ))
            .map_err(|error| guidance_for_error(&error))?;
            source_handle
        } else {
            block_on(storage.copy_object(
                source_handle,
                destination_parent,
                Some(destination_storage_id),
            ))
            .map_err(|error| guidance_for_error(&error))?
        };
        let name = item_name(source)?;
        let target = object_path(destination, handle, &name);
        let mut copied = source_node.clone();
        copied.generation = session.generation;
        copied.storage_id = Some(destination_storage_id);
        copied.object_handle = Some(handle);
        copied.labels = destination_node.labels.clone();
        copied.labels.push(name);
        let mut state = current_state(source_node.device_location_id, &turn)?;
        if move_source {
            state.nodes.remove(source);
        }
        state.nodes.insert(target.clone(), copied);
        Ok(target)
    })())
}

fn transfer_temporary_path(name: &str) -> PathBuf {
    static TRANSFER_ID: AtomicU64 = AtomicU64::new(1);
    let safe_name = Path::new(name)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("portable-transfer");
    std::env::temp_dir().join(format!(
        "explorer-portable-transfer-{:016x}-{safe_name}",
        TRANSFER_ID.fetch_add(1, Ordering::Relaxed)
    ))
}

pub(super) fn materialize_for_open(path: &Path) -> io::Result<PathBuf> {
    static VERSION: AtomicU64 = AtomicU64::new(1);
    let name = labels(path)
        .and_then(|labels| labels.last().cloned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "portable-file".to_owned());
    let safe_name = Path::new(&name)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("portable-file");
    let cache = crate::settings::config_dir()
        .map(|directory| directory.join("cache").join(PORTABLE_OPEN_CACHE_DIRECTORY))
        .unwrap_or_else(|| std::env::temp_dir().join("explorer-portable-open"));
    std::fs::create_dir_all(&cache)?;
    let target = cache.join(format!(
        "{}-{:016x}-{safe_name}",
        std::process::id(),
        VERSION.fetch_add(1, Ordering::Relaxed)
    ));
    download_to_path(path, &target, Priority::Interactive, None).map_err(io::Error::other)?;
    Ok(target)
}

pub(super) fn cleanup_open_cache() {
    let Some(cache) = crate::settings::config_dir()
        .map(|directory| directory.join("cache").join(PORTABLE_OPEN_CACHE_DIRECTORY))
    else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(cache) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let _ = std::fs::remove_dir_all(path);
        } else {
            let _ = std::fs::remove_file(path);
        }
    }
}

pub(super) fn thumbnail(path: &Path, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
    let current = node(path).ok_or_else(|| "Portable location not found.".to_owned())?;
    if !current.capabilities.supports_thumbnails {
        return Err("This device does not provide thumbnails.".to_owned());
    }
    let storage_id = current
        .storage_id
        .ok_or_else(|| "Storage not found.".to_owned())?;
    let handle = current
        .object_handle
        .ok_or_else(|| "Item not found.".to_owned())?;
    let (session, _turn) = device_request(&current, Priority::Background)?;
    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled".into());
    }
    let storage =
        block_on(session.device.storage(storage_id)).map_err(|error| guidance_for_error(&error))?;
    block_on(storage.thumbnail(handle)).map_err(|error| guidance_for_error(&error))
}

// There is one event stream per MTP session. Views subscribe to change
// notifications without occupying a worker or taking a device request turn.
pub(super) fn subscribe(
    path: &Path,
    executor: &gpui::BackgroundExecutor,
) -> Option<mpsc::Receiver<Vec<PathBuf>>> {
    let (tx, rx) = mpsc::channel(0);
    let mut state = state_lock();
    let current = state.nodes.get(path)?;
    let id = current.device_location_id;
    let session = state.sessions.get(&id)?.clone();
    validate_node_session(current, &session).ok()?;
    if let Some(events) = state.events.get_mut(&id) {
        events.subscribers.retain(|s| !s.is_closed());
        events.subscribers.push(tx);
        return Some(rx);
    }
    let (stop, stopped) = oneshot::channel();
    state.events.insert(
        id,
        EventListener {
            _stop: stop,
            subscribers: vec![tx],
        },
    );
    drop(state);
    let timer = executor.clone();
    executor
        .spawn(async move {
            use futures::FutureExt;
            let stopped = stopped.fuse();
            futures::pin_mut!(stopped);
            loop {
                let event = futures::select_biased! {
                    _ = stopped => return,
                    next = session.device.next_event().fuse() => next,
                };
                if matches!(event, Err(mtp_rs::Error::Timeout)) {
                    timer.timer(std::time::Duration::from_millis(100)).await;
                    continue;
                }
                let mut state = state_lock();
                if state.sessions.get(&id).map(|s| s.generation) != Some(session.generation) {
                    return;
                }
                if event.is_err() {
                    state.events.remove(&id);
                    return;
                }
                let Some(events) = state.events.get_mut(&id) else {
                    return;
                };
                events
                    .subscribers
                    .retain_mut(|s| match s.try_send(Vec::new()) {
                        Ok(()) => true,
                        Err(error) => error.is_full(),
                    });
            }
        })
        .detach();
    Some(rx)
}

#[cfg(test)]
fn wait_for_object_event(path: &Path) -> Result<bool, String> {
    let current = node(path).ok_or_else(|| "Portable location not found.".to_owned())?;
    if !current.capabilities.supports_events {
        return Err("This device does not provide object events.".to_owned());
    }
    let (session, turn) = device_request(&current, Priority::Interactive)?;
    drop(turn);
    match block_on(session.device.next_event()) {
        Ok(_) => Ok(true),
        Err(mtp_rs::Error::Timeout) => Ok(false),
        Err(error) => Err(guidance_for_error(&error)),
    }
}

pub(super) fn guidance_for_error(error: &mtp_rs::Error) -> String {
    match error {
        mtp_rs::Error::PermissionDenied | mtp_rs::Error::AccessDenied => {
            if cfg!(target_os = "linux") {
                "Explorer cannot access this device. Unlock it, select File Transfer, and ensure your Linux udev rules permit USB access.".to_owned()
            } else {
                "Explorer cannot access this device. Unlock it and select File Transfer or Android Auto for the USB connection.".to_owned()
            }
        }
        mtp_rs::Error::ExclusiveAccess => {
            if cfg!(target_os = "macos") {
                "Another process is using this device. Close Photos, Image Capture, Android File Transfer, or another device manager, then refresh.".to_owned()
            } else {
                "Another application is using this portable device. Close it there, then refresh Explorer.".to_owned()
            }
        }
        mtp_rs::Error::Busy | mtp_rs::Error::Timeout => {
            "The device is busy. Unlock it, confirm File Transfer mode, and try Refresh.".to_owned()
        }
        mtp_rs::Error::Disconnected | mtp_rs::Error::NoDevice => {
            "This portable device is no longer connected.".to_owned()
        }
        mtp_rs::Error::StorageFull => {
            "The portable device does not have enough free space.".to_owned()
        }
        mtp_rs::Error::Unsupported => {
            "This operation is not supported by the portable device.".to_owned()
        }
        _ => format!("Could not access the portable device: {error}"),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use mtp_rs::virtual_device::{
        VirtualDeviceConfig, VirtualStorageConfig, register_virtual_device,
        unregister_virtual_device,
    };
    use std::sync::MutexGuard;
    use std::time::Duration;

    fn virtual_test_lock() -> MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn reset_service() {
        *service()
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = PortableDeviceState::default();
    }

    fn virtual_config(
        serial: &str,
        first: &Path,
        second: &Path,
        second_read_only: bool,
    ) -> VirtualDeviceConfig {
        VirtualDeviceConfig {
            manufacturer: "Explorer Tests".into(),
            model: "Virtual Android".into(),
            serial: serial.into(),
            storages: vec![
                VirtualStorageConfig {
                    description: "Internal Storage".into(),
                    capacity: 16 * 1024 * 1024,
                    backing_dir: first.to_path_buf(),
                    read_only: false,
                },
                VirtualStorageConfig {
                    description: "SD Card".into(),
                    capacity: 16 * 1024 * 1024,
                    backing_dir: second.to_path_buf(),
                    read_only: second_read_only,
                },
            ],
            event_poll_interval: Duration::ZERO,
            watch_backing_dirs: false,
            ..Default::default()
        }
    }

    pub(in crate::explorer) fn with_phone(test: impl FnOnce(PathBuf, &Path)) {
        let _guard = virtual_test_lock();
        reset_service();
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let config = virtual_config("explorer-ui", first.path(), second.path(), true);
        let info = register_virtual_device(&config);
        struct Cleanup(u64);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                unregister_virtual_device(self.0);
                reset_service();
            }
        }
        let _cleanup = Cleanup(info.location_id);
        discover_virtual_roots(Some(&info));
        let storage = list_dir(&device_root(stable_device_id(&info))).unwrap()[0]
            .path
            .clone();
        test(storage, first.path());
    }

    pub(in crate::explorer) fn hold_device(path: &Path) -> impl Drop {
        let id = node(path).unwrap().device_location_id;
        let queue = state_lock().queues[&id].clone();
        queue.acquire(Priority::Transfer)
    }

    pub(in crate::explorer) fn wait_for_phone(
        cx: &mut gpui::VisualTestContext,
        phone: &gpui::Entity<crate::explorer::ExplorerView>,
    ) {
        use gpui::AppContext as _;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            if !cx.read_entity(phone, |view, _| {
                view.has_active_mutating_operation() || view.directory_load_task.is_some()
            }) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "MTP command did not complete"
            );
            std::thread::yield_now();
        }
    }

    #[test]
    fn interactive_work_precedes_transfer_and_thumbnail_on_one_device() {
        let queue = Arc::new(DeviceQueue::default());
        let busy = queue.acquire(Priority::Transfer);
        let (tx, rx) = std::sync::mpsc::channel();
        let mut threads = Vec::new();
        for priority in [
            Priority::Background,
            Priority::Transfer,
            Priority::Interactive,
        ] {
            let queue = queue.clone();
            let tx = tx.clone();
            threads.push(std::thread::spawn(move || {
                let _turn = queue.acquire(priority);
                tx.send(priority as usize).unwrap();
            }));
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while queue.pending.lock().unwrap().waiting != [1, 1, 1] {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        let _other = Arc::new(DeviceQueue::default()).acquire(Priority::Interactive);
        drop(busy);
        for expected in [
            Priority::Interactive,
            Priority::Transfer,
            Priority::Background,
        ] {
            assert_eq!(
                rx.recv_timeout(Duration::from_secs(3)).unwrap(),
                expected as usize
            );
        }
        for thread in threads {
            thread.join().unwrap();
        }
    }

    #[test]
    fn portable_move_preserves_source_on_failure_and_existing_local_targets() {
        with_phone(|storage, backing| {
            let parent = storage.parent().unwrap();
            let readonly = list_dir(parent).unwrap()[1].path.clone();
            let local = tempfile::tempdir().unwrap();
            let file = local.path().join("a.txt");
            std::fs::write(&file, b"original").unwrap();
            let remote = write_file(&storage, "a.txt", b"remote").unwrap();
            assert!(download_to_path(&remote, &file, Priority::Transfer, None).is_err());
            assert_eq!(std::fs::read(&file).unwrap(), b"original");
            let dir = local.path().join("folder");
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("payload"), b"keep").unwrap();
            let cancel = Arc::new(AtomicBool::new(false));
            assert!(
                block_on(transfer_item(
                    dir.clone(),
                    readonly.clone(),
                    true,
                    cancel.clone(),
                    &mut None,
                ))
                .is_err()
            );
            cancel.store(true, Ordering::Relaxed);
            assert!(
                block_on(transfer_item(
                    dir.clone(),
                    storage.clone(),
                    true,
                    cancel,
                    &mut None
                ))
                .is_err()
            );
            assert!(!backing.join("folder").exists());
            assert_eq!(std::fs::read(dir.join("payload")).unwrap(), b"keep");
            assert_eq!(std::fs::read(backing.join("a.txt")).unwrap(), b"remote");
            assert_ne!(volume_key(&storage), volume_key(&readonly));
            assert_eq!(volume_key(&storage), volume_key(&remote));
        });
    }

    #[test]
    fn portable_large_listing_and_local_folder_move_keep_all_items() {
        with_phone(|storage, backing| {
            let src = tempfile::tempdir().unwrap();
            let folder = src.path().join("album");
            std::fs::create_dir(&folder).unwrap();
            std::fs::write(folder.join("first"), b"first").unwrap();
            std::fs::write(folder.join("last"), b"last").unwrap();
            block_on(transfer_item(
                folder.clone(),
                storage.clone(),
                true,
                Arc::new(AtomicBool::new(false)),
                &mut None,
            ))
            .unwrap();
            assert!(!folder.exists());
            assert_eq!(std::fs::read(backing.join("album/last")).unwrap(), b"last");
            for i in 0..260 {
                std::fs::write(backing.join(format!("item{i}")), b"x").unwrap();
            }
            let listing = block_on(list_for_view(&storage, false)).unwrap();
            assert_eq!(listing.len(), 261);
            assert!(
                listing
                    .iter()
                    .all(|entry| metadata(&entry.path).is_some_and(|item| item.name == entry.name))
            );
        });
    }

    #[test]
    fn portable_navigation_on_a_second_device_does_not_wait_for_the_first() {
        let _guard = virtual_test_lock();
        reset_service();
        let roots: Vec<_> = (0..4).map(|_| tempfile::tempdir().unwrap()).collect();
        let first = register_virtual_device(&virtual_config(
            "explorer-first",
            roots[0].path(),
            roots[1].path(),
            false,
        ));
        let second = register_virtual_device(&virtual_config(
            "explorer-second",
            roots[2].path(),
            roots[3].path(),
            false,
        ));
        apply_device_discovery(vec![first.clone(), second.clone()]);
        let storage = list_dir(&device_root(stable_device_id(&first))).unwrap()[0]
            .path
            .clone();
        let busy = hold_device(&storage);
        let root = device_root(stable_device_id(&second));
        let (send, recv) = std::sync::mpsc::channel();
        let job = std::thread::spawn(move || {
            let _ = send.send(block_on(list_for_view(&root, false)));
        });
        let result = recv.recv_timeout(Duration::from_secs(5));
        drop(busy);
        job.join().unwrap();
        unregister_virtual_device(first.location_id);
        unregister_virtual_device(second.location_id);
        reset_service();
        assert_eq!(result.unwrap().unwrap().len(), 2);
    }

    #[gpui::test]
    fn portable_views_share_notifications_and_release_the_listener_on_disconnect(
        cx: &mut gpui::TestAppContext,
    ) {
        let executor = cx.update(|app| app.background_executor().clone());
        with_phone(|storage, _| {
            let mut first = subscribe(&storage, &executor).unwrap();
            let mut second = subscribe(&storage, &executor).unwrap();
            assert_eq!(state_lock().events.len(), 1);
            create_folder(&storage, "Camera").unwrap();
            create_folder(&storage, "Download").unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                cx.run_until_parked();
                if first.try_recv().is_ok() {
                    break;
                }
                assert!(std::time::Instant::now() < deadline);
                cx.executor().advance_clock(Duration::from_millis(100));
                std::thread::yield_now();
            }
            assert!(second.try_recv().is_ok());
            apply_device_discovery(Vec::new());
            cx.run_until_parked();
            assert!(state_lock().events.is_empty());
        });
    }

    #[test]
    fn late_results_cannot_publish_after_disconnect() {
        with_phone(|storage, _| {
            let item = node(&storage).unwrap();
            let (_session, turn) = device_request(&item, Priority::Interactive).unwrap();
            apply_device_discovery(vec![]);
            assert!(current_state(item.device_location_id, &turn).is_err());
            assert!(!exists(&storage));
        });
    }

    #[test]
    fn portable_virtual_paths_are_classified_without_touching_the_host_filesystem() {
        let path = device_root(0x1234);
        assert!(is_portable_path(&path));
        assert!(!is_portable_path(Path::new("/tmp/local")));
    }

    #[test]
    fn portable_guidance_distinguishes_permissions_and_exclusive_access() {
        let permission = guidance_for_error(&mtp_rs::Error::PermissionDenied);
        let exclusive = guidance_for_error(&mtp_rs::Error::ExclusiveAccess);
        assert_ne!(permission, exclusive);
        assert!(permission.to_ascii_lowercase().contains("access"));
        assert!(exclusive.to_ascii_lowercase().contains("another"));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_device_open_target_uses_location_even_when_serial_is_available() {
        assert_eq!(
            device_open_target(Some("usb-serial"), 0x1234),
            DeviceOpenTarget::Location(0x1234)
        );
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn non_windows_device_open_target_prefers_available_serial() {
        assert_eq!(
            device_open_target(Some("usb-serial"), 0x1234),
            DeviceOpenTarget::Serial("usb-serial".to_owned())
        );
    }

    #[test]
    fn device_open_target_uses_location_without_a_serial() {
        assert_eq!(
            device_open_target(None, 0x1234),
            DeviceOpenTarget::Location(0x1234)
        );
    }

    fn discover_virtual_roots(registered: Option<&MtpDeviceInfo>) -> Vec<PortableDeviceRoot> {
        // In WSL without USB passthrough, nusb fails before mtp-rs appends
        // virtual devices. Supply the registered descriptors at that boundary.
        if cfg!(target_os = "linux") && !Path::new("/sys/bus/usb/devices").exists() {
            apply_device_discovery(registered.cloned().into_iter().collect())
        } else {
            portable_device_roots()
        }
    }

    #[test]
    fn virtual_device_supports_discovery_navigation_metadata_and_mutations() {
        let _guard = virtual_test_lock();
        reset_service();
        let first = tempfile::tempdir().expect("first storage");
        let second = tempfile::tempdir().expect("second storage");
        std::fs::write(first.path().join("hello.txt"), b"hello").expect("seed file");
        std::fs::create_dir(first.path().join("Pictures")).expect("seed folder");
        let config = virtual_config(
            "explorer-provider-round-trip",
            first.path(),
            second.path(),
            false,
        );
        let info = register_virtual_device(&config);

        let roots = discover_virtual_roots(Some(&info));
        let device_id = stable_device_id(&info);
        let root = roots
            .iter()
            .find(|root| root.path == device_root(device_id))
            .expect("registered device root")
            .path
            .clone();
        let storages = list_dir(&root).expect("list storages");
        assert_eq!(storages.len(), 2);
        assert_eq!(storages[0].name, "Internal Storage");
        assert_eq!(storages[1].name, "SD Card");

        let internal = storages[0].path.clone();
        let sd_card = storages[1].path.clone();
        let objects = list_dir(&internal).expect("list objects");
        let hello = objects
            .iter()
            .find(|entry| entry.name == "hello.txt")
            .expect("hello object")
            .path
            .clone();
        assert_eq!(download(&hello).expect("download"), b"hello");
        assert_eq!(
            display_address(&hello).as_deref(),
            Some(r"This PC\Virtual Android\Internal Storage\hello.txt")
        );
        assert_eq!(
            path_for_display_address(r"this pc\virtual android\internal storage\HELLO.TXT"),
            Some(hello.clone())
        );
        assert_eq!(breadcrumb_segments(&hello).expect("breadcrumbs").len(), 4);

        let pictures = objects
            .iter()
            .find(|entry| entry.name == "Pictures")
            .unwrap();
        crate::explorer::power_rename::test_provider_rename(
            &[hello.clone(), pictures.path.clone()],
            ["hello.txt", "Pictures"],
        );
        rename(&hello, "renamed.txt").expect("rename");
        assert!(first.path().join("renamed.txt").exists());
        let folder = create_folder(&internal, "Created").expect("create folder");
        assert!(is_dir(&folder));
        let uploaded = write_file(&folder, "upload.bin", b"payload").expect("upload");
        assert_eq!(download(&uploaded).expect("download upload"), b"payload");
        assert!(wait_for_object_event(&folder).expect("object event"));

        let failing_upload = stream::iter(vec![
            Ok(Bytes::from_static(b"partial")),
            Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled")),
        ]);
        assert!(upload_stream(&folder, "cancelled.bin", 64, Box::pin(failing_upload),).is_err());
        assert!(
            !first.path().join("Created").join("cancelled.bin").exists(),
            "the surfaced partial handle should be deleted after a failed upload"
        );

        let cancel = Arc::new(AtomicBool::new(false));
        block_on(transfer_item(
            uploaded.clone(),
            sd_card.clone(),
            false,
            cancel.clone(),
            &mut None,
        ))
        .expect("copy between storages");
        assert_eq!(
            std::fs::read(second.path().join("upload.bin")).unwrap(),
            b"payload"
        );

        let local_destination = tempfile::tempdir().expect("local destination");
        block_on(transfer_item(
            uploaded.clone(),
            local_destination.path().to_path_buf(),
            false,
            cancel,
            &mut None,
        ))
        .expect("copy out");
        assert_eq!(
            std::fs::read(local_destination.path().join("upload.bin")).unwrap(),
            b"payload"
        );

        delete(&uploaded).expect("permanent delete");
        assert!(!first.path().join("Created").join("upload.bin").exists());
        unregister_virtual_device(info.location_id);
        discover_virtual_roots(None);
        assert!(!exists(&root));
        reset_service();
    }

    #[test]
    fn virtual_read_only_storage_is_visible_and_capability_gated() {
        let _guard = virtual_test_lock();
        reset_service();
        let first = tempfile::tempdir().expect("first storage");
        let second = tempfile::tempdir().expect("read only storage");
        let config = virtual_config(
            "explorer-provider-read-only",
            first.path(),
            second.path(),
            true,
        );
        let info = register_virtual_device(&config);
        discover_virtual_roots(Some(&info));
        let root = device_root(stable_device_id(&info));
        let storages = list_dir(&root).expect("list storages");
        let read_only = storages
            .iter()
            .find(|entry| entry.name == "SD Card")
            .expect("read only storage");
        assert!(!capabilities(&read_only.path).can_upload);
        assert!(write_file(&read_only.path, "blocked.txt", b"no").is_err());
        unregister_virtual_device(info.location_id);
        discover_virtual_roots(None);
        reset_service();
    }

    #[test]
    fn reconnect_changes_generation_and_rejects_stale_locations() {
        let _guard = virtual_test_lock();
        reset_service();
        let first = tempfile::tempdir().expect("first storage");
        let second = tempfile::tempdir().expect("second storage");
        let config = virtual_config(
            "explorer-provider-generation",
            first.path(),
            second.path(),
            false,
        );
        let first_info = register_virtual_device(&config);
        discover_virtual_roots(Some(&first_info));
        let root = device_root(stable_device_id(&first_info));
        let stale_storage = list_dir(&root).expect("first storage listing")[0]
            .path
            .clone();
        unregister_virtual_device(first_info.location_id);
        discover_virtual_roots(None);

        let second_info = register_virtual_device(&config);
        assert_ne!(first_info.location_id, second_info.location_id);
        assert_eq!(
            stable_device_id(&first_info),
            stable_device_id(&second_info)
        );
        discover_virtual_roots(Some(&second_info));
        let fresh_storage = list_dir(&root).expect("second storage listing")[0]
            .path
            .clone();
        assert_ne!(stale_storage, fresh_storage);
        assert!(!exists(&stale_storage));
        assert!(list_dir(&stale_storage).is_err());

        unregister_virtual_device(second_info.location_id);
        discover_virtual_roots(None);
        reset_service();
    }
}
