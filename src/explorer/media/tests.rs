use super::*;
use crate::explorer::{explorer_fs::ExplorerFs, filesystem::ConflictChoice};
use std::{
    collections::HashSet,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

fn server(id: &str) -> Bookmark {
    Bookmark {
        server: Server {
            id: id.into(),
            name: "Home library".into(),
            address: "http://127.0.0.1:8200/root.xml".into(),
        },
        trail: Vec::new(),
        label: None,
    }
}
fn folder(id: &str) -> Target {
    Target {
        id: id.into(),
        name: "Family / 旅行".into(),
        folder: true,
    }
}

#[test]
fn folder_paths_keep_opaque_ids_and_display_names_separate() {
    let root = server("uuid:paths");
    let path = root.path();
    let a = path.join(encoded(&folder("../a\\b:1%")));
    let b = path.join(encoded(&folder("A/B&?")));
    assert_ne!(a, b);
    assert_ne!(key(&a), key(&b));
    assert_eq!(display_name(&a).unwrap(), "Family / 旅行");
    assert_eq!(parent(&a), Some(path.clone()));
    assert_eq!(parent(&path), None);
    assert_eq!(breadcrumbs(&b).unwrap().len(), 2);
    assert_eq!(resolve_address(&address(&a).unwrap(), &a).unwrap(), a);
    let provider = ExplorerFs::new();
    assert!(provider.is_dir(&a).unwrap());
    assert!(!provider.can_mutate(&a));
    assert!(provider.create_dir(&a).is_err());
    assert!(provider.write_file(&b, b"test").is_err());
}

#[test]
fn settings_keep_multiple_locations_but_ignore_duplicates_and_bad_records() {
    use crate::settings::{ExplorerSettings, SidebarOrderItem};
    let root = server("uuid:settings");
    let mut saved = root.clone();
    saved.label = Some("Family".into());
    saved.trail.push(folder("photo-library"));
    let key = saved.key();
    let settings: ExplorerSettings = serde_json::from_value(serde_json::json!({"sidebar":{
        "media":[root,saved,saved,{"server":0}],
        "remote":[{"address":"sftp://example.com"}],
        "order":{"network":[key,"sftp://example.com/"]}
    }}))
    .unwrap();
    let restored: ExplorerSettings =
        serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
    assert_eq!(restored.sidebar.media, vec![root, saved]);
    assert_eq!(restored.sidebar.media[1].name(), "Family");
    assert_eq!(restored.sidebar.remote.len(), 1);
    assert_eq!(
        restored.sidebar.order.network[0],
        SidebarOrderItem::Media(key)
    );
}

#[gpui::test]
fn editing_and_forgetting_a_server_preserves_its_folder_shortcuts(cx: &mut gpui::TestAppContext) {
    use crate::settings::{ExplorerSettings, SettingsState, update_media_sidebar_item};
    cx.set_global(SettingsState::for_test(ExplorerSettings::default()));
    let root = server("uuid:edits");
    let mut child = root.clone();
    child.trail.push(folder("saved"));
    child.label = Some("Albums".into());
    cx.update(|cx| {
        for item in [&root, &child, &child] {
            update_media_sidebar_item(None, Some(item.clone()), cx)
                .unwrap()
                .detach();
        }
        let mut edited = root.clone();
        edited.label = Some("Renamed".into());
        edited.server.address = "http://127.0.0.1:9000/root.xml".into();
        update_media_sidebar_item(Some(&root), Some(edited.clone()), cx)
            .unwrap()
            .detach();
        child.server.address = edited.server.address.clone();
        assert_eq!(
            cx.global::<SettingsState>().value.sidebar.media,
            vec![edited.clone(), child.clone()]
        );
        update_media_sidebar_item(Some(&edited), None, cx)
            .unwrap()
            .detach();
        assert_eq!(
            cx.global::<SettingsState>().value.sidebar.media,
            vec![child]
        );
    });
}

#[test]
fn ssdp_requires_a_response_from_the_advertised_host() {
    let packet = b"HTTP/1.1 200 OK\r\nLoCaTiOn: http://192.0.2.1:9000/device.xml\r\n\r\n";
    assert!(protocol::location(packet, "192.0.2.1".parse().unwrap()).is_some());
    assert!(protocol::location(packet, "192.0.2.2".parse().unwrap()).is_none());
    assert!(protocol::location(b"INVALID", "192.0.2.1".parse().unwrap()).is_none());
    for url in [
        "file:///secret",
        "http://usr:password@localhost/",
        "ftp://example.org/root",
    ] {
        assert!(protocol::http_url(url).is_err());
    }
}

fn description(id: &str) -> String {
    format!(
        r#"<root xmlns="urn:schemas-upnp-org:device-1-0"><device>
        <deviceType>urn:schemas-upnp-org:device:MediaServer:2</deviceType>
        <friendlyName>Photos &amp; Music</friendlyName><UDN>{id}</UDN>
        <serviceList><service><serviceType>urn:schemas-upnp-org:service:ContentDirectory:2</serviceType>
        <controlURL>control</controlURL></service></serviceList></device></root>"#
    )
}

#[test]
fn malformed_descriptions_and_non_media_devices_are_rejected() {
    let url = Url::parse("http://127.0.0.1/device.xml").unwrap();
    for xml in [
        "<bad>".into(),
        "<html>Dashboard</html>".into(),
        description("uuid:other").replace("MediaServer", "MediaRenderer"),
        description("x").replace(">control<", ">http://other.invalid/control<"),
    ] {
        assert!(protocol::description(url.clone(), &xml).is_err());
    }
}

#[test]
fn copy_names_are_single_components_and_keep_duplicate_titles() {
    let mut item = Item {
        target: Target {
            id: "1".into(),
            name: "../A\\B".into(),
            folder: false,
        },
        mime: "audio/mpeg".into(),
        size: None,
        url: None,
    };
    let mut used = HashSet::new();
    let name = copy::unique_name(&item, &mut used);
    assert_eq!(Path::new(&name).components().count(), 1);
    assert!(name.ends_with(".mp3"));
    assert!(copy::unique_name(&item, &mut used).ends_with(" (2).mp3"));
    item.target.name = "Unsafe.exe".into();
    assert_eq!(item.file_name(), "Unsafe.exe.mp3");
    item.target.name = "NUL".into();
    assert_eq!(item.file_name(), "_NUL.mp3");
    item.target.name = "..".into();
    assert_eq!(item.file_name(), "Untitled.mp3");
}

struct Fixture {
    address: String,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Fixture {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/device/root.xml", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let thread = thread::spawn(move || {
            while !done.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((socket, _)) => serve(socket),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2))
                    }
                    Err(e) => panic!("{e}"),
                }
            }
        });
        Self {
            address,
            stop,
            thread: Some(thread),
        }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let result = self.thread.take().unwrap().join();
        if !thread::panicking() {
            result.unwrap();
        }
    }
}

