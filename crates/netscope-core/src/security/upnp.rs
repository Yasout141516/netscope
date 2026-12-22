//! Read-only UPnP client for the router's port-mapping list.
//!
//! Everything the router sends (SSDP replies, XML, SOAP) is untrusted input:
//! replies and URLs are accepted only from the gateway's own address, nothing
//! follows redirects, every read is size-capped, and no DTD is ever processed.
//! The client can send exactly one SOAP action, `GetGenericPortMappingEntry`.

use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::Event;
use quick_xml::reader::Reader;

use super::{PortMapping, UpnpResult};

/// The only SOAP action this module may ever send.
const ACTIONS: [&str; 1] = ["GetGenericPortMappingEntry"];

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

/// Bounds for one probe.
#[derive(Debug, Clone)]
pub struct ProbeLimits {
    pub ssdp_wait: Duration,
    pub http_timeout: Duration,
    pub max_description: usize,
    pub max_soap: usize,
    pub max_mappings: u32,
}

impl Default for ProbeLimits {
    fn default() -> Self {
        Self {
            ssdp_wait: Duration::from_secs(3),
            http_timeout: Duration::from_secs(3),
            max_description: 64 * 1024,
            max_soap: 16 * 1024,
            max_mappings: 128,
        }
    }
}

/// Why the mapping list ended before the cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MappingEnd {
    /// Fault 713 (`SpecifiedArrayIndexInvalid`): the normal end of the list.
    Finished,
    /// Any other SOAP fault: also treated as the end of the list.
    Fault,
    /// The response was not a usable mapping entry.
    Malformed,
}

/// Look for a UPnP gateway at `gateway` and read its port mappings.
/// Blocking: call from `spawn_blocking`.
pub fn probe(gateway: Ipv4Addr, limits: &ProbeLimits) -> UpnpResult {
    match discover(gateway, limits.ssdp_wait) {
        Some(location) => read_gateway(gateway, &location, limits),
        None => UpnpResult::NotFound,
    }
}

// ---------------------------------------------------------------- SSDP

fn discover(gateway: Ipv4Addr, wait: Duration) -> Option<String> {
    let socket = UdpSocket::bind(("0.0.0.0", 0)).ok()?;
    for st in SSDP_TARGETS {
        let msg = format!(
            "M-SEARCH * HTTP/1.1\r\nHOST: {}:{}\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: {st}\r\n\r\n",
            SSDP_GROUP.0, SSDP_GROUP.1
        );
        let _ = socket.send_to(msg.as_bytes(), SSDP_GROUP);
    }
    let deadline = Instant::now() + wait;
    let mut buf = [0u8; 2048];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        socket.set_read_timeout(Some(left)).ok()?;
        match socket.recv_from(&mut buf) {
            Ok((n, SocketAddr::V4(from))) => {
                if let Some(loc) = parse_ssdp_reply(*from.ip(), &buf[..n], gateway) {
                    return Some(loc);
                }
            }
            Ok(_) => {}
            Err(_) => return None,
        }
    }
}

