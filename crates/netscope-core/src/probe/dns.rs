//! DNS wire format helpers: build an A query, classify a response.

use std::fmt;

use hickory_proto::op::{Message, MessageType, OpCode, Query, ResponseCode};
use hickory_proto::rr::{Name, RecordType};

pub const DNS_NAMES: [&str; 20] = [
    "google.com",
    "youtube.com",
    "facebook.com",
    "wikipedia.org",
    "amazon.com",
    "microsoft.com",
    "apple.com",
    "cloudflare.com",
    "github.com",
    "netflix.com",
    "whatsapp.com",
    "instagram.com",
    "linkedin.com",
    "bing.com",
    "yahoo.com",
    "x.com",
    "reddit.com",
    "office.com",
    "live.com",
    "zoom.us",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DnsParseError {
    IdMismatch,
    Malformed(String),
}

impl fmt::Display for DnsParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DnsParseError::IdMismatch => write!(f, "DNS response id mismatch"),
            DnsParseError::Malformed(e) => write!(f, "malformed DNS response: {e}"),
        }
    }
}

impl std::error::Error for DnsParseError {}

/// A one-question query with RD set.
pub(crate) fn build_dns_query(id: u16, name: Name, rtype: RecordType) -> Vec<u8> {
    let mut msg = Message::new(id, MessageType::Query, OpCode::Query);
    msg.metadata.recursion_desired = true;
    msg.add_query(Query::query(name, rtype));
    msg.to_vec().expect("DNS query serialises")
}

/// Build an A query with RD set. An unparseable name falls back to the root name.
pub fn build_query(id: u16, name: &str) -> Vec<u8> {
    let parsed = Name::from_ascii(name);
    debug_assert!(parsed.is_ok(), "unparseable DNS name: {name:?}");
    build_dns_query(id, parsed.unwrap_or_else(|_| Name::root()), RecordType::A)
}

/// `Ok(true)` for NOERROR with at least one answer, `Ok(false)` for any other
/// well-formed response, `Err` on id mismatch or malformed bytes.
pub fn parse_response(id: u16, bytes: &[u8]) -> Result<bool, DnsParseError> {
    let msg = Message::from_vec(bytes).map_err(|e| DnsParseError::Malformed(e.to_string()))?;
    if msg.metadata.id != id {
        return Err(DnsParseError::IdMismatch);
    }
    Ok(msg.metadata.response_code == ResponseCode::NoError && !msg.answers.is_empty())
}

#[cfg(test)]
mod test_support {
    use super::*;
    use hickory_proto::rr::rdata::A;
    use hickory_proto::rr::{RData, Record};

    fn response_to(query: &[u8]) -> Message {
        let q = Message::from_vec(query).expect("valid query");
        let mut resp = Message::response(q.metadata.id, OpCode::Query);
        resp.metadata.recursion_desired = true;
        resp.metadata.recursion_available = true;
        for query in q.queries {
            resp.add_query(query);
        }
        resp
    }

    /// NOERROR reply carrying one A record.
    pub fn answer_for(query: &[u8], ip: [u8; 4]) -> Vec<u8> {
        let mut resp = response_to(query);
        let name = resp.queries[0].name().clone();
        let rdata = RData::A(A::new(ip[0], ip[1], ip[2], ip[3]));
        resp.add_answer(Record::from_rdata(name, 60, rdata));
        resp.to_vec().unwrap()
    }

    /// Empty reply with the given RCODE.
    pub fn rcode_for(query: &[u8], rcode: u8) -> Vec<u8> {
        let mut resp = response_to(query);
        resp.metadata.response_code = ResponseCode::from_low(rcode);
        resp.to_vec().unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_round_trips_through_parser_as_noerror_with_answer() {
        let q = build_query(0xBEEF, "example.com");
        let resp = test_support::answer_for(&q, [93, 184, 216, 34]);
        assert!(parse_response(0xBEEF, &resp).unwrap());
        assert!(parse_response(0x0001, &resp).is_err());
    }

    #[test]
    fn nxdomain_is_false() {
        let q = build_query(7, "nope.invalid");
        let resp = test_support::rcode_for(&q, 3);
        assert!(!parse_response(7, &resp).unwrap());
    }

    #[test]
    fn malformed_bytes_are_an_error() {
        assert!(parse_response(1, &[1, 2, 3]).is_err());
    }

    #[test]
    fn every_dns_name_builds_a_parseable_query() {
        for name in DNS_NAMES {
            let q = build_query(42, name);
            let resp = test_support::answer_for(&q, [1, 2, 3, 4]);
            assert_eq!(parse_response(42, &resp), Ok(true), "{name}");
        }
    }
}
