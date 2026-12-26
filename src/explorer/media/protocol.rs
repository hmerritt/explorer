//! UPnP AV discovery, device descriptions and ContentDirectory browsing.
use super::{Bookmark, Item, Server, Target};
use reqwest::{Client, Url};
use roxmltree::{Document, Node};
use std::{
    collections::HashSet,
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use tokio::{
    net::UdpSocket,
    time::{Instant, timeout_at},
};

const SSDP: &str = "239.255.255.250:1900";
const DMS_PORT: u16 = 1338;
const ROOT_DESCRIPTION: &str = "/rootDesc.xml";
const SEARCH: &str = "urn:schemas-upnp-org:device:MediaServer:1";
const DIRECTORY: &str = "urn:schemas-upnp-org:service:ContentDirectory:";
const PAGE_SIZE: usize = 128;

pub(super) fn client() -> Result<Client, String> {
    Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(4))
        .read_timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())
}

pub(super) fn http_url(raw: &str) -> Result<Url, String> {
    Url::parse(raw)
        .ok()
        .filter(|u| {
            matches!(u.scheme(), "http" | "https")
                && u.has_host()
                && u.username().is_empty()
                && u.password().is_none()
                && u.fragment().is_none()
        })
        .ok_or_else(|| "Enter a full HTTP or HTTPS device description URL.".to_owned())
}

async fn xml(request: reqwest::RequestBuilder, limit: usize) -> Result<String, String> {
    let mut response = request
        .redirect_policy(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| e.without_url().to_string())?;
    if !response.status().is_success() {
        return Err(format!("Server returned {}.", response.status()));
    }
    let mut data = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| e.without_url().to_string())?
    {
        if data.len() + chunk.len() > limit {
            return Err("Media server response is too large.".into());
        }
        data.extend_from_slice(&chunk);
    }
    String::from_utf8(data).map_err(|_| "Invalid media server XML encoding.".into())
}

fn child<'a>(n: Node<'a, '_>, name: &str) -> Option<&'a str> {
    n.children()
        .find(|c| c.tag_name().name() == name)?
        .text()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

#[derive(Clone, Debug)]
pub(super) struct Device {
    pub server: Server,
    service: String,
    control: Url,
}

pub(super) fn description(address: Url, body: &str) -> Result<Device, String> {
    let invalid =
        "This address does not describe a UPnP media server. Enter its device description URL.";
    let doc = Document::parse(body).map_err(|_| invalid)?;
    let base = child(doc.root_element(), "URLBase")
        .and_then(|v| http_url(v).ok())
        .unwrap_or_else(|| address.clone());
    for device in doc
        .descendants()
        .filter(|n| n.tag_name().name() == "device")
    {
        if !child(device, "deviceType").is_some_and(|s| s.contains(":device:MediaServer:")) {
            continue;
        }
        let Some(id) = child(device, "UDN") else {
            continue;
        };
        for service in device
            .children()
            .filter(|n| n.tag_name().name() == "serviceList")
            .flat_map(|n| n.children())
            .filter(|n| n.tag_name().name() == "service")
        {
            let Some(kind) = child(service, "serviceType").filter(|s| {
                s.strip_prefix(DIRECTORY)
                    .is_some_and(|v| v.parse::<u32>().is_ok())
            }) else {
                continue;
            };
            let Some(control) = child(service, "controlURL").and_then(|s| base.join(s).ok()) else {
                continue;
            };
            if control.host() != address.host() || http_url(control.as_str()).is_err() {
                continue;
            }
            return Ok(Device {
                server: Server {
                    id: id.into(),
                    name: child(device, "friendlyName").unwrap_or(id).into(),
                    address: address.to_string(),
                },
                service: kind.into(),
                control,
            });
        }
    }
    Err(invalid.into())
}

pub(super) async fn describe(client: &Client, address: Url) -> Result<Device, String> {
    let body = xml(client.get(address.clone()), 1024 * 1024).await?;
    description(address, &body)
}

pub(super) fn location(packet: &[u8], sender: IpAddr) -> Option<Url> {
    let mut lines = std::str::from_utf8(packet).ok()?.lines();
    if lines.next()?.split_whitespace().nth(1)? != "200" {
        return None;
    }
    let url = lines
        .filter_map(|line| line.split_once(':'))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("location"))?
        .1;
    let url = http_url(url.trim()).ok()?;
    // Automatic discovery may only fetch a description from the responder.
    let host = url
        .host_str()?
        .trim_matches(['[', ']'])
        .parse::<IpAddr>()
        .ok()?;
    (host == sender).then_some(url)
}

