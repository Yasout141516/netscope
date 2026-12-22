//! Read-only UPnP client for the router's port-mapping list.
//!
//! Everything the router sends (SSDP replies, XML, SOAP) is untrusted input:
//! replies and URLs are accepted only from the gateway's own address, nothing
//! follows redirects, every read is size-capped, and no DTD is ever processed.
//! The client can send exactly one SOAP action, `GetGenericPortMappingEntry`.

use std::io::{ErrorKind, Read};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::Event;
use quick_xml::reader::Reader;

use super::{PortMapping, UpnpOutcome};

/// The only SOAP action this module may ever send.
const ACTION: &str = "GetGenericPortMappingEntry";

/// Service types we are willing to talk to, in preference order.
const SERVICES: [&str; 3] = [
    "urn:schemas-upnp-org:service:WANIPConnection:2",
    "urn:schemas-upnp-org:service:WANIPConnection:1",
    "urn:schemas-upnp-org:service:WANPPPConnection:1",
];

const SSDP_TARGETS: [&str; 2] = [
    "urn:schemas-upnp-org:device:InternetGatewayDevice:1",
    "urn:schemas-upnp-org:device:InternetGatewayDevice:2",
];

const SSDP_GROUP: (Ipv4Addr, u16) = (Ipv4Addr::new(239, 255, 255, 250), 1900);

/// The largest UDP payload, rounded up.
const MAX_DATAGRAM: usize = 65_536;

/// Bounds for one probe.
#[derive(Debug, Clone)]
pub struct ProbeLimits {
    pub ssdp_wait: Duration,
    pub http_timeout: Duration,
    pub max_description: usize,
    pub max_soap: usize,
    /// Most mappings to read. Reaching it is a full reading, not a failure:
    /// 128 rules is more than a home router holds.
    pub max_mappings: u32,
    /// The whole probe, SSDP included. Past it the mapping loop stops with
    /// `read_failed`. A request already in flight may overrun by up to
    /// `http_timeout`.
    pub total: Duration,
}

impl Default for ProbeLimits {
    fn default() -> Self {
        Self {
            ssdp_wait: Duration::from_secs(3),
            http_timeout: Duration::from_secs(3),
            max_description: 64 * 1024,
            max_soap: 16 * 1024,
            max_mappings: 128,
            total: Duration::from_secs(15),
        }
    }
}

/// Why the mapping list ended before the cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MappingEnd {
    /// A SOAP fault with its UPnP error code (0 when it has none).
    Fault(u32),
    /// The response was not a usable mapping entry.
    Malformed,
}

/// Whether a fault at `index` is the router's way of saying "no more
/// entries": 713 anywhere, and 714 or 402 once at least one entry was read.
fn fault_ends_list(code: u32, index: u32) -> bool {
    code == 713 || (index > 0 && matches!(code, 714 | 402))
}

/// `Instant::now() + d`, falling back to a minute when that overflows.
fn deadline_after(d: Duration) -> Instant {
    let now = Instant::now();
    now.checked_add(d).unwrap_or(now + Duration::from_secs(60))
}

/// Look for a UPnP gateway at `gateway` and read its port mappings.
/// Blocking: call from `spawn_blocking`. `Failed` when the probe couldn't run
/// (no socket, or no search went out), which says nothing about the router.
pub fn probe(gateway: Ipv4Addr, limits: &ProbeLimits) -> UpnpOutcome {
    let total = deadline_after(limits.total);
    let ssdp_deadline = deadline_after(limits.ssdp_wait).min(total);
    probe_from(discover(gateway, ssdp_deadline), gateway, limits, total)
}

fn probe_from(
    discovery: Discovery,
    gateway: Ipv4Addr,
    limits: &ProbeLimits,
    total: Instant,
) -> UpnpOutcome {
    match discovery {
        Discovery::Found(location) => read_gateway(gateway, &location, limits, total),
        Discovery::NotFound => UpnpOutcome::NotFound,
        Discovery::CouldNotProbe => UpnpOutcome::Failed,
    }
}

// ---------------------------------------------------------------- SSDP

/// What SSDP discovery learnt.
#[derive(Debug, PartialEq, Eq)]
enum Discovery {
    /// The gateway's description URL.
    Found(String),
    /// The search went out and the gateway didn't answer in time.
    NotFound,
    /// The search never went out: no socket, or every send to every
    /// target failed.
    CouldNotProbe,
}

fn discover(gateway: Ipv4Addr, deadline: Instant) -> Discovery {
    let any = SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0));
    discover_via(any, &ssdp_targets(gateway), gateway, deadline)
}

/// Where the search goes: the SSDP group, and the gateway's SSDP port
/// directly. With Hyper-V, VPN or VirtualBox adapters Windows may send the
/// group copy out an adapter the router isn't on; the unicast copy follows
/// the route to the gateway. Both are discovery only, not a change.
fn ssdp_targets(gateway: Ipv4Addr) -> Vec<SocketAddr> {
    vec![
        SocketAddr::from(SSDP_GROUP),
        SocketAddr::from((gateway, SSDP_GROUP.1)),
    ]
}

/// Search from a socket bound to `bind`, sending to each of `to`. Only a
/// reply from the gateway counts, whichever search it answers.
fn discover_via(
    bind: SocketAddr,
    to: &[SocketAddr],
    gateway: Ipv4Addr,
    deadline: Instant,
) -> Discovery {
    let couldnt = |step: &str, e: std::io::Error| {
        tracing::warn!(step, kind = ?e.kind(), "upnp discovery couldn't run");
        Discovery::CouldNotProbe
    };
    let socket = match UdpSocket::bind(bind) {
        Ok(s) => s,
        Err(e) => return couldnt("bind", e),
    };
    let mut last_err = None;
    let mut sent = false;
    for &dest in to {
        for st in SSDP_TARGETS {
            let msg = format!(
                "M-SEARCH * HTTP/1.1\r\nHOST: {dest}\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: {st}\r\n\r\n"
            );
            match socket.send_to(msg.as_bytes(), dest) {
                Ok(_) => sent = true,
                Err(e) => last_err = Some(e),
            }
        }
    }
    if !sent {
        let e = last_err.unwrap_or_else(|| ErrorKind::Other.into());
        return couldnt("send", e);
    }
    // Big enough for any UDP datagram: on Windows a longer one than the
    // buffer fails the read whole (WSAEMSGSIZE) instead of truncating.
    // On the heap, once per discovery.
    let mut buf = vec![0u8; MAX_DATAGRAM];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Discovery::NotFound;
        }
        if let Err(e) = socket.set_read_timeout(Some(left)) {
            return couldnt("timeout", e);
        }
        match socket.recv_from(&mut buf) {
            Ok((n, SocketAddr::V4(from))) => {
                if let Some(loc) = parse_ssdp_reply(*from.ip(), &buf[..n], gateway) {
                    return Discovery::Found(loc);
                }
            }
            Ok(_) => {}
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return Discovery::NotFound
            }
            // Anything else (a reset from an ICMP error) is one bad packet;
            // the deadline still bounds the loop.
            Err(_) => {}
        }
    }
}