fn serve(mut stream: TcpStream) {
    // Accepted sockets inherit nonblocking mode from the listener on Windows.
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut reader = BufReader::new(&stream);
    let mut request = String::new();
    reader.read_line(&mut request).unwrap();
    let mut size = 0;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap() == 0 || header.trim().is_empty() {
            break;
        }
        if let Some(value) = header.to_lowercase().strip_prefix("content-length:") {
            size = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; size];
    reader.read_exact(&mut body).unwrap();
    let body = String::from_utf8(body).unwrap();
    let output = if request.starts_with("GET / ") {
        "<html>Server dashboard</html>".into()
    } else if request.starts_with("GET /device/root.xml ")
        || request.starts_with("GET /rootDesc.xml ")
    {
        description(&format!(
            "uuid:fixture-{}",
            stream.local_addr().unwrap().port()
        ))
    } else if request.starts_with("POST /device/control ") || request.starts_with("POST /control ")
    {
        assert!(body.contains("ContentDirectory:2"));
        browse(&body)
    } else if request.starts_with("GET /track ") {
        "data".into()
    } else if request.starts_with("GET /incomplete ") {
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: 99\r\nConnection: close\r\n\r\nbad"
        )
        .unwrap();
        return;
    } else {
        panic!("Unexpected request {request}")
    };
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{output}",
        output.len()
    )
    .unwrap();
}
fn browse(body: &str) -> String {
    let track = |id: &str, url: &str| {
        format!(
            r#"<item id="{id}"><dc:title>Song</dc:title><upnp:class>object.item.audioItem</upnp:class><res protocolInfo="http-get:*:image/jpeg:*">/art</res><res size="4" protocolInfo="http-get:*:audio/mpeg:*">/{url}</res></item>"#
        )
    };
    let folder = |id: &str, name: &str| {
        format!(r#"<container id="{id}"><dc:title>{name}</dc:title></container>"#)
    };
    let (children, total) = if body.contains("<ObjectID>0</ObjectID>") {
        if body.contains("<StartingIndex>0</StartingIndex>") {
            (vec![folder("A&amp;B", "Albums")], 2)
        } else {
            (vec![track("broken", "incomplete")], 2)
        }
    } else if body.contains("<ObjectID>A&amp;B</ObjectID>") {
        (
            vec![
                track("t1", "track"),
                track("t2", "track"),
                folder("empty", "Empty"),
            ],
            3,
        )
    } else if body.contains("<ObjectID>loop</ObjectID>") {
        (
            vec![
                folder("loop", "Back"),
                track("loop-track", "track").replace("size=\"4\"", ""),
            ],
            2,
        )
    } else if body.contains("<ObjectID>empty</ObjectID>") {
        (vec![], 0)
    } else if body.contains("<ObjectID>broken</ObjectID>") {
        (vec![track("broken", "incomplete")], 1)
    } else {
        (vec![track("t1", "track")], 1)
    };
    let didl = format!(
        r#"<DIDL-Lite xmlns:dc="dc" xmlns:upnp="upnp">{}</DIDL-Lite>"#,
        children.join("")
    );
    format!(
        r#"<s:Envelope xmlns:s="soap"><s:Body><u:BrowseResponse xmlns:u="dir"><Result>{}</Result><NumberReturned>{}</NumberReturned><TotalMatches>{total}</TotalMatches></u:BrowseResponse></s:Body></s:Envelope>"#,
        quick_xml::escape::escape(&didl),
        children.len()
    )
}

fn connect(fixture: &Fixture) -> PathBuf {
    let device = runtime()
        .block_on(protocol::resolve(&fixture.address))
        .unwrap();
    assert_eq!(device.server.name, "Photos & Music");
    Bookmark {
        server: device.server,
        trail: Vec::new(),
        label: None,
    }
    .path()
}

#[test]
fn addresses_keep_the_http_port_separate_from_discovery() {
    use protocol::Address;
    for (input, expected) in [
        (" 192.0.2.10:1338 ", "http://192.0.2.10:1338/"),
        ("media.local:80", "http://media.local/"),
        ("[::1]:1338", "http://[::1]:1338/"),
        ("[::]:1338", "http://[::1]:1338/"),
        ("0.0.0.0:1338", "http://127.0.0.1:1338/"),
        ("https://media.local:8443/", "https://media.local:8443/"),
    ] {
        let endpoint = Address::parse(input).unwrap();
        assert_eq!(endpoint, Address::Endpoint(Url::parse(expected).unwrap()));
        assert!(endpoint.matches(&format!("{expected}another/device.xml")));
    }
    assert!(
        !Address::parse("media.local:1338")
            .unwrap()
            .matches("http://media.local:9000/device.xml")
    );
    for host in ["192.0.2.10", "media.local", "::1", "[::1]"] {
        assert!(matches!(Address::parse(host), Ok(Address::Host(_))));
    }
    for bad in [
        "",
        "media.local:",
        "media.local:0",
        "media.local:65536",
        "media.local:bad",
        "user@media.local:1338",
        "file:///device.xml",
    ] {
        assert!(Address::parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn host_port_opens_and_saves_the_description_instead_of_the_dashboard() {
    let fixture = Fixture::new();
    let url = Url::parse(&fixture.address).unwrap();
    let host = format!("127.0.0.1:{}", url.port().unwrap());
    let expected = format!("http://{host}/rootDesc.xml");
    runtime().block_on(async {
        for input in [
            host.clone(),
            format!("http://{host}/"),
            format!("{host}/rootDesc.xml"),
        ] {
            let device = protocol::resolve(&input).await.unwrap();
            assert_eq!(device.server.address, expected);
            assert_eq!(
                device
                    .children(&protocol::client().unwrap(), "0")
                    .await
                    .unwrap()
                    .len(),
                2
            );
        }
    });
}

#[test]
fn local_server_appears_even_when_ssdp_does_not_reply() {
    let fixture = Fixture::new();
    let port = Url::parse(&fixture.address).unwrap().port().unwrap();
    let silent = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let mut results = Vec::new();
    runtime()
        .block_on(protocol::discover_at(
            silent.local_addr().unwrap(),
            Some(port),
            |d| results.push(d.server.address),
        ))
        .unwrap();
    assert_eq!(results, [format!("http://127.0.0.1:{port}/rootDesc.xml")]);
}

#[test]
#[ignore = "requires a running local dms and EXPLORER_TEST_DMS_HOST"]
fn live_local_dms() {
    let host = std::env::var("EXPLORER_TEST_DMS_HOST").unwrap();
    runtime().block_on(async {
        let manual = protocol::resolve(&format!("{host}:1338")).await.unwrap();
        let client = protocol::client().unwrap();
        let items = manual.children(&client, "0").await.unwrap();
        let mut found = Vec::new();
        protocol::discover(None, |d| {
            if d.server.id == manual.server.id {
                found.push(d);
            }
        }).await.unwrap();
        assert_eq!(found.len(), 1);
        let local = found.pop().unwrap();
        assert_eq!(local.children(&client, "0").await.unwrap().len(), items.len());
        eprintln!("Explorer found one matching device. Manual and automatic connections each returned {} items.", items.len());
        for input in [host.clone(), format!("http://{host}:1338/"), "[::]:1338".to_owned()] {
            let device = protocol::resolve(&input).await.unwrap();
            assert_eq!(device.server.id, manual.server.id);
        }
    });
}

#[test]
fn targeted_search_merges_duplicate_replies_and_validates_the_description() {
    let fixture = Fixture::new();
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let target = socket.local_addr().unwrap();
    let address = fixture.address.clone();
    let responder = thread::spawn(move || {
        let mut packet = [0; 1024];
        let (n, from) = socket.recv_from(&mut packet).unwrap();
        let query = std::str::from_utf8(&packet[..n]).unwrap();
        assert!(query.starts_with("M-SEARCH * HTTP/1.1\r\n"));
        assert!(query.contains("urn:schemas-upnp-org:device:MediaServer:1"));
        let reply = format!("HTTP/1.1 200 OK\r\nLOCATION: {address}\r\n\r\n");
        for _ in 0..2 {
            socket.send_to(reply.as_bytes(), from).unwrap();
        }
    });
    let mut results = Vec::new();
    runtime()
        .block_on(protocol::discover_at(target, None, |d| {
            results.push(d.server)
        }))
        .unwrap();
    responder.join().unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].address, fixture.address);
}

#[test]
fn paged_browsing_and_recursive_copy_use_the_advertised_media_resource() {
    let fixture = Fixture::new();
    let root = connect(&fixture);
    let listing = list_dir(&root).unwrap();
    assert_eq!(listing.len(), 2);
    let albums = &listing[0].path;
    assert_eq!(list_dir(albums).unwrap().len(), 3);
    let destination = tempfile::tempdir().unwrap();
    let album = destination.path().join("Albums");
    fs::create_dir(&album).unwrap();
    fs::write(album.join("Song.mp3"), "previous").unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    for choice in [ConflictChoice::Skip, ConflictChoice::Replace] {
        let progress = Arc::new(Mutex::new(None));
        runtime().block_on(async {
            let plan = copy::Plan::prepare(vec![albums.clone()], destination.path(), &cancel)
                .await
                .unwrap();
            plan.run(choice, cancel.clone(), progress.clone())
                .await
                .unwrap();
        });
        assert_eq!(
            fs::read_to_string(album.join("Song.mp3")).unwrap(),
            if choice == ConflictChoice::Skip {
                "previous"
            } else {
                "data"
            }
        );
        assert_eq!(fs::read(album.join("Song (2).mp3")).unwrap(), b"data");
        assert!(album.join("Empty").is_dir());
        assert_eq!(
            progress.lock().unwrap().as_ref().unwrap().completed_files,
            if choice == ConflictChoice::Skip { 1 } else { 2 }
        );
    }
}

#[test]
fn copy_multiple_items_handles_cycles_unknown_sizes_and_missing_metadata() {
    use crate::explorer::clipboard::{
        FileClipboard, FileClipboardOperation, clipboard_item_for_files, file_clipboard_from_item,
    };
    let fixture = Fixture::new();
    let root = connect(&fixture);
    let albums = &list_dir(&root).unwrap()[0].path;
    // This server returns t1 for t2 metadata, forcing a fresh parent lookup.
    let track = list_dir(albums).unwrap()[1].path.clone();
    let cycle = root.join(encoded(&Target {
        id: "loop".into(),
        name: "Loop".into(),
        folder: true,
    }));
    let clipboard = FileClipboard::new(FileClipboardOperation::Copy, vec![track, cycle]);
    let item = clipboard_item_for_files(&clipboard).unwrap();
    assert!(item.files().is_none());
    let paths = file_clipboard_from_item(&item).unwrap().paths;
    assert_eq!(paths, clipboard.paths);
    let dest = tempfile::tempdir().unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let state = Arc::new(Mutex::new(None));
    runtime().block_on(async {
        copy::Plan::prepare(paths, dest.path(), &cancel)
            .await
            .unwrap()
            .run(ConflictChoice::Replace, cancel, state.clone())
            .await
            .unwrap();
    });
    assert_eq!(fs::read(dest.path().join("Song.mp3")).unwrap(), b"data");
    assert_eq!(
        fs::read(dest.path().join("Loop/Song.mp3")).unwrap(),
        b"data"
    );
    assert!(!dest.path().join("Loop/Back").exists());
    let state = state.lock().unwrap();
    let progress = state.as_ref().unwrap();
    assert_eq!(progress.completed_files, 2);
    assert_eq!(progress.copied_bytes, 8);
    assert_eq!(progress.total_bytes, 0);
}

#[test]
fn interrupted_download_and_cancel_leave_no_partial_file() {
    let fixture = Fixture::new();
    let entry = list_dir(&connect(&fixture)).unwrap().pop().unwrap();
    let dest = tempfile::tempdir().unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    runtime().block_on(async {
        let plan = copy::Plan::prepare(vec![entry.path.clone()], dest.path(), &cancel)
            .await
            .unwrap();
        assert!(
            plan.run(ConflictChoice::Replace, cancel.clone(), Default::default())
                .await
                .is_err()
        );
        cancel.store(true, Ordering::Release);
        assert!(
            copy::Plan::prepare(vec![entry.path], dest.path(), &cancel)
                .await
                .is_err()
        );
    });
    assert_eq!(fs::read_dir(dest.path()).unwrap().count(), 0);
}

#[gpui::test]
fn media_and_both_groups_offer_one_connect_button(cx: &mut gpui::TestAppContext) {
    use crate::{explorer::test_support::test_view_entity, settings::SidebarGroupKind};
    let (_temp, view, cx) = test_view_entity(cx, &[]);
    cx.update(|_, app| {
        view.update(app, |v, cx| {
            v.path = server("uuid:toolbar")
                .path()
                .join(encoded(&folder("videos")));
            v.read_error = Some("Folder unavailable".into());
            assert_eq!(v.search_placeholder(), "Search Family / 旅行");
            assert!(!v.can_open_properties());
            cx.notify();
        })
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("utility-media-save").is_some());
    assert!(cx.debug_bounds("utility-connect-sftp").is_some());
    assert!(cx.debug_bounds("utility-media-servers").is_none());
    assert!(cx.debug_bounds("recursive-search-toggle").is_none());
    assert!(cx.debug_bounds("media-root").is_some());
    assert!(cx.debug_bounds("media-retry").is_some());
    for group in [SidebarGroupKind::Drives, SidebarGroupKind::Network] {
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.navigate_to_sidebar_group(group, cx);
                cx.notify()
            })
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("utility-connect-sftp").is_some());
        assert!(cx.debug_bounds("utility-media-servers").is_none());
        assert!(cx.debug_bounds("utility-media-save").is_none());
    }
}
