//! NetBIOS node status (NBSTAT, RFC 1002) over UDP 137.

/// A wildcard node status request: name `*`, type NBSTAT, class IN.
pub fn build_nbstat_query(id: u16) -> [u8; 50] {
    let mut q = [0u8; 50];
    q[0..2].copy_from_slice(&id.to_be_bytes());
    q[4..6].copy_from_slice(&1u16.to_be_bytes()); // qdcount
    q[12] = 0x20;
    q[13] = b'C';
    q[14] = b'K';
    q[15..45].fill(b'A');
    // q[45] is the root label (0x00).
    q[46..48].copy_from_slice(&0x0021u16.to_be_bytes());
    q[48..50].copy_from_slice(&0x0001u16.to_be_bytes());
    q
}

fn be16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*b.get(at)?, *b.get(at + 1)?]))
}

/// Offset just past a (possibly compressed) name starting at `at`.
fn skip_name(b: &[u8], mut at: usize) -> Option<usize> {
    loop {
        let len = *b.get(at)?;
        match len {
            0 => return Some(at + 1),
            l if l & 0xC0 == 0xC0 => return Some(at + 2),
            l => at += 1 + usize::from(l),
        }
    }
}

/// The first name with suffix 0x00 whose group bit is clear: the machine name.
pub fn parse_nbstat_response(bytes: &[u8]) -> Option<String> {
    let flags = be16(bytes, 2)?;
    if flags & 0x8000 == 0 || flags & 0x000F != 0 {
        return None; // not a response, or an error RCODE
    }
    let mut at = 12;
    for _ in 0..be16(bytes, 4)? {
        at = skip_name(bytes, at)? + 4;
    }
    if be16(bytes, 6)? == 0 {
        return None;
    }
    at = skip_name(bytes, at)?;
    if be16(bytes, at)? != 0x0021 {
        return None;
    }
    at += 10; // type, class, ttl, rdlength
    let count = usize::from(*bytes.get(at)?);
    at += 1;
    let table = bytes.get(at..at + count * 18)?;
    table.as_chunks::<18>().0.iter().find_map(|e| {
        let group = be16(e, 16)? & 0x8000 != 0;
        if e[15] != 0x00 || group {
            return None;
        }
        let name = String::from_utf8_lossy(&e[..15]);
        let name = name.trim_end_matches([' ', '\0']);
        (!name.is_empty()).then(|| name.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, suffix: u8, flags: u16) -> Vec<u8> {
        let mut e = format!("{name:<15}").into_bytes();
        e.push(suffix);
        e.extend(flags.to_be_bytes());
        e
    }

    fn reply(entries: &[Vec<u8>]) -> Vec<u8> {
        let mut r = vec![0x12, 0x34, 0x84, 0x00, 0, 0, 0, 1, 0, 0, 0, 0];
        r.extend(&build_nbstat_query(0)[12..46]); // owner name
        r.extend([0, 0x21, 0, 1, 0, 0, 0, 0]); // type, class, ttl
        let rdlen = 1 + entries.len() * 18 + 46;
        r.extend((rdlen as u16).to_be_bytes());
        r.push(entries.len() as u8);
        for e in entries {
            r.extend(e);
        }
        r.extend([0u8; 46]); // statistics
        r
    }

    #[test]
    fn nbstat_query_matches_the_rfc_1002_layout() {
        let q = build_nbstat_query(0xABCD);
        assert_eq!(q.len(), 50);
        assert_eq!(&q[0..2], &[0xAB, 0xCD]);
        assert_eq!(&q[4..6], &[0, 1]);
        let mut name = vec![0x20, b'C', b'K'];
        name.extend([b'A'; 30]);
        name.push(0x00);
        assert_eq!(&q[12..46], name.as_slice());
        assert_eq!(&q[46..48], &[0x00, 0x21]);
        assert_eq!(&q[48..50], &[0x00, 0x01]);
    }

    #[test]
    fn nbstat_reply_gives_the_unique_workstation_name() {
        let r = reply(&[
            entry("WORKGROUP", 0x00, 0x8400),
            entry("DESKTOP-7Q2", 0x00, 0x0400),
            entry("DESKTOP-7Q2", 0x20, 0x0400),
        ]);
        assert_eq!(parse_nbstat_response(&r).as_deref(), Some("DESKTOP-7Q2"));
    }

    #[test]
    fn nbstat_reply_with_only_groups_is_none() {
        let r = reply(&[entry("WORKGROUP", 0x00, 0x8400)]);
        assert_eq!(parse_nbstat_response(&r), None);
    }

    #[test]
    fn truncated_nbstat_reply_is_none() {
        let r = reply(&[entry("DESKTOP-7Q2", 0x00, 0x0400)]);
        for cut in [0, 3, 12, 40, 60, 70] {
            assert_eq!(parse_nbstat_response(&r[..cut]), None, "cut {cut}");
        }
    }
}