pub(super) async fn discover(host: Option<&str>, found: impl FnMut(Device)) -> Result<(), String> {
    let target: SocketAddr = if let Some(host) = host {
        let host = host.trim_matches(['[', ']']);
        let resolved = tokio::time::timeout(
            Duration::from_secs(4),
            tokio::net::lookup_host((host, 1900)),
        )
        .await
        .map_err(|_| "Host lookup timed out.")?
        .map_err(|_| "Unknown host. Enter a device URL or hostname.")?;
        resolved
            .min_by_key(|s| s.is_ipv6())
            .ok_or("Could not resolve the server address.")?
    } else {
        SSDP.parse().unwrap()
    };
    discover_at(target, host.is_none().then_some(DMS_PORT), found).await
}

async fn search_socket(target: SocketAddr) -> Result<UdpSocket, String> {
    let socket = UdpSocket::bind(if target.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    })
    .await
    .map_err(|e| e.to_string())?;
    let query = format!(
        "M-SEARCH * HTTP/1.1\r\nHOST: {target}\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: {SEARCH}\r\n\r\n"
    );
    socket
        .send_to(query.as_bytes(), target)
        .await
        .map_err(|e| format!("Cannot search the network. {e}"))?;
    Ok(socket)
}

pub(super) async fn discover_at(
    target: SocketAddr,
    local_port: Option<u16>,
    mut found: impl FnMut(Device),
) -> Result<(), String> {
    let client = client()?;
    let mut seen = HashSet::new();
    let mut ids = HashSet::new();
    let mut pending = tokio::task::JoinSet::<Result<Device, String>>::new();
    // A local dms instance may not receive multicast sent by its own host.
    // Check its loopback endpoints alongside SSDP, even when UDP is unavailable.
    if let Some(port) = local_port {
        for host in ["127.0.0.1", "[::1]"] {
            let url = http_url(&format!("http://{host}:{port}{ROOT_DESCRIPTION}"))?;
            seen.insert(url.clone());
            let client = client.clone();
            pending.spawn(async move {
                tokio::time::timeout(Duration::from_secs(2), describe(&client, url))
                    .await
                    .map_err(|_| "Local media server timed out.")?
            });
        }
    }
    let socket = search_socket(target).await;
    let until = Instant::now() + Duration::from_millis(2600);
    let mut packet = [0; 8192];
    let search = loop {
        let socket = match &socket {
            Ok(socket) => socket,
            Err(error) => break Err(error.clone()),
        };
        while let Some(result) = pending.try_join_next() {
            if let Ok(Ok(device)) = result {
                if ids.insert(device.server.id.clone()) {
                    found(device)
                }
            }
        }
        if Instant::now() >= until {
            break Ok(());
        }
        let result = timeout_at(
            until.min(Instant::now() + Duration::from_millis(100)),
            socket.recv_from(&mut packet),
        )
        .await;
        let (len, sender) = match result {
            Ok(Ok(v)) => v,
            Err(_) => continue,
            Ok(Err(e)) => break Err(e.to_string()),
        };
        if !target.ip().is_multicast() && sender.ip() != target.ip() {
            continue;
        }
        if let Some(url) = location(&packet[..len], sender.ip())
            && seen.len() < 64
            && seen.insert(url.clone())
        {
            let client = client.clone();
            pending.spawn(async move { describe(&client, url).await });
        }
    };
    let finish = Instant::now() + Duration::from_secs(3);
    while let Ok(Some(result)) = timeout_at(finish, pending.join_next()).await {
        if let Ok(Ok(device)) = result
            && ids.insert(device.server.id.clone())
        {
            found(device)
        }
    }
    if ids.is_empty() { search } else { Ok(()) }
}

