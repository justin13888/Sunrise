//! Which address a request came from, behind `[server] trusted_proxy_hops`
//! proxies.
//!
//! Each proxy adds the address it saw to the end of `X-Forwarded-For`, so
//! behind `n` of them the last `n` entries are theirs and everything before is
//! whatever the client sent. The client is the `n`-th entry from the right.
//!
//! # Why not kynos's resolution
//!
//! kynos 0.4 can count hops itself, but it reads the field as text and skips a
//! whole line that holds a non-ASCII byte. A proxy that joins the field into
//! one line, as nginx's `$proxy_add_x_forwarded_for` does, puts its own entry
//! on the client's line, so one such byte from the client hid the proxy's
//! entry: the client was counted as the proxy, or, with a clean line in front,
//! as any address it cared to name. The router is therefore told to trust
//! nobody, which leaves kynos the socket peer, and the entries are counted
//! here over raw bytes, where nothing a client sends can hide one.
//!
//! # An entry that names no address
//!
//! Every entry keeps its place, an empty one and an unreadable one included:
//! skipping one a proxy wrote would let the client's own slide into the
//! trusted places. Where a trusted place names no address, the client is the
//! nearest one that does, on the relay's side of it: the next proxy's entry,
//! or the socket peer. That is a bucket shared with others, never one the
//! client chose.

use crate::state::ServerState;
use kynos::extract::describe::Describe;
use kynos::extract::FromRequestParts;
use kynos::http::forwarded::Forwarded;
use kynos::http::{HeaderMap, HeaderName, Parts, Request};
use kynos::router::operation::OperationCx;
use std::net::{IpAddr, SocketAddr};

/// The one field read. RFC 7239 `Forwarded` is not: a proxy writes one of the
/// two and passes the other through from the client.
const X_FORWARDED_FOR: HeaderName = HeaderName::from_static("x-forwarded-for");

/// The client address of a routed `request`.
pub fn of(request: &Request, state: &ServerState) -> Option<IpAddr> {
    // The router trusts nobody, so what it resolved is the socket peer.
    let peer = Forwarded::of(request).and_then(Forwarded::client);
    resolve(request.headers(), peer, state.config.trusted_proxy_hops)
}

/// The client address, given the socket `peer` and how many proxies are
/// trusted. With fewer entries than `hops` every one of them is a proxy's, and
/// the first is the client.
fn resolve(headers: &HeaderMap, peer: Option<IpAddr>, hops: u8) -> Option<IpAddr> {
    headers
        .get_all(X_FORWARDED_FOR)
        .iter()
        .rev()
        .flat_map(|line| line.as_bytes().rsplit(|&byte| byte == b','))
        .take(usize::from(hops))
        .filter_map(entry_address)
        .last()
        .or(peer)
}

/// The address one entry names: bare, bracketed or quoted, with or without a
/// port.
fn entry_address(entry: &[u8]) -> Option<IpAddr> {
    let text = std::str::from_utf8(entry).ok()?.trim();
    let text = text
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(text);
    let bare = text
        .strip_prefix('[')
        .and_then(|t| t.strip_suffix(']'))
        .unwrap_or(text);
    bare.parse::<IpAddr>()
        .or_else(|_| text.parse::<SocketAddr>().map(|socket| socket.ip()))
        .ok()
        .map(|address| address.to_canonical())
}

/// The client address, as an extractor.
///
/// The same resolution the per-address admission limiter keys on, so the two
/// limits agree about who a client is.
#[derive(Debug, Clone, Copy)]
pub struct ClientAddress(pub Option<IpAddr>);

impl FromRequestParts<ServerState> for ClientAddress {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        context: &ServerState,
    ) -> Result<Self, Self::Rejection> {
        // kynos's own extractor for what the router resolved, infallible.
        let peer = Forwarded::from_request_parts(parts, context).await?;
        let hops = context.config.trusted_proxy_hops;
        Ok(Self(resolve(&parts.headers, peer.client(), hops)))
    }
}