/// The `LOCATION` of an SSDP reply, accepted only when the sender and the
/// URL host are both the gateway and the reply names an
/// `InternetGatewayDevice` in its `ST` or `USN`.
pub(crate) fn parse_ssdp_reply(from: Ipv4Addr, bytes: &[u8], gateway: Ipv4Addr) -> Option<String> {
    if from != gateway {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let mut lines = text.lines();
    // `HTTP/1.1 200 OK`, or `HTTP/1.0 200` from older stacks.
    let mut status = lines.next()?.split_whitespace();
    let (version, code) = (status.next()?, status.next()?);
    if !version.starts_with("HTTP/1.") || code != "200" {
        return None;
    }
    let (mut location, mut is_igd) = (None, false);
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        if name.eq_ignore_ascii_case("location") {
            location = location.or(Some(value.trim()));
        } else if (name.eq_ignore_ascii_case("st") || name.eq_ignore_ascii_case("usn"))
            && value.contains("InternetGatewayDevice")
        {
            is_igd = true;
        }
    }
    let location = location.filter(|_| is_igd)?;
    (http_host(location)? == gateway).then(|| location.to_string())
}

// ----------------------------------------------------------------- URLs

/// Split `http://authority/rest` into `(authority, rest)`; `rest` keeps its
/// leading `/` (or is empty).
fn split_http(url: &str) -> Option<(&str, &str)> {
    let head = url.get(..7)?;
    if !head.eq_ignore_ascii_case("http://") {
        return None;
    }
    let rest = &url[7..];
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    Some((&rest[..end], &rest[end..]))
}

/// The IPv4 host of an `http://` URL. Anything with user info, a name or an
/// IPv6 literal gives `None`.
fn http_host(url: &str) -> Option<Ipv4Addr> {
    let (authority, _) = split_http(url)?;
    if authority.contains('@') {
        return None;
    }
    let host = match authority.split_once(':') {
        Some((h, port)) => {
            port.parse::<u16>().ok()?;
            h
        }
        None => authority,
    };
    host.parse().ok()
}

/// Join a `controlURL` to the description URL. Only `http://` results.
fn resolve_url(base: &str, reference: &str) -> Option<String> {
    let reference = reference.trim();
    if reference.is_empty() || reference.starts_with("//") {
        return None;
    }
    if reference.contains("://") {
        return Some(reference.to_string());
    }
    let (authority, path) = split_http(base)?;
    if reference.starts_with('/') {
        return Some(format!("http://{authority}{reference}"));
    }
    let path = path.split(['?', '#']).next().unwrap_or("");
    let dir = &path[..path.rfind('/').map_or(0, |i| i + 1)];
    let dir = if dir.is_empty() { "/" } else { dir };
    Some(format!("http://{authority}{dir}{reference}"))
}

// ------------------------------------------------------------------ XML

enum Tok {
    Open(String),
    Text(String),
    Close,
}

/// Flatten a document into open/text/close tokens. Returns `None` on a DTD,
/// an unknown entity or malformed XML. Only the five predefined entities and
/// character references are resolved, so nothing can expand.
fn tokens(doc: &[u8]) -> Option<Vec<Tok>> {
    let upper = doc.to_ascii_uppercase();
    if upper.windows(9).any(|w| w == b"<!DOCTYPE") {
        return None;
    }
    let text = std::str::from_utf8(doc).ok()?;
    let mut reader = Reader::from_str(text);
    let mut out = Vec::new();
    loop {
        match reader.read_event().ok()? {
            Event::Start(e) => out.push(Tok::Open(e.local_name().as_ref().to_string())),
            Event::End(_) => out.push(Tok::Close),
            Event::Empty(e) => {
                let name = e.local_name().as_ref().to_string();
                out.push(Tok::Open(name.clone()));
                out.push(Tok::Close);
            }
            Event::Text(t) => out.push(Tok::Text(t.xml10_content().into_owned())),
            Event::CData(t) => out.push(Tok::Text(t.xml10_content().into_owned())),
            Event::GeneralRef(r) => {
                let s = match r.resolve_char_ref().ok()? {
                    Some(c) => c.to_string(),
                    None => resolve_predefined_entity(&r)?.to_string(),
                };
                out.push(Tok::Text(s));
            }
            Event::DocType(_) => return None,
            Event::Eof => return Some(out),
            _ => {}
        }
    }
}

/// A leaf element of a token stream.
struct Leaf<'a> {
    /// How many `<service>` elements opened before this leaf; 0 before the
    /// first. Leaves of one service share it.
    service: usize,
    name: &'a str,
    /// Trimmed.
    text: String,
}

/// The leaf elements of a token stream, in order.
fn leaves(toks: &[Tok]) -> Vec<Leaf<'_>> {
    let mut out = Vec::new();
    let mut service = 0;
    let mut open: Option<(&str, String)> = None;
    for t in toks {
        match t {
            Tok::Open(n) => {
                if n == "service" {
                    service += 1;
                }
                open = Some((n, String::new()));
            }
            Tok::Text(s) => {
                if let Some((_, buf)) = open.as_mut() {
                    buf.push_str(s);
                }
            }
            Tok::Close => {
                if let Some((name, buf)) = open.take() {
                    out.push(Leaf {
                        service,
                        name,
                        text: buf.trim().to_string(),
                    });
                }
            }
        }
    }
    out
}

