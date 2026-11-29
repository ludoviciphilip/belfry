//! Reachability: which of a room's machines can be reached from the
//! internet. Nobody can test that alone, so members test each other: a guest
//! tries the host's public addresses and reports back; the host tries the
//! guest's. Verified guests become extra entry points in the room code.

use belfry_proto::code::AltPeer;
use belfry_proto::{Hello, Reach};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long a test result stays valid.
const FRESH: Duration = Duration::from_secs(15 * 60);

#[derive(Clone)]
struct MemberReach {
    hello: Hello,
    /// Host's own test of the member's public addresses.
    v4_ok: Option<bool>,
    v6_ok: Option<bool>,
    at: Instant,
}

#[derive(Default)]
pub struct ReachBook {
    /// room id -> member virtual ip -> what we know
    rooms: Mutex<HashMap<String, HashMap<String, MemberReach>>>,
}

/// TCP connect test (EasyTier listens on TCP and UDP on the same port).
pub fn probe(ip: IpAddr, port: u16) -> bool {
    if port == 0 {
        return false;
    }
    TcpStream::connect_timeout(&SocketAddr::new(ip, port), Duration::from_millis(2500)).is_ok()
}

/// Same public IPv4 = behind the same router: a test would only prove hairpin NAT.
pub fn same_v4(a: Option<Ipv4Addr>, b: Option<Ipv4Addr>) -> bool {
    matches!((a, b), (Some(x), Some(y)) if x == y)
}

/// Same /64 = same home network.
pub fn same_v6(a: Option<Ipv6Addr>, b: Option<Ipv6Addr>) -> bool {
    matches!((a, b), (Some(x), Some(y)) if x.segments()[..4] == y.segments()[..4])
}

/// Tests one family; None when there's nothing meaningful to test.
pub fn test_v4(target: Option<Ipv4Addr>, mine: Option<Ipv4Addr>, port: u16) -> Option<bool> {
    let t = target?;
    if same_v4(Some(t), mine) {
        return None;
    }
    Some(probe(IpAddr::V4(t), port))
}

pub fn test_v6(target: Option<Ipv6Addr>, mine: Option<Ipv6Addr>, port: u16) -> Option<bool> {
    let t = target?;
    // Without IPv6 of our own we can't reach anyone's; that says nothing about them.
    mine?;
    if same_v6(Some(t), mine) {
        return None;
    }
    Some(probe(IpAddr::V6(t), port))
}

impl ReachBook {
    /// Host side: a guest said hello. Test it back and remember both results.
    pub fn record(&self, room: &str, member_ip: &str, hello: Hello, my_v4: Option<Ipv4Addr>, my_v6: Option<Ipv6Addr>) {
        let v4: Option<Ipv4Addr> = hello.v4.as_deref().and_then(|s| s.parse().ok());
        let v6: Option<Ipv6Addr> = hello.v6.as_deref().and_then(|s| s.parse().ok());
        let v4_ok = test_v4(v4, my_v4, hello.port);
        let v6_ok = test_v6(v6, my_v6, hello.port);
        let mut rooms = self.rooms.lock().unwrap();
        rooms
            .entry(room.to_string())
            .or_default()
            .insert(member_ip.to_string(), MemberReach { hello, v4_ok, v6_ok, at: Instant::now() });
    }

    pub fn forget(&self, room: &str) {
        self.rooms.lock().unwrap().remove(room);
    }

    /// Summary for the host's card, plus up to MAX_ALT verified entry points
    /// among the members currently in the room.
    pub fn summary(&self, room: &str, present: &[(String, String)]) -> (Reach, Vec<AltPeer>) {
        let rooms = self.rooms.lock().unwrap();
        let mut reach = Reach::default();
        let mut alt = Vec::new();
        let Some(members) = rooms.get(room) else { return (reach, alt) };
        let mut list: Vec<(&String, &MemberReach)> = members.iter().filter(|(_, m)| m.at.elapsed() < FRESH).collect();
        list.sort_by_key(|(_, m)| std::cmp::Reverse(m.at));
        for (ip, m) in list {
            let name = present
                .iter()
                .find(|(pip, _)| pip == ip)
                .map(|(_, n)| n.clone())
                .unwrap_or_else(|| m.hello.name.clone());
            match m.hello.host_v4_ok {
                Some(true) => reach.v4_ok.push(name.clone()),
                Some(false) => reach.v4_fail.push(name.clone()),
                None => {}
            }
            match m.hello.host_v6_ok {
                Some(true) => reach.v6_ok.push(name.clone()),
                Some(false) => reach.v6_fail.push(name.clone()),
                None => {}
            }
            let here = present.iter().any(|(pip, _)| pip == ip);
            let v4 = m.hello.v4.as_deref().and_then(|s| s.parse().ok()).filter(|_| m.v4_ok == Some(true));
            let v6 = m.hello.v6.as_deref().and_then(|s| s.parse().ok()).filter(|_| m.v6_ok == Some(true));
            if here && (v4.is_some() || v6.is_some()) && alt.len() < belfry_proto::code::MAX_ALT {
                alt.push(AltPeer { v4, v6, port: m.hello.port });
                reach.via.push(name);
            }
        }
        (reach, alt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_network_is_not_tested() {
        let a: Ipv4Addr = "201.89.94.91".parse().unwrap();
        assert_eq!(test_v4(Some(a), Some(a), 1), None);
        let x: Ipv6Addr = "2804:d55:860e:700::1".parse().unwrap();
        let y: Ipv6Addr = "2804:d55:860e:700::2".parse().unwrap();
        assert_eq!(test_v6(Some(x), Some(y), 1), None);
        assert_eq!(test_v6(Some(x), None, 1), None);
    }

    #[test]
    fn probe_and_summary() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert!(probe("127.0.0.1".parse().unwrap(), port));
        drop(l);
        assert!(!probe("127.0.0.1".parse().unwrap(), port));

        let book = ReachBook::default();
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let hello = Hello { name: "Maria".into(), v4: Some("127.0.0.1".into()), v6: None, port, host_v4_ok: Some(false), host_v6_ok: Some(true) };
        book.record("r", "10.0.0.2", hello, Some("8.8.8.8".parse().unwrap()), None);
        let present = vec![("10.0.0.2".to_string(), "Maria".to_string())];
        let (reach, alt) = book.summary("r", &present);
        assert_eq!(reach.v4_fail, vec!["Maria"]);
        assert_eq!(reach.v6_ok, vec!["Maria"]);
        assert_eq!(reach.via, vec!["Maria"]);
        assert_eq!(alt.len(), 1);
        // Gone from the room: no longer offered as an entry point.
        let (_, alt) = book.summary("r", &[]);
        assert!(alt.is_empty());
    }
}