#[derive(Debug, PartialEq)]
pub(super) enum Address {
    Host(String),
    Endpoint(Url),
    Description(Url),
}

impl Address {
    pub(super) fn parse(input: &str) -> Result<Self, String> {
        let input = input.trim();
        let invalid = "Enter a hostname, IP address, host:port or device description URL.";
        if input.is_empty() || input.contains('\\') || input.chars().any(char::is_control) {
            return Err(invalid.into());
        }
        let has_scheme = input.contains("://");
        let raw = if let Ok(ip) = input.parse::<std::net::Ipv6Addr>() {
            format!("http://[{ip}]")
        } else if has_scheme {
            input.to_owned()
        } else {
            format!("http://{input}")
        };
        let mut url = http_url(&raw).map_err(|_| invalid)?;
        let authority = raw
            .split_once("://")
            .ok_or(invalid)?
            .1
            .split(['/', '?', '#'])
            .next()
            .unwrap_or_default();
        if authority.is_empty()
            || authority.contains('@')
            || authority.ends_with(':')
            || url.port() == Some(0)
        {
            return Err(invalid.into());
        }
        // Listener addresses printed by local servers refer to all interfaces.
        match url.host_str() {
            Some("[::]") => url.set_host(Some("[::1]")).map_err(|_| invalid)?,
            Some("0.0.0.0") => url.set_host(Some("127.0.0.1")).map_err(|_| invalid)?,
            _ => {}
        }
        if url.path() != "/" || url.query().is_some() {
            return Ok(Self::Description(url));
        }
        // URL parsing normalizes away an explicit default port such as :80.
        if has_scheme || url.port().is_some() || authority.ends_with(":80") {
            Ok(Self::Endpoint(url))
        } else {
            Ok(Self::Host(url.host_str().ok_or(invalid)?.to_owned()))
        }
    }

    pub(super) fn matches(&self, advertised: &str) -> bool {
        http_url(advertised).is_ok_and(|url| match self {
            Self::Host(host) => url.host_str() == Some(host),
            Self::Endpoint(base) => url.origin() == base.origin(),
            Self::Description(_) => false,
        })
    }
}

pub(super) async fn resolve(input: &str) -> Result<Device, String> {
    let host = match Address::parse(input)? {
        Address::Description(url) => return describe(&client()?, url).await,
        Address::Endpoint(base) => {
            let client = client()?;
            let mut url = base.clone();
            url.set_path(ROOT_DESCRIPTION);
            if let Ok(device) = describe(&client, url).await {
                return Ok(device);
            }
            return describe(&client, base).await;
        }
        Address::Host(host) => host,
    };
    let mut options = Vec::new();
    let search = discover(Some(&host), |d| options.push(d)).await;
    match options.len() {
        1 => Ok(options.remove(0)),
        0 => {
            let url = http_url(&format!("http://{host}:{DMS_PORT}{ROOT_DESCRIPTION}"))?;
            if let Ok(device) = describe(&client()?, url).await {
                return Ok(device);
            }
            search?;
            Err(
                "No reply from this host. Enter host:port or the full device description URL."
                    .into(),
            )
        }
        _ => Err(
            "Several servers use this host. Select one or enter its full device description URL."
                .into(),
        ),
    }
}

struct Page {
    items: Vec<Item>,
    total: usize,
    returned: usize,
}