/// The text of the first leaf called `name`.
fn leaf<'l>(leaves: &'l [Leaf<'_>], name: &str) -> Option<&'l str> {
    leaves
        .iter()
        .find(|l| l.name == name)
        .map(|l| l.text.as_str())
}

/// The control endpoint: URL plus the allowlisted service type it speaks.
struct Control {
    url: String,
    service: &'static str,
}

/// The control endpoint of the best-ranked allowlisted service, its URL
/// joined to the description's `<URLBase>` (UPnP 1.0) or else to `base`, the
/// LOCATION, and accepted only when its host is the gateway. A `<URLBase>`
/// that fails the LOCATION's own check (http, a strict IPv4 host equal to
/// the gateway, no user info) is ignored.
fn find_control(description: &[u8], base: &str, gateway: Ipv4Addr) -> Option<Control> {
    let toks = tokens(description)?;
    let leaves = leaves(&toks);
    let base = leaf(&leaves, "URLBase")
        .filter(|u| http_host(u) == Some(gateway))
        .unwrap_or(base);
    // A type and a URL only pair up inside one `<service>`.
    leaves
        .chunk_by(|a, b| a.service == b.service)
        .filter_map(|service| {
            let ty = leaf(service, "serviceType")?;
            let rank = SERVICES.iter().position(|s| *s == ty)?;
            let url = resolve_url(base, leaf(service, "controlURL")?)?;
            (http_host(&url) == Some(gateway)).then_some((
                rank,
                Control {
                    url,
                    service: SERVICES[rank],
                },
            ))
        })
        // The first of the best rank.
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, c)| c)
}

/// Read one `GetGenericPortMappingEntry` response.
pub(crate) fn parse_mapping(soap: &[u8]) -> Result<PortMapping, MappingEnd> {
    let toks = tokens(soap).ok_or(MappingEnd::Malformed)?;
    let fields = leaves(&toks);
    let get = |name: &str| leaf(&fields, name);
    if toks
        .iter()
        .any(|t| matches!(t, Tok::Open(n) if n == "Fault"))
    {
        return Err(MappingEnd::Fault(
            get("errorCode").and_then(|c| c.parse().ok()).unwrap_or(0),
        ));
    }
    let bad = MappingEnd::Malformed;
    Ok(PortMapping {
        protocol: get("NewProtocol").ok_or(bad)?.to_ascii_uppercase(),
        external_port: get("NewExternalPort")
            .and_then(|s| s.parse().ok())
            .ok_or(bad)?,
        internal_client: get("NewInternalClient").ok_or(bad)?.to_string(),
        internal_port: get("NewInternalPort")
            .and_then(|s| s.parse().ok())
            .ok_or(bad)?,
        description: get("NewPortMappingDescription").unwrap_or("").to_string(),
        enabled: matches!(get("NewEnabled"), Some("1") | Some("true")),
    })
}

// ----------------------------------------------------------------- HTTP

struct Fetched {
    status: u16,
    body: Vec<u8>,
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .max_redirects(0)
        .http_status_as_error(false)
        .proxy(None)
        .build()
        .into()
}

/// Read at most `cap` bytes; a longer body is an error, not a truncation.
fn read_capped(resp: ureq::http::Response<ureq::Body>, cap: usize) -> Option<Fetched> {
    let status = resp.status().as_u16();
    let mut body = Vec::new();
    resp.into_body()
        .into_reader()
        .take(u64::try_from(cap).unwrap_or(u64::MAX).saturating_add(1))
        .read_to_end(&mut body)
        .ok()?;
    (body.len() <= cap).then_some(Fetched { status, body })
}

fn get(agent: &ureq::Agent, url: &str, cap: usize) -> Option<Fetched> {
    read_capped(agent.get(url).call().ok()?, cap)
}

fn soap_envelope(service: &str, index: u32) -> String {
    format!(
        "<?xml version=\"1.0\"?>\r\n\
         <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
         s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\">\
         <s:Body><u:{ACTION} xmlns:u=\"{service}\">\
         <NewPortMappingIndex>{index}</NewPortMappingIndex>\
         </u:{ACTION}></s:Body></s:Envelope>"
    )
}

fn post_action(agent: &ureq::Agent, ctl: &Control, index: u32, cap: usize) -> Option<Fetched> {
    let resp = agent
        .post(&ctl.url)
        .header("Content-Type", "text/xml; charset=\"utf-8\"")
        .header("SOAPAction", format!("\"{}#{ACTION}\"", ctl.service))
        .send(soap_envelope(ctl.service, index))
        .ok()?;
    read_capped(resp, cap)
}

