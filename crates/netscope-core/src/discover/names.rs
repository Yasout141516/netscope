//! Reverse DNS through the router, plus the shared UDP request helper.

use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use hickory_proto::op::{Message, MessageType, OpCode, Query, ResponseCode};
use hickory_proto::rr::{Name, RData, RecordType};

use super::{mdns, netbios, MdnsHost, NameSource};

const DNS_PORT: u16 = 53;
const NETBIOS_PORT: u16 = 137;

/// A PTR query for `d.c.b.a.in-addr.arpa.` with RD set.
pub fn build_ptr_query(id: u16, ip: Ipv4Addr) -> Vec<u8> {
    let [a, b, c, d] = ip.octets();
    let qname = Name::from_ascii(format!("{d}.{c}.{b}.{a}.in-addr.arpa."))
        .expect("an in-addr.arpa name parses");
    let mut msg = Message::new(id, MessageType::Query, OpCode::Query);
    msg.metadata.recursion_desired = true;
    msg.add_query(Query::query(qname, RecordType::PTR));
    msg.to_vec().expect("DNS query serialises")
}

/// The first label of the first PTR answer. `None` on an id mismatch, an error
/// RCODE, no answer, or a name that only spells out the address.
pub fn parse_ptr_response(id: u16, bytes: &[u8]) -> Option<String> {
    let msg = Message::from_vec(bytes).ok()?;
    if msg.metadata.id != id || msg.metadata.response_code != ResponseCode::NoError {
        return None;
    }
    let asked = asked_ip(&msg)?;
    let target = msg.answers.iter().find_map(|r| match &r.data {
        RData::PTR(ptr) => Some(ptr.0.clone()),
        _ => None,
    })?;
    if spells_ip(&target.to_ascii(), asked) {
        return None;
    }
    let label = target.iter().next()?;
    let label = String::from_utf8_lossy(label).into_owned();
    (!label.is_empty()).then_some(label)
}

/// The address a reverse query was about, read from its echoed question.
fn asked_ip(msg: &Message) -> Option<Ipv4Addr> {
    let q = msg.queries.first()?;
    let mut octets = [0u8; 4];
    let mut labels = q.name().iter();
    for slot in octets.iter_mut().rev() {
        *slot = std::str::from_utf8(labels.next()?).ok()?.parse().ok()?;
    }
    Some(Ipv4Addr::from(octets))
}

/// True when the name holds all four octets of `ip` as consecutive numbers.
fn spells_ip(name: &str, ip: Ipv4Addr) -> bool {
    let nums: Vec<u32> = name
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse().ok())
        .collect();
    let want = ip.octets().map(u32::from);
    nums.windows(4).any(|w| w == want)
}

/// One datagram out, the first matching datagram back, within `timeout`.
/// The socket is connected, so only the peer's own replies are delivered.
fn udp_exchange(
    peer: SocketAddr,
    request: &[u8],
    timeout: Duration,
    accept: impl Fn(&[u8]) -> bool,
) -> Option<Vec<u8>> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect(peer).ok()?;
    sock.send(request).ok()?;
    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 1500];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        sock.set_read_timeout(Some(left)).ok()?;
        match sock.recv(&mut buf) {
            Ok(n) if accept(&buf[..n]) => return Some(buf[..n].to_vec()),
            Ok(_) => {}
            // A connected UDP socket reports an ICMP refusal as a reset.
            Err(e) if e.kind() == ErrorKind::ConnectionReset => return None,
            Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                return None
            }
            Err(_) => return None,
        }
    }
}

/// A transaction id that differs between calls and sockets.
fn fresh_id() -> u16 {
    use std::sync::atomic::{AtomicU16, Ordering};
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    (nanos as u16) ^ NEXT.fetch_add(0x9E37, Ordering::Relaxed)
}

/// The real name sources. Each call opens its own socket, so it is safe to call
/// from several threads at once.
pub struct NetNames;

impl NameSource for NetNames {
    fn reverse_dns(&self, router: Ipv4Addr, ip: Ipv4Addr, timeout: Duration) -> Option<String> {
        let id = fresh_id();
        let reply = udp_exchange(
            SocketAddr::from((router, DNS_PORT)),
            &build_ptr_query(id, ip),
            timeout,
            |b| Message::from_vec(b).is_ok_and(|m| m.metadata.id == id),
        )?;
        parse_ptr_response(id, &reply)
    }

    fn netbios(&self, ip: Ipv4Addr, timeout: Duration) -> Option<String> {
        let reply = udp_exchange(
            SocketAddr::from((ip, NETBIOS_PORT)),
            &netbios::build_nbstat_query(fresh_id()),
            timeout,
            |b| netbios::parse_nbstat_response(b).is_some(),
        )?;
        netbios::parse_nbstat_response(&reply)
    }