impl Describe for ClientAddress {
    /// Nothing to describe: the address is the transport's, not a parameter.
    fn describe(operation: &mut OperationCx<'_>) {
        let _ = operation;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kynos::http::HeaderValue;

    const PEER: &str = "127.0.0.1";
    const CLIENT: &str = "198.51.100.1";

    /// What `lines` of `X-Forwarded-For` resolve to behind `hops` proxies, the
    /// nearest of them at [`PEER`].
    fn client(hops: u8, lines: &[&[u8]]) -> String {
        let mut headers = HeaderMap::new();
        for line in lines {
            headers.append(X_FORWARDED_FOR, HeaderValue::from_bytes(line).unwrap());
        }
        resolve(&headers, Some(PEER.parse().unwrap()), hops)
            .unwrap()
            .to_string()
    }

    /// **Nothing a client sends moves it.** Each case is what a client wrote,
    /// and the proxy adds the address it saw: joined to the client's last line
    /// as nginx does, or on a line of its own as HAProxy does.
    #[test]
    fn nothing_to_the_left_of_the_proxys_entry_is_believed() {
        let long = b"203.0.113.9, ".repeat(5_000);
        let sent: [&[&[u8]]; 14] = [
            &[],
            &[b"203.0.113.9"],
            &[b"\xe9"],
            &[b"203.0.113.9", b"\xe9"],
            &[b"\xe9", b"203.0.113.9"],
            &[b"203.0.113.9, \xff\xfe"],
            &[b""],
            &[b",,,"],
            &[b"203.0.113.9,", b" , "],
            &[b"\""],
            &[b"\"203.0.113.9"],
            &[b"[2001:db8::9"],
            &[b"unknown"],
            &[&long],
        ];
        for lines in sent {
            let mut own_line = lines.to_vec();
            own_line.push(CLIENT.as_bytes());
            assert_eq!(client(1, &own_line), CLIENT, "own line after {lines:?}");

            if let Some((last, before)) = lines.split_last() {
                let joined = [last, b", ".as_slice(), CLIENT.as_bytes()].concat();
                let mut one_line = before.to_vec();
                one_line.push(&joined);
                assert_eq!(client(1, &one_line), CLIENT, "joined to {lines:?}");

                let two_deep = [&joined, b", 10.0.0.6".as_slice()].concat();
                *one_line.last_mut().unwrap() = &two_deep;
                assert_eq!(client(2, &one_line), CLIENT, "two hops, {lines:?}");
            }
        }
    }

    /// Entries are counted across lines in the order they arrived.
    #[test]
    fn hops_are_counted_across_lines() {
        let lines: [&[u8]; 3] = [b"203.0.113.9", b"\xe9, 198.51.100.1", b"10.0.0.6"];
        assert_eq!(client(0, &lines), PEER, "no proxy, so no header is read");
        assert_eq!(client(1, &lines), "10.0.0.6");
        assert_eq!(client(2, &lines), CLIENT);
    }

    /// Every spelling of an address a proxy writes.
    #[test]
    fn a_proxys_entry_is_read_however_it_spells_the_address() {
        for (entry, address) in [
            ("198.51.100.1", CLIENT),
            ("  198.51.100.1\t", CLIENT),
            ("198.51.100.1:4711", CLIENT),
            ("\"198.51.100.1:4711\"", CLIENT),
            ("::ffff:198.51.100.1", CLIENT),
            ("[::ffff:198.51.100.1]:4711", CLIENT),
            ("2001:db8::1", "2001:db8::1"),
            ("[2001:db8::1]", "2001:db8::1"),
            ("[2001:db8::1]:4711", "2001:db8::1"),
            ("\"[2001:db8::1]\"", "2001:db8::1"),
            ("\"[2001:db8::1]:4711\"", "2001:db8::1"),
        ] {
            let line = format!("203.0.113.9, {entry}");
            assert_eq!(client(1, &[line.as_bytes()]), address, "{entry:?}");
        }
    }

    /// A trusted place that names no address falls back toward the relay,
    /// never to the entry on its left.
    #[test]
    fn an_unreadable_trusted_entry_never_yields_the_clients() {
        let unreadable: [&[u8]; 8] = [
            b"",
            b" ",
            b"unknown",
            b"_hidden",
            b"\xe9",
            b"198.51.100.1:port",
            b"[2001:db8::1",
            b"198.51.100.256",
        ];
        for entry in unreadable {
            let one = [b"203.0.113.9, ".as_slice(), entry].concat();
            assert_eq!(client(1, &[&one]), PEER, "{entry:?}");
            let two = [&one, b", 10.0.0.6".as_slice()].concat();
            assert_eq!(client(2, &[&two]), "10.0.0.6", "{entry:?}");
        }
        for commas in [b"".as_slice(), b",", b",,,,", b" , , "] {
            assert_eq!(client(2, &[commas]), PEER, "{commas:?}");
        }
        assert_eq!(
            client(2, &[b"203.0.113.9, 198.51.100.1, \xe9"]),
            CLIENT,
            "the outermost proxy's entry holds when a nearer one is unreadable"
        );
    }

    /// Fewer entries than hops: a request that entered at an inner proxy, or
    /// a probe that passed none.
    #[test]
    fn fewer_entries_than_hops_are_all_a_proxys() {
        assert_eq!(client(3, &[b"198.51.100.1, 10.0.0.6"]), CLIENT);
        assert_eq!(client(3, &[b"198.51.100.1"]), CLIENT);
        assert_eq!(client(3, &[]), PEER);
    }

    #[test]
    fn with_no_socket_and_no_entry_there_is_no_address() {
        assert_eq!(resolve(&HeaderMap::new(), None, 1), None);
    }
}