/// Describe the gateway at `location`, then read its mappings. Always
/// `Found`: the gateway answered discovery, whatever happens next.
fn read_gateway(
    gateway: Ipv4Addr,
    location: &str,
    limits: &ProbeLimits,
    deadline: Instant,
) -> UpnpOutcome {
    let failed = |mappings| UpnpOutcome::Found {
        mappings,
        read_failed: true,
    };
    if http_host(location) != Some(gateway) {
        return failed(Vec::new());
    }
    let agent = agent(limits.http_timeout);
    let ctl = (Instant::now() < deadline)
        .then(|| get(&agent, location, limits.max_description))
        .flatten()
        .filter(|r| r.status == 200)
        .and_then(|r| find_control(&r.body, location, gateway));
    let Some(ctl) = ctl else {
        return failed(Vec::new());
    };

    let mut mappings = Vec::new();
    for index in 0..limits.max_mappings {
        if Instant::now() >= deadline {
            return failed(mappings);
        }
        let Some(resp) = post_action(&agent, &ctl, index, limits.max_soap) else {
            return failed(mappings);
        };
        // A SOAP fault arrives as HTTP 500 with a body; anything else is a failure.
        if resp.status != 200 && resp.status != 500 {
            return failed(mappings);
        }
        match parse_mapping(&resp.body) {
            Ok(m) => mappings.push(m),
            Err(MappingEnd::Fault(code)) if fault_ends_list(code, index) => break,
            Err(MappingEnd::Fault(_) | MappingEnd::Malformed) => return failed(mappings),
        }
    }
    UpnpOutcome::Found {
        mappings,
        read_failed: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    const GW: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 1);
    const LOCAL: Ipv4Addr = Ipv4Addr::LOCALHOST;

    /// The `controlURL` of the WANIPConnection (v1/v2) or WANPPPConnection
    /// service, joined to `base` and accepted only when its host is the gateway.
    fn control_url(description: &[u8], base: &str, gateway: Ipv4Addr) -> Option<String> {
        find_control(description, base, gateway).map(|c| c.url)
    }

    fn ssdp(location: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=120\r\nLocation: {location}\r\nST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\n\r\n"
        )
        .into_bytes()
    }

    fn description(service: &str, control: &str) -> String {
        format!(
            "<?xml version=\"1.0\"?><root xmlns=\"urn:schemas-upnp-org:device-1-0\"><device>\
             <deviceList><device><serviceList><service>\
             <serviceType>{service}</serviceType><controlURL>{control}</controlURL>\
             </service></serviceList></device></deviceList></device></root>"
        )
    }

    fn entry(port: u16) -> String {
        format!(
            "<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\">\
             <s:Body><u:GetGenericPortMappingEntryResponse xmlns:u=\"{}\">\
             <NewRemoteHost></NewRemoteHost><NewExternalPort>{port}</NewExternalPort>\
             <NewProtocol>TCP</NewProtocol><NewInternalPort>80</NewInternalPort>\
             <NewInternalClient>192.168.1.9</NewInternalClient><NewEnabled>1</NewEnabled>\
             <NewPortMappingDescription>Tom &amp; Jerry</NewPortMappingDescription>\
             <NewLeaseDuration>0</NewLeaseDuration>\
             </u:GetGenericPortMappingEntryResponse></s:Body></s:Envelope>",
            SERVICES[1]
        )
    }

    fn fault(code: u32) -> String {
        format!(
            "<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\"><s:Body><s:Fault>\
             <faultcode>s:Client</faultcode><faultstring>UPnPError</faultstring><detail>\
             <UPnPError xmlns=\"urn:schemas-upnp-org:control-1-0\"><errorCode>{code}</errorCode>\
             <errorDescription>x</errorDescription></UPnPError></detail></s:Fault></s:Body></s:Envelope>"
        )
    }

    #[derive(Debug, Clone)]
    struct Req {
        method: String,
        path: String,
        soap_action: String,
        body: String,
    }

    fn http(status: &str, extra: &str, body: &[u8]) -> Vec<u8> {
        let mut v = format!(
            "HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        v.extend_from_slice(body);
        v
    }

    /// A tiny local HTTP server. `None` from the handler drops the connection.
    fn serve(
        handler: impl Fn(&Req, usize) -> Option<Vec<u8>> + Send + 'static,
    ) -> (u16, Arc<Mutex<Vec<Req>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { break };
                s.set_read_timeout(Some(Duration::from_secs(5))).ok();
                let mut raw = Vec::new();
                let mut chunk = [0u8; 1024];
                let head_end = loop {
                    if let Some(p) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        break p + 4;
                    }
                    match s.read(&mut chunk) {
                        Ok(0) | Err(_) => break raw.len(),
                        Ok(n) => raw.extend_from_slice(&chunk[..n]),
                    }
                };
                let head = String::from_utf8_lossy(&raw[..head_end.min(raw.len())]).to_string();
                let header = |name: &str| {
                    head.lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.trim()
                                .eq_ignore_ascii_case(name)
                                .then(|| v.trim().to_string())
                        })
                        .unwrap_or_default()
                };
                let len: usize = header("content-length").parse().unwrap_or(0);
                while raw.len() < head_end + len {
                    match s.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => raw.extend_from_slice(&chunk[..n]),
                    }
                }
                let mut first = head.lines().next().unwrap_or("").split(' ');
                let req = Req {
                    method: first.next().unwrap_or("").into(),
                    path: first.next().unwrap_or("").into(),
                    soap_action: header("soapaction"),
                    body: String::from_utf8_lossy(&raw[head_end.min(raw.len())..]).into(),
                };
                let n = {
                    let mut l = log.lock().unwrap();
                    l.push(req.clone());
                    l.len() - 1
                };
                if let Some(resp) = handler(&req, n) {
                    let _ = s.write_all(&resp);
                }
            }
        });
        (port, seen)
    }

    fn limits() -> ProbeLimits {
        ProbeLimits {
            http_timeout: Duration::from_secs(2),
            ..ProbeLimits::default()
        }
    }

    fn router(port: u16) -> String {
        format!("http://127.0.0.1:{port}/desc.xml")
    }

    /// Description at `/desc.xml`, control at `/ctl`, SOAP answered by `soap`.
    fn fake_router(
        soap: impl Fn(u32) -> Option<Vec<u8>> + Send + 'static,
    ) -> (u16, Arc<Mutex<Vec<Req>>>) {
        serve(move |req, _| {
            if req.method == "GET" {
                Some(http(
                    "200 OK",
                    "",
                    description(SERVICES[1], "/ctl").as_bytes(),
                ))
            } else {
                soap(soap_index(req))
            }
        })
    }

    fn soap_index(req: &Req) -> u32 {
        let (_, rest) = req.body.split_once("<NewPortMappingIndex>").unwrap();
        rest.split('<').next().unwrap().parse().unwrap()
    }

    fn rg(gateway: Ipv4Addr, location: &str, limits: &ProbeLimits) -> UpnpOutcome {
        read_gateway(gateway, location, limits, deadline_after(limits.total))
    }

    #[test]
    fn ssdp_reply_from_another_ip_is_ignored() {
        let reply = ssdp("http://192.168.1.1:5000/desc.xml");
        assert_eq!(
            parse_ssdp_reply(GW, &reply, GW).as_deref(),
            Some("http://192.168.1.1:5000/desc.xml")
        );
        assert_eq!(
            parse_ssdp_reply(Ipv4Addr::new(192, 168, 1, 77), &reply, GW),
            None
        );
    }

    #[test]
    fn ssdp_location_pointing_elsewhere_is_ignored() {
        for loc in [
            "http://192.168.1.77:5000/desc.xml",
            "http://evil.example/desc.xml",
            "http://192.168.1.1@10.0.0.5/desc.xml",
            "https://192.168.1.1/desc.xml",
            "http://[::1]/desc.xml",
        ] {
            assert_eq!(parse_ssdp_reply(GW, &ssdp(loc), GW), None, "{loc}");
        }
        assert_eq!(parse_ssdp_reply(GW, b"NOTIFY * HTTP/1.1\r\n\r\n", GW), None);
        assert_eq!(parse_ssdp_reply(GW, &[0xff, 0xfe], GW), None);
    }

    #[test]
    fn control_url_is_found_for_ip_and_ppp_services() {
        let base = "http://192.168.1.1:5000/desc.xml";
        for svc in SERVICES {
            let d = description(svc, "/upnp/control/wan");
            assert_eq!(
                control_url(d.as_bytes(), base, GW).as_deref(),
                Some("http://192.168.1.1:5000/upnp/control/wan"),
                "{svc}"
            );
        }
        let rel = description(SERVICES[0], "ctl/wan");
        assert_eq!(
            control_url(rel.as_bytes(), "http://192.168.1.1:5000/igd/desc.xml", GW).as_deref(),
            Some("http://192.168.1.1:5000/igd/ctl/wan")
        );
        let abs = description(SERVICES[0], "http://192.168.1.1:49152/ctl");
        assert_eq!(
            control_url(abs.as_bytes(), base, GW).as_deref(),
            Some("http://192.168.1.1:49152/ctl")
        );
        let other = description("urn:schemas-upnp-org:service:Layer3Forwarding:1", "/x");
        assert_eq!(control_url(other.as_bytes(), base, GW), None);
    }

    /// A description whose root names `url_base` in `<URLBase>`.
    fn with_url_base(url_base: &str, control: &str) -> String {
        description(SERVICES[1], control).replacen(
            "<device>",
            &format!("<URLBase>{url_base}</URLBase><device>"),
            1,
        )
    }

    #[test]
    fn url_base_on_the_gateway_is_used_for_relative_control_urls() {
        let base = "http://192.168.1.1:5000/desc.xml";
        for (url_base, ctl, want) in [
            (
                "http://192.168.1.1:49152/",
                "/ctl",
                "http://192.168.1.1:49152/ctl",
            ),
            (
                "http://192.168.1.1:49152",
                "ctl",
                "http://192.168.1.1:49152/ctl",
            ),
            (
                "http://192.168.1.1:49152/igd/",
                "ctl",
                "http://192.168.1.1:49152/igd/ctl",
            ),
            // An absolute controlURL needs no base.
            (
                "http://192.168.1.1:49152/",
                "http://192.168.1.1:6000/c",
                "http://192.168.1.1:6000/c",
            ),
        ] {
            let d = with_url_base(url_base, ctl);
            assert_eq!(
                control_url(d.as_bytes(), base, GW).as_deref(),
                Some(want),
                "{url_base} {ctl}"
            );
        }
    }

    #[test]
    fn url_base_off_the_gateway_is_ignored_for_the_location() {
        let base = "http://192.168.1.1:5000/desc.xml";
        for url_base in [
            "http://10.0.0.5:49152/",
            "http://evil.example/",
            "http://192.168.1.1@10.0.0.5/",
            "https://192.168.1.1:49152/",
            "http://3232235777/",
            "",
        ] {
            let d = with_url_base(url_base, "/ctl");
            assert_eq!(
                control_url(d.as_bytes(), base, GW).as_deref(),
                Some("http://192.168.1.1:5000/ctl"),
                "{url_base}"
            );
        }
    }

    #[test]
    fn control_url_on_another_host_is_rejected() {
        let base = "http://192.168.1.1:5000/desc.xml";
        for ctl in [
            "http://10.0.0.5/ctl",
            "http://evil.example/ctl",
            "//10.0.0.5/ctl",
            "https://192.168.1.1/ctl",
            "http://192.168.1.1@10.0.0.5/ctl",
        ] {
            let d = description(SERVICES[0], ctl);
            assert_eq!(control_url(d.as_bytes(), base, GW), None, "{ctl}");
        }
    }

    #[test]
    fn a_doctype_is_rejected() {
        let d = format!(
            "<?xml version=\"1.0\"?><!DOCTYPE root [<!ENTITY x \"boom\">]>{}",
            description(SERVICES[0], "/ctl")
        );
        assert_eq!(
            control_url(d.as_bytes(), "http://192.168.1.1/d.xml", GW),
            None
        );
        let lower = d.to_lowercase();
        assert_eq!(
            control_url(lower.as_bytes(), "http://192.168.1.1/d.xml", GW),
            None
        );
        let soap = format!("<!DOCTYPE a>{}", entry(80));
        assert_eq!(parse_mapping(soap.as_bytes()), Err(MappingEnd::Malformed));
    }

    #[test]
    fn parse_mapping_reads_all_fields() {
        let m = parse_mapping(entry(8080).as_bytes()).unwrap();
        assert_eq!(
            m,
            PortMapping {
                protocol: "TCP".into(),
                external_port: 8080,
                internal_client: "192.168.1.9".into(),
                internal_port: 80,
                description: "Tom & Jerry".into(),
                enabled: true,
            }
        );
        assert_eq!(
            parse_mapping(b"<a><NewExternalPort>x</NewExternalPort></a>"),
            Err(MappingEnd::Malformed)
        );
        assert_eq!(parse_mapping(b"not xml <"), Err(MappingEnd::Malformed));
        // An undeclared entity is never expanded.
        let bad = entry(80).replace("Tom &amp; Jerry", "&boom;");
        assert_eq!(parse_mapping(bad.as_bytes()), Err(MappingEnd::Malformed));
    }

    #[test]
    fn fault_713_ends_the_list() {
        assert_eq!(
            parse_mapping(fault(713).as_bytes()),
            Err(MappingEnd::Fault(713))
        );
        assert_eq!(
            parse_mapping(fault(501).as_bytes()),
            Err(MappingEnd::Fault(501))
        );

        let (port, _) = fake_router(|n| {
            Some(match n {
                0 => http("200 OK", "", entry(80).as_bytes()),
                1 => http("200 OK", "", entry(81).as_bytes()),
                _ => http("500 Internal Server Error", "", fault(713).as_bytes()),
            })
        });
        let r = rg(LOCAL, &router(port), &limits());
        let UpnpOutcome::Found {
            mappings,
            read_failed,
        } = r
        else {
            panic!("{r:?}")
        };
        assert!(!read_failed);
        assert_eq!(
            mappings.iter().map(|m| m.external_port).collect::<Vec<_>>(),
            [80, 81]
        );
    }

    fn failed_empty() -> UpnpOutcome {
        UpnpOutcome::Found {
            mappings: vec![],
            read_failed: true,
        }
    }

    /// `(external ports, read_failed)` of a `Found` result.
    fn ports(r: UpnpOutcome) -> (Vec<u16>, bool) {
        let UpnpOutcome::Found {
            mappings,
            read_failed,
        } = r
        else {
            panic!("{r:?}")
        };
        (
            mappings.iter().map(|m| m.external_port).collect(),
            read_failed,
        )
    }

    /// Trailing whitespace keeps a truncated copy valid XML, so only the cap
    /// (not a parse error) can make these tests fail.
    fn pad(xml: &str, n: usize) -> String {
        format!("{xml}{}", " ".repeat(n))
    }

    fn chunked(body: &[u8]) -> Vec<u8> {
        let mut v =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_vec();
        for c in body.chunks(500) {
            v.extend(format!("{:x}\r\n", c.len()).as_bytes());
            v.extend(c);
            v.extend(b"\r\n");
        }
        v.extend(b"0\r\n\r\n");
        v
    }

    fn post_count(seen: &Arc<Mutex<Vec<Req>>>) -> usize {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|r| r.method == "POST")
            .count()
    }

    fn fault_500(code: u32) -> Option<Vec<u8>> {
        Some(http(
            "500 Internal Server Error",
            "",
            fault(code).as_bytes(),
        ))
    }

    fn entry_200(port: u32) -> Option<Vec<u8>> {
        Some(http("200 OK", "", entry(port as u16).as_bytes()))
    }

    #[test]
    fn an_oversized_description_is_cut_off_and_fails_cleanly() {
        let padded = pad(&description(SERVICES[1], "/ctl"), 4096);
        let (port, seen) = serve(move |req, _| {
            Some(if req.method == "GET" {
                http("200 OK", "", padded.as_bytes())
            } else {
                http("500 Internal Server Error", "", fault(713).as_bytes())
            })
        });
        let small = ProbeLimits {
            max_description: 1024,
            ..limits()
        };
        assert_eq!(rg(LOCAL, &router(port), &small), failed_empty());
        assert_eq!(post_count(&seen), 0);
        // The same description is fine when the cap allows it.
        assert_eq!(ports(rg(LOCAL, &router(port), &limits())), (vec![], false));
    }

    #[test]
    fn a_chunked_oversized_description_is_cut_off_too() {
        let padded = pad(&description(SERVICES[1], "/ctl"), 4096);
        let (port, seen) = serve(move |req, _| {
            Some(if req.method == "GET" {
                chunked(padded.as_bytes())
            } else {
                http("500 Internal Server Error", "", fault(713).as_bytes())
            })
        });
        let small = ProbeLimits {
            max_description: 1024,
            ..limits()
        };
        assert_eq!(rg(LOCAL, &router(port), &small), failed_empty());
        assert_eq!(post_count(&seen), 0);
        assert_eq!(ports(rg(LOCAL, &router(port), &limits())), (vec![], false));
    }

    #[test]
    fn an_oversized_soap_response_is_cut_off_and_fails_cleanly() {
        let padded = pad(&entry(80), 4096);
        let (port, _) = fake_router(move |i| {
            if i == 0 {
                Some(http("200 OK", "", padded.as_bytes()))
            } else {
                fault_500(713)
            }
        });
        let small = ProbeLimits {
            max_soap: 1024,
            ..limits()
        };
        assert_eq!(rg(LOCAL, &router(port), &small), failed_empty());
        assert_eq!(
            ports(rg(LOCAL, &router(port), &limits())),
            (vec![80], false)
        );
    }

    #[test]
    fn a_redirect_is_not_followed() {
        let (port, seen) = serve(|req, _| {
            Some(match req.path.as_str() {
                "/desc.xml" => http("302 Found", "Location: /real.xml\r\n", b""),
                "/real.xml" => http("200 OK", "", description(SERVICES[1], "/ctl").as_bytes()),
                _ => http("200 OK", "", entry(80).as_bytes()),
            })
        });
        assert_eq!(rg(LOCAL, &router(port), &limits()), failed_empty());
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].path, "/desc.xml");
    }

    #[test]
    fn a_fault_other_than_713_at_index_zero_is_a_failed_read() {
        for code in [606, 714, 402, 501] {
            let (port, _) = fake_router(move |_| fault_500(code));
            assert_eq!(
                rg(LOCAL, &router(port), &limits()),
                failed_empty(),
                "{code}"
            );
        }
        let (port, _) = fake_router(|_| fault_500(713));
        assert_eq!(ports(rg(LOCAL, &router(port), &limits())), (vec![], false));
    }

    #[test]
    fn fault_714_or_402_after_entries_is_a_normal_end() {
        for code in [713, 714, 402] {
            let (port, _) =
                fake_router(move |i| if i < 2 { entry_200(i) } else { fault_500(code) });
            assert_eq!(
                ports(rg(LOCAL, &router(port), &limits())),
                (vec![0, 1], false),
                "{code}"
            );
        }
    }

    #[test]
    fn any_other_fault_after_entries_is_a_failed_read_that_keeps_them() {
        for code in [501, 606, 0] {
            let (port, _) =
                fake_router(move |i| if i < 2 { entry_200(i) } else { fault_500(code) });
            assert_eq!(
                ports(rg(LOCAL, &router(port), &limits())),
                (vec![0, 1], true),
                "{code}"
            );
        }
    }

    #[test]
    fn a_dropped_connection_after_two_entries_keeps_them() {
        let (port, _) = fake_router(|i| if i < 2 { entry_200(i) } else { None });
        assert_eq!(
            ports(rg(LOCAL, &router(port), &limits())),
            (vec![0, 1], true)
        );
    }

    #[test]
    fn ssdp_replies_with_bare_lf_line_endings_are_read() {
        let reply = b"HTTP/1.1 200 OK\nLOCATION: http://192.168.1.1:5000/d.xml\nST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\n\n";
        assert_eq!(
            parse_ssdp_reply(GW, reply, GW).as_deref(),
            Some("http://192.168.1.1:5000/d.xml")
        );
    }

    #[test]
    fn ssdp_replies_may_be_http_1_0_but_must_be_200() {
        let reply = |status: &str| {
            format!("{status}\r\nLOCATION: http://192.168.1.1/d.xml\r\nST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\n\r\n")
        };
        for ok in ["HTTP/1.1 200 OK", "HTTP/1.0 200 OK", "HTTP/1.1 200"] {
            assert!(
                parse_ssdp_reply(GW, reply(ok).as_bytes(), GW).is_some(),
                "{ok}"
            );
        }
        for bad in [
            "HTTP/1.1 404 Not Found",
            "HTTP/1.1 2000 OK",
            "HTTP/2 200 OK",
            "NOTIFY * HTTP/1.1",
        ] {
            assert!(
                parse_ssdp_reply(GW, reply(bad).as_bytes(), GW).is_none(),
                "{bad}"
            );
        }
    }

    /// A deadline `ms` from now.
    fn soon(ms: u64) -> Instant {
        deadline_after(Duration::from_millis(ms))
    }

    #[test]
    fn discovery_that_cannot_bind_cannot_probe() {
        // 192.0.2.1 (TEST-NET-1) is on no interface of this PC.
        let bind = SocketAddr::from(([192, 0, 2, 1], 0));
        let to = SocketAddr::from((LOCAL, 1900));
        assert_eq!(
            discover_via(bind, &[to], LOCAL, soon(2_000)),
            Discovery::CouldNotProbe
        );
    }

    #[test]
    fn discovery_that_cannot_send_cannot_probe_and_does_not_wait() {
        // An IPv4 socket can't send to an IPv6 address: every send, to
        // every target, fails.
        let bind = SocketAddr::from((LOCAL, 0));
        let to: [SocketAddr; 2] = ["[::1]:1900".parse().unwrap(), "[::1]:1901".parse().unwrap()];
        let started = Instant::now();
        assert_eq!(
            discover_via(bind, &to, LOCAL, soon(2_000)),
            Discovery::CouldNotProbe
        );
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn discovery_with_no_reply_is_not_found() {
        // Something listens, so the search goes out, but it never answers.
        let quiet = UdpSocket::bind((LOCAL, 0)).unwrap();
        let to = quiet.local_addr().unwrap();
        let bind = SocketAddr::from((LOCAL, 0));
        assert_eq!(
            discover_via(bind, &[to], LOCAL, soon(200)),
            Discovery::NotFound
        );
        let mut buf = [0u8; 512];
        quiet
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let (n, _) = quiet.recv_from(&mut buf).unwrap();
        assert!(buf[..n].starts_with(b"M-SEARCH * HTTP/1.1\r\n"));
    }

    #[test]
    fn discovery_takes_the_gateways_reply() {
        let gateway = UdpSocket::bind((LOCAL, 0)).unwrap();
        let to = gateway.local_addr().unwrap();
        let answer = std::thread::spawn(move || {
            let mut buf = [0u8; 512];
            gateway
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let (_, from) = gateway.recv_from(&mut buf).unwrap();
            gateway
                .send_to(&ssdp("http://127.0.0.1:5000/d.xml"), from)
                .unwrap();
        });
        let bind = SocketAddr::from((LOCAL, 0));
        assert_eq!(
            discover_via(bind, &[to], LOCAL, soon(2_000)),
            Discovery::Found("http://127.0.0.1:5000/d.xml".into())
        );
        answer.join().unwrap();
    }

    #[test]
    fn discovery_also_asks_the_gateway_directly() {
        // The group copy may leave on a virtual adapter the router isn't on;
        // the unicast copy goes where the routing table sends the gateway's
        // traffic.
        assert_eq!(
            ssdp_targets(GW),
            vec![SocketAddr::from(SSDP_GROUP), SocketAddr::from((GW, 1900))]
        );
    }

    #[test]
    fn discovery_finds_a_gateway_that_only_hears_the_unicast_search() {
        // The group copy is lost: something listens but never answers.
        let lost = UdpSocket::bind((LOCAL, 0)).unwrap();
        // The gateway's SSDP port, standing in on localhost.
        let gateway = UdpSocket::bind((LOCAL, 0)).unwrap();
        let to = [lost.local_addr().unwrap(), gateway.local_addr().unwrap()];
        let answer = std::thread::spawn(move || {
            let mut buf = [0u8; 512];
            gateway
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let (n, from) = gateway.recv_from(&mut buf).unwrap();
            let search = String::from_utf8_lossy(&buf[..n]).to_string();
            gateway
                .send_to(&ssdp("http://127.0.0.1:5000/d.xml"), from)
                .unwrap();
            search
        });
        let bind = SocketAddr::from((LOCAL, 0));
        assert_eq!(
            discover_via(bind, &to, LOCAL, soon(2_000)),
            Discovery::Found("http://127.0.0.1:5000/d.xml".into())
        );
        let search = answer.join().unwrap();
        assert!(search.starts_with("M-SEARCH * HTTP/1.1\r\n"), "{search}");
        assert!(search.contains("ssdp:discover"), "{search}");
        assert!(search.contains("InternetGatewayDevice"), "{search}");
    }

    #[test]
    fn a_reply_longer_than_2048_bytes_is_read() {
        let gateway = UdpSocket::bind((LOCAL, 0)).unwrap();
        let to = gateway.local_addr().unwrap();
        // A long header before LOCATION, so no truncated copy could pass.
        let reply = format!(
            "HTTP/1.1 200 OK\r\nSERVER: {}\r\nLOCATION: http://127.0.0.1:5000/d.xml\r\n\
             ST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\n\r\n",
            "x".repeat(3000)
        );
        assert!(reply.len() > 2048);
        let answer = std::thread::spawn(move || {
            let mut buf = [0u8; 512];
            gateway
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let (_, from) = gateway.recv_from(&mut buf).unwrap();
            gateway.send_to(reply.as_bytes(), from).unwrap();
        });
        let bind = SocketAddr::from((LOCAL, 0));
        assert_eq!(
            discover_via(bind, &[to], LOCAL, soon(1_000)),
            Discovery::Found("http://127.0.0.1:5000/d.xml".into())
        );
        answer.join().unwrap();
    }

    #[test]
    fn one_failed_send_still_searches() {
        // An IPv4 socket can't send to IPv6: that copy fails, the other goes.
        let quiet = UdpSocket::bind((LOCAL, 0)).unwrap();
        let to = ["[::1]:1900".parse().unwrap(), quiet.local_addr().unwrap()];
        let bind = SocketAddr::from((LOCAL, 0));
        assert_eq!(
            discover_via(bind, &to, LOCAL, soon(200)),
            Discovery::NotFound
        );
    }

    #[test]
    fn a_probe_that_could_not_run_makes_no_claim() {
        let l = limits();
        let at = soon(1_000);
        assert_eq!(
            probe_from(Discovery::CouldNotProbe, LOCAL, &l, at),
            UpnpOutcome::Failed
        );
        assert_eq!(
            probe_from(Discovery::NotFound, LOCAL, &l, at),
            UpnpOutcome::NotFound
        );
    }

    #[test]
    fn ssdp_replies_must_name_an_internet_gateway_device() {
        let head = "HTTP/1.1 200 OK\r\nLOCATION: http://192.168.1.1/d.xml\r\n";
        let accept =
            |extra: &str| parse_ssdp_reply(GW, format!("{head}{extra}\r\n").as_bytes(), GW);
        let igd = "urn:schemas-upnp-org:device:InternetGatewayDevice:2";
        assert!(accept(&format!("ST: {igd}\r\n")).is_some());
        assert!(accept(&format!("st: {igd}\r\n")).is_some());
        assert!(accept(&format!("usn: uuid:abc::{igd}\r\n")).is_some());
        assert!(accept("ST: upnp:rootdevice\r\nUSN: uuid:abc::upnp:rootdevice\r\n").is_none());
        assert!(accept("ST: urn:schemas-upnp-org:device:MediaServer:1\r\n").is_none());
        assert!(accept("").is_none());
    }

    #[test]
    fn a_type_and_a_url_are_never_paired_across_services() {
        let base = "http://192.168.1.1/d.xml";
        let doc = |a: &str, b: &str| format!("<root><serviceList>{a}{b}</serviceList></root>");
        let ip = format!(
            "<service><serviceType>{}</serviceType></service>",
            SERVICES[1]
        );
        let other = "<service><serviceType>urn:x:service:Other:1</serviceType>\
                     <controlURL>/other</controlURL></service>";
        assert_eq!(control_url(doc(&ip, other).as_bytes(), base, GW), None);
        let url_only = "<service><controlURL>/lonely</controlURL></service>";
        let ip_no_url = format!(
            "<service><serviceType>{}</serviceType></service>",
            SERVICES[1]
        );
        assert_eq!(
            control_url(doc(url_only, &ip_no_url).as_bytes(), base, GW),
            None
        );
    }

    #[test]
    fn host_tricks_are_not_accepted_as_the_gateway() {
        for url in [
            "http://3232235777/",
            "http://0300.0250.1.1/",
            "http://0xC0.0xA8.1.1/",
            "http://192.168.1.1./",
            "http://%31%39%32.168.1.1/",
        ] {
            assert_eq!(http_host(url), None, "{url}");
            assert_eq!(parse_ssdp_reply(GW, &ssdp(url), GW), None, "{url}");
        }
        assert_eq!(http_host("HTTP://192.168.1.1/"), Some(GW));
    }

    #[test]
    fn the_module_has_no_way_to_send_other_actions() {
        let src = include_str!("upnp.rs");
        let prod = src.split("mod tests").next().unwrap();
        for banned in [
            "AddPortMapping",
            "DeletePortMapping",
            "ForceTermination",
            "SetConnectionType",
            "RequestConnection",
            "GetExternalIPAddress",
        ] {
            assert!(!prod.contains(banned), "{banned}");
        }
        assert!(prod.contains(".proxy(None)"));
        assert!(agent(Duration::from_secs(1)).config().proxy().is_none());
    }

    #[test]
    fn mappings_stop_at_the_cap() {
        let (port, seen) = fake_router(|n| Some(http("200 OK", "", entry(n as u16).as_bytes())));
        let capped = ProbeLimits {
            max_mappings: 5,
            ..limits()
        };
        let r = rg(LOCAL, &router(port), &capped);
        let UpnpOutcome::Found {
            mappings,
            read_failed,
        } = r
        else {
            panic!("{r:?}")
        };
        assert_eq!(mappings.len(), 5);
        assert!(!read_failed);
        let posts = seen
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.method == "POST")
            .count();
        assert_eq!(posts, 5);
        assert_eq!(ProbeLimits::default().max_mappings, 128);
    }

    #[test]
    fn only_get_generic_port_mapping_entry_is_ever_sent() {
        assert_eq!(ACTION, "GetGenericPortMappingEntry");
        let (port, seen) = fake_router(|n| {
            Some(if n < 2 {
                http("200 OK", "", entry(n as u16).as_bytes())
            } else {
                http("500 Internal Server Error", "", fault(713).as_bytes())
            })
        });
        rg(LOCAL, &router(port), &limits());
        let seen = seen.lock().unwrap();
        let posts: Vec<_> = seen.iter().filter(|r| r.method == "POST").collect();
        assert_eq!(posts.len(), 3);
        for r in &seen[..] {
            assert!(r.method == "GET" || r.method == "POST", "{r:?}");
        }
        for r in posts {
            assert_eq!(r.path, "/ctl");
            assert_eq!(
                r.soap_action,
                format!("\"{}#GetGenericPortMappingEntry\"", SERVICES[1])
            );
            assert!(r.body.contains("<u:GetGenericPortMappingEntry "));
            for banned in ["Delete", "Add", "ForceTermination", "GetExternalIPAddress"] {
                assert!(!r.body.contains(banned), "{banned}");
            }
        }
    }

    #[test]
    fn a_read_failure_after_discovery_is_found_with_read_failed() {
        // The description works; the control endpoint drops the connection.
        let (port, _) = fake_router(|_| None);
        assert_eq!(
            rg(LOCAL, &router(port), &limits()),
            UpnpOutcome::Found {
                mappings: vec![],
                read_failed: true
            }
        );
        // A location on another host is refused before any request.
        assert_eq!(
            rg(GW, &router(port), &limits()),
            UpnpOutcome::Found {
                mappings: vec![],
                read_failed: true
            }
        );
    }

    #[test]
    fn a_slow_router_trips_the_total_deadline() {
        let (port, seen) = fake_router(|i| {
            std::thread::sleep(Duration::from_millis(120));
            entry_200(i)
        });
        let tight = ProbeLimits {
            total: Duration::from_millis(300),
            max_mappings: 20,
            ..limits()
        };
        let (found, failed) = ports(rg(LOCAL, &router(port), &tight));
        assert!(failed);
        assert!(!found.is_empty() && found.len() < 20, "{found:?}");
        assert!(post_count(&seen) < 20);
    }

    #[test]
    fn a_body_that_drips_in_is_cut_off_by_the_http_timeout() {
        // Headers at once, then one byte every 100 ms, so the body takes 10 s.
        // No single read waits long: only the request's overall timeout
        // (ureq's global one) can end it sooner.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let Ok((mut s, _)) = listener.accept() else {
                return;
            };
            let mut head = [0u8; 1024];
            let _ = s.read(&mut head);
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n");
            while s.write_all(b" ").and_then(|()| s.flush()).is_ok() {
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        let short = ProbeLimits {
            http_timeout: Duration::from_millis(500),
            ..limits()
        };
        let started = Instant::now();
        assert_eq!(rg(LOCAL, &router(port), &short), failed_empty());
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn default_limits_match_the_constraints() {
        let l = ProbeLimits::default();
        assert_eq!(l.ssdp_wait, Duration::from_secs(3));
        assert_eq!(l.http_timeout, Duration::from_secs(3));
        assert_eq!(l.max_description, 64 * 1024);
        assert_eq!(l.max_soap, 16 * 1024);
        assert_eq!(l.total, Duration::from_secs(15));
    }
}