fn parse_page(body: &str, base: &Url) -> Result<Page, String> {
    let doc = Document::parse(body).map_err(|e| e.to_string())?;
    let response = doc
        .descendants()
        .find(|n| n.tag_name().name() == "BrowseResponse")
        .ok_or("The server did not return a library listing.")?;
    let total = child(response, "TotalMatches")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let mut items = Vec::new();
    if let Some(result) = child(response, "Result") {
        let didl = Document::parse(result).map_err(|e| format!("Invalid media listing. {e}"))?;
        for n in didl
            .root_element()
            .children()
            .filter(|n| matches!(n.tag_name().name(), "container" | "item"))
        {
            let id = n
                .attribute("id")
                .filter(|s| !s.is_empty())
                .ok_or("Missing media object ID.")?;
            let folder = n.tag_name().name() == "container";
            let name = child(n, "title").unwrap_or(id).to_owned();
            let resource = n
                .children()
                .filter(|r| r.tag_name().name() == "res")
                .filter_map(|r| {
                    let info = r.attribute("protocolInfo").unwrap_or("");
                    let mime = info.split(':').nth(2).unwrap_or("").to_ascii_lowercase();
                    let raw = r.text()?.trim();
                    if raw.is_empty() {
                        return None;
                    }
                    let url = base.join(raw).ok()?;
                    let url = http_url(url.as_str()).ok()?;
                    let size = r.attribute("size").and_then(|v| v.parse().ok());
                    // Prefer original media over transcoded alternatives and album art.
                    let class = child(n, "class").unwrap_or("");
                    let matches = (mime.starts_with("audio/") && class.contains("audioItem"))
                        || (mime.starts_with("video/") && class.contains("videoItem"))
                        || (mime.starts_with("image/") && class.contains("imageItem"));
                    Some(((!matches, info.contains("DLNA.ORG_CI=1")), url, mime, size))
                })
                .min_by_key(|r| r.0);
            let (url, mime, size) = resource
                .map(|(_, u, m, s)| (Some(u), m, s))
                .unwrap_or_default();
            items.push(Item {
                target: Target {
                    id: id.into(),
                    name,
                    folder,
                },
                url,
                mime,
                size,
            });
        }
    }
    let returned = child(response, "NumberReturned")
        .and_then(|s| s.parse().ok())
        .unwrap_or(items.len());
    if returned != items.len() {
        return Err("Incomplete media listing.".into());
    }
    Ok(Page {
        items,
        total,
        returned,
    })
}

impl Device {
    async fn page(
        &self,
        client: &Client,
        id: &str,
        start: usize,
        metadata: bool,
    ) -> Result<Page, String> {
        let service = &self.service;
        let flag = if metadata {
            "BrowseMetadata"
        } else {
            "BrowseDirectChildren"
        };
        let count = if metadata { 1 } else { PAGE_SIZE };
        let body = format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><s:Body>
<u:Browse xmlns:u="{service}"><ObjectID>{}</ObjectID><BrowseFlag>{flag}</BrowseFlag><Filter>*</Filter><StartingIndex>{start}</StartingIndex><RequestedCount>{count}</RequestedCount><SortCriteria/></u:Browse>
</s:Body></s:Envelope>"#,
            quick_xml::escape::escape(id)
        );
        let request = client
            .post(self.control.clone())
            .header("Content-Type", "text/xml; charset=\"utf-8\"")
            .header("SOAPAction", format!("\"{service}#Browse\""))
            .body(body);
        parse_page(&xml(request, 8 * 1024 * 1024).await?, &self.control)
    }

    pub(super) async fn children(&self, client: &Client, id: &str) -> Result<Vec<Item>, String> {
        let mut items = Vec::new();
        let mut ids = HashSet::new();
        loop {
            let page = self.page(client, id, items.len(), false).await?;
            if page.returned == 0 {
                if items.len() < page.total {
                    return Err("The media server stopped returning results.".into());
                }
                break;
            }
            for item in page.items {
                if !ids.insert(item.target.id.clone()) {
                    return Err("The library changed during browsing. Refresh to retry.".into());
                }
                items.push(item);
            }
            if (page.total > 0 && items.len() >= page.total)
                || (page.total == 0 && page.returned < PAGE_SIZE)
            {
                break;
            }
        }
        Ok(items)
    }

    pub(super) async fn item(&self, client: &Client, location: &Bookmark) -> Result<Item, String> {
        let id = location.id();
        let matches = |i: &Item| !i.target.folder && i.target.id == id;
        if let Ok(page) = self.page(client, id, 0, true).await
            && let Some(item) = page.items.into_iter().find(&matches)
            && item.url.is_some()
        {
            return Ok(item);
        }
        // Some servers provide resource URLs only when browsing the parent.
        let (_, parents) = location.trail.split_last().ok_or("Select a media file.")?;
        let parent = parents.last().map_or("0", |p| p.id.as_str());
        self.children(client, parent)
            .await?
            .into_iter()
            .find(matches)
            .ok_or_else(|| "This item is no longer available. Refresh the library.".into())
    }
}