/// The `LOCATION` of an SSDP reply, accepted only when the sender and the
/// URL host are both the gateway.
pub(crate) fn parse_ssdp_reply(from: Ipv4Addr, bytes: &[u8], gateway: Ipv4Addr) -> Option<String> {
    if from != gateway {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let mut lines = text.split("\r\n");
    if !lines.next()?.starts_with("HTTP/1.1 200") {
        return None;
    }
    let location = lines.find_map(|l| {
        let (name, value) = l.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case("location")
            .then(|| value.trim())
    })?;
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

/// The leaf elements of a token stream as `(name, trimmed text)`, in order.
fn leaves(toks: &[Tok]) -> Vec<(&str, String)> {
    let mut out = Vec::new();
    let mut open: Option<(&str, String)> = None;
    for t in toks {
        match t {
            Tok::Open(n) => open = Some((n, String::new())),
            Tok::Text(s) => {
                if let Some((_, buf)) = open.as_mut() {
                    buf.push_str(s);
                }
            }
            Tok::Close => {
                if let Some((n, buf)) = open.take() {
                    out.push((n, buf.trim().to_string()));
                }
            }
        }
    }
    out
}

/// The control endpoint: URL plus the allowlisted service type it speaks.
struct Control {
    url: String,
    service: &'static str,
}

fn find_control(description: &[u8], base: &str, gateway: Ipv4Addr) -> Option<Control> {
    let toks = tokens(description)?;
    let mut best: Option<(usize, Control)> = None;
    let (mut ty, mut ctl): (Option<String>, Option<String>) = (None, None);
    for (name, text) in leaves(&toks) {
        match name {
            "serviceType" => ty = Some(text),
            "controlURL" => ctl = Some(text),
            _ => {}
        }
        if let (Some(t), Some(c)) = (&ty, &ctl) {
            if let Some(rank) = SERVICES.iter().position(|s| s == t) {
                let url = resolve_url(base, c).filter(|u| http_host(u) == Some(gateway));
                if let Some(url) = url {
                    if best.as_ref().is_none_or(|(r, _)| rank < *r) {
                        best = Some((
                            rank,
                            Control {
                                url,
                                service: SERVICES[rank],
                            },
                        ));
                    }
                }
            }
            ty = None;
            ctl = None;
        }
    }
    best.map(|(_, c)| c)
}

/// The `controlURL` of the WANIPConnection (v1/v2) or WANPPPConnection
/// service, joined to `base` and accepted only when its host is the gateway.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn control_url(description: &[u8], base: &str, gateway: Ipv4Addr) -> Option<String> {
    find_control(description, base, gateway).map(|c| c.url)
}

/// Read one `GetGenericPortMappingEntry` response.
pub(crate) fn parse_mapping(soap: &[u8]) -> Result<PortMapping, MappingEnd> {
    let toks = tokens(soap).ok_or(MappingEnd::Malformed)?;
    let fields = leaves(&toks);
    let get = |name: &str| {
        fields
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, t)| t.as_str())
    };
    if toks
        .iter()
        .any(|t| matches!(t, Tok::Open(n) if n == "Fault"))
    {
        return Err(if get("errorCode") == Some("713") {
            MappingEnd::Finished
        } else {
            MappingEnd::Fault
        });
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
        .take(cap as u64 + 1)
        .read_to_end(&mut body)
        .ok()?;
    (body.len() <= cap).then_some(Fetched { status, body })
}

fn get(agent: &ureq::Agent, url: &str, cap: usize) -> Option<Fetched> {
    read_capped(agent.get(url).call().ok()?, cap)
}

fn soap_envelope(service: &str, index: u32) -> String {
    let action = ACTIONS[0];
    format!(
        "<?xml version=\"1.0\"?>\r\n\
         <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
         s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\">\
         <s:Body><u:{action} xmlns:u=\"{service}\">\
         <NewPortMappingIndex>{index}</NewPortMappingIndex>\
         </u:{action}></s:Body></s:Envelope>"
    )
}

fn post_action(agent: &ureq::Agent, ctl: &Control, index: u32, cap: usize) -> Option<Fetched> {
    let resp = agent
        .post(&ctl.url)
        .header("Content-Type", "text/xml; charset=\"utf-8\"")
        .header("SOAPAction", format!("\"{}#{}\"", ctl.service, ACTIONS[0]))
        .send(soap_envelope(ctl.service, index))
        .ok()?;
    read_capped(resp, cap)
}