    fn mdns_browse(&self, iface: Ipv4Addr, window: Duration) -> Vec<MdnsHost> {
        mdns::browse(iface, window)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hickory_proto::rr::rdata::PTR;
    use hickory_proto::rr::Record;

    const IP: Ipv4Addr = Ipv4Addr::new(192, 168, 0, 156);

    fn reply(id: u16, ptr: Option<&str>, rcode: ResponseCode) -> Vec<u8> {
        let q = Message::from_vec(&build_ptr_query(id, IP)).unwrap();
        let mut resp = Message::response(id, OpCode::Query);
        resp.metadata.response_code = rcode;
        for query in q.queries {
            resp.add_query(query);
        }
        if let Some(p) = ptr {
            let name = resp.queries[0].name().clone();
            let rdata = RData::PTR(PTR(Name::from_ascii(p).unwrap()));
            resp.add_answer(Record::from_rdata(name, 60, rdata));
        }
        resp.to_vec().unwrap()
    }

    #[test]
    fn ptr_query_asks_for_the_reversed_address() {
        let msg = Message::from_vec(&build_ptr_query(7, IP)).unwrap();
        assert_eq!(msg.metadata.id, 7);
        assert!(msg.metadata.recursion_desired);
        assert_eq!(msg.queries.len(), 1);
        assert_eq!(
            msg.queries[0].name().to_ascii(),
            "156.0.168.192.in-addr.arpa."
        );
        assert_eq!(msg.queries[0].query_type(), RecordType::PTR);
    }

    #[test]
    fn ptr_answer_gives_the_first_label() {
        let r = reply(9, Some("Living-Room-TV.lan."), ResponseCode::NoError);
        assert_eq!(parse_ptr_response(9, &r).as_deref(), Some("Living-Room-TV"));
    }

    #[test]
    fn ptr_answer_that_only_spells_the_ip_is_ignored() {
        for name in [
            "192-168-0-156.lan.",
            "ip-192-168-0-156.example.",
            "host.192.168.0.156.lan.",
        ] {
            let r = reply(9, Some(name), ResponseCode::NoError);
            assert_eq!(parse_ptr_response(9, &r), None, "{name}");
        }
        // A name with only some octets is a real name.
        let r = reply(9, Some("pc-192-168.lan."), ResponseCode::NoError);
        assert_eq!(parse_ptr_response(9, &r).as_deref(), Some("pc-192-168"));
    }

    #[test]
    fn ptr_nxdomain_or_wrong_id_is_none() {
        let nx = reply(9, None, ResponseCode::NXDomain);
        assert_eq!(parse_ptr_response(9, &nx), None);
        let ok = reply(9, Some("tv.lan."), ResponseCode::NoError);
        assert_eq!(parse_ptr_response(10, &ok), None);
        let empty = reply(9, None, ResponseCode::NoError);
        assert_eq!(parse_ptr_response(9, &empty), None);
        assert_eq!(parse_ptr_response(9, &[1, 2, 3]), None);
    }

    #[test]
    fn reverse_dns_over_loopback_returns_the_label() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let t = std::thread::spawn(move || {
            let mut buf = [0u8; 512];
            let (n, from) = server.recv_from(&mut buf).unwrap();
            let q = Message::from_vec(&buf[..n]).unwrap();
            let r = reply(q.metadata.id, Some("Printer.lan."), ResponseCode::NoError);
            server.send_to(&r, from).unwrap();
        });
        let id = fresh_id();
        let got = udp_exchange(
            SocketAddr::from(([127, 0, 0, 1], port)),
            &build_ptr_query(id, IP),
            Duration::from_secs(2),
            |b| Message::from_vec(b).is_ok_and(|m| m.metadata.id == id),
        )
        .and_then(|b| parse_ptr_response(id, &b));
        t.join().unwrap();
        // The helper matched on the client's id; the server echoes it back.
        assert_eq!(got.as_deref(), Some("Printer"));
    }

    #[cfg(all(feature = "live", windows))]
    #[test]
    fn live_name_sources_return_within_their_timeouts() {
        let iface = crate::net::iface::current_iface().unwrap();
        let router = iface.gateway.unwrap();
        let own = iface.ipv4;
        let slack = Duration::from_secs(1);

        let t = Instant::now();
        let _ = NetNames.reverse_dns(router, router, Duration::from_secs(2));
        assert!(t.elapsed() < Duration::from_secs(2) + slack);

        let t = Instant::now();
        let _ = NetNames.netbios(own, Duration::from_secs(2));
        assert!(t.elapsed() < Duration::from_secs(2) + slack);

        let t = Instant::now();
        let _ = NetNames.mdns_browse(own, Duration::from_secs(5));
        assert!(t.elapsed() < Duration::from_secs(5) + slack);
    }
}