/// Describe the gateway at `location`, then read its mappings.
fn read_gateway(gateway: Ipv4Addr, location: &str, limits: &ProbeLimits) -> UpnpResult {
    let failed = |mappings| UpnpResult::Found {
        mappings,
        read_failed: true,
    };
    if http_host(location) != Some(gateway) {
        return failed(Vec::new());
    }
    let agent = agent(limits.http_timeout);
    let ctl = get(&agent, location, limits.max_description)
        .filter(|r| r.status == 200)
        .and_then(|r| find_control(&r.body, location, gateway));
    let Some(ctl) = ctl else {
        return failed(Vec::new());
    };

    let mut mappings = Vec::new();
    for index in 0..limits.max_mappings {
        let Some(resp) = post_action(&agent, &ctl, index, limits.max_soap) else {
            return failed(mappings);
        };
        // A SOAP fault arrives as HTTP 500 with a body; anything else is a failure.
        if resp.status != 200 && resp.status != 500 {
            return failed(mappings);
        }
        match parse_mapping(&resp.body) {
            Ok(m) => mappings.push(m),
            Err(MappingEnd::Finished | MappingEnd::Fault) => break,
            Err(MappingEnd::Malformed) => return failed(mappings),
        }
    }
    UpnpResult::Found {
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
        soap: impl Fn(usize) -> Option<Vec<u8>> + Send + 'static,
    ) -> (u16, Arc<Mutex<Vec<Req>>>) {
        serve(move |req, n| {
            if req.method == "GET" {
                Some(http(
                    "200 OK",
                    "",
                    description(SERVICES[1], "/ctl").as_bytes(),
                ))
            } else {
                soap(n)
            }
        })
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
            Err(MappingEnd::Finished)
        );
        assert_eq!(parse_mapping(fault(501).as_bytes()), Err(MappingEnd::Fault));

        let (port, _) = fake_router(|n| {
            Some(match n {
                1 => http("200 OK", "", entry(80).as_bytes()),
                2 => http("200 OK", "", entry(81).as_bytes()),
                _ => http("500 Internal Server Error", "", fault(713).as_bytes()),
            })
        });
        let r = read_gateway(LOCAL, &router(port), &limits());
        let UpnpResult::Found {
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

    #[test]
    fn an_oversized_description_is_cut_off_and_fails_cleanly() {
        let (port, seen) = serve(|_, _| Some(http("200 OK", "", &vec![b'a'; 200 * 1024])));
        let small = ProbeLimits {
            max_description: 1024,
            ..limits()
        };
        assert_eq!(
            read_gateway(LOCAL, &router(port), &small),
            UpnpResult::Found {
                mappings: vec![],
                read_failed: true
            }
        );
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_redirect_is_not_followed() {
        let (port, seen) = serve(|_, n| {
            let to = "Location: http://127.0.0.1:1/elsewhere\r\n";
            // If a redirect were followed it would hit this server again or fail;
            // either way more than one request or a success would show it.
            let _ = n;
            Some(http("302 Found", to, b""))
        });
        assert_eq!(
            read_gateway(LOCAL, &router(port), &limits()),
            UpnpResult::Found {
                mappings: vec![],
                read_failed: true
            }
        );
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn mappings_stop_at_the_cap() {
        let (port, seen) = fake_router(|n| Some(http("200 OK", "", entry(n as u16).as_bytes())));
        let capped = ProbeLimits {
            max_mappings: 5,
            ..limits()
        };
        let r = read_gateway(LOCAL, &router(port), &capped);
        let UpnpResult::Found {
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
        assert_eq!(ACTIONS, ["GetGenericPortMappingEntry"]);
        let (port, seen) = fake_router(|n| {
            Some(if n < 3 {
                http("200 OK", "", entry(n as u16).as_bytes())
            } else {
                http("500 Internal Server Error", "", fault(713).as_bytes())
            })
        });
        read_gateway(LOCAL, &router(port), &limits());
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
            read_gateway(LOCAL, &router(port), &limits()),
            UpnpResult::Found {
                mappings: vec![],
                read_failed: true
            }
        );
        // A location on another host is refused before any request.
        assert_eq!(
            read_gateway(GW, &router(port), &limits()),
            UpnpResult::Found {
                mappings: vec![],
                read_failed: true
            }
        );
    }

    #[test]
    fn default_limits_match_the_constraints() {
        let l = ProbeLimits::default();
        assert_eq!(l.ssdp_wait, Duration::from_secs(3));
        assert_eq!(l.http_timeout, Duration::from_secs(3));
        assert_eq!(l.max_description, 64 * 1024);
        assert_eq!(l.max_soap, 16 * 1024);
    }
}
