//! Automatic reconnection when the host's public address changes.
//!
//! Home ISPs rotate public IPv4s and IPv6 prefixes, which makes old room
//! codes point nowhere. With no server of our own, the host keeps its current
//! room code in the BitTorrent mainline DHT (BEP 44 mutable item): signed with
//! a key derived from the room secret and encrypted with another, so only
//! people holding the code can find or read it. A guest that can't reach the
//! host looks it up and restarts with the fresh addresses.

use belfry_proto::code::RoomCode;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use mainline::{Dht, MutableItem, SigningKey};
use sha2::{Digest, Sha256};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

fn derive(label: &str, c: &RoomCode) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(label.as_bytes());
    h.update(c.id);
    h.update(c.secret);
    h.finalize().into()
}

fn signer(c: &RoomCode) -> SigningKey {
    SigningKey::from_bytes(&derive("belfry beacon sign v1", c))
}

fn cipher(c: &RoomCode) -> ChaCha20Poly1305 {
    let k = derive("belfry beacon seal v1", c);
    ChaCha20Poly1305::new(&Key::from(k))
}

pub fn seal(c: &RoomCode, code: &str) -> Vec<u8> {
    let nonce: [u8; 12] = belfry_proto::code::random_bytes();
    let mut out = nonce.to_vec();
    out.extend(cipher(c).encrypt(&Nonce::from(nonce), code.as_bytes()).expect("encrypt"));
    out
}

/// Opens a beacon and checks it belongs to the same room.
pub fn open(c: &RoomCode, data: &[u8]) -> Option<RoomCode> {
    if data.len() < 12 + 16 {
        return None;
    }
    let nonce: [u8; 12] = data[..12].try_into().ok()?;
    let plain = cipher(c).decrypt(&Nonce::from(nonce), &data[12..]).ok()?;
    let fresh = RoomCode::decode(std::str::from_utf8(&plain).ok()?).ok()?;
    (fresh.id == c.id && fresh.secret == c.secret).then_some(fresh)
}

pub struct Beacon {
    dht: OnceLock<Option<Dht>>,
    /// Serializes slow DHT operations so a burst doesn't open many queries.
    busy: Mutex<()>,
}

impl Default for Beacon {
    fn default() -> Self {
        Beacon { dht: OnceLock::new(), busy: Mutex::new(()) }
    }
}

impl Beacon {
    fn dht(&self) -> Option<&Dht> {
        self.dht
            .get_or_init(|| {
                let mut b = Dht::builder();
                // Tests point this at a local testnet.
                if let Ok(list) = std::env::var("BELFRY_DHT_BOOTSTRAP") {
                    let nodes: Vec<String> = list.split(',').map(str::to_string).collect();
                    b.bootstrap(&nodes);
                }
                match b.build() {
                    Ok(d) => Some(d),
                    Err(e) => {
                        eprintln!("DHT unavailable: {e}");
                        None
                    }
                }
            })
            .as_ref()
    }

    /// Host: publish the current full code (with addresses).
    // The blocking API is deprecated in favour of async, but the daemon is
    // thread-based and these calls run on their own worker thread.
    #[allow(deprecated)]
    pub fn publish(&self, full: &RoomCode) -> Result<(), String> {
        let dht = self.dht().ok_or("no DHT")?;
        let _g = self.busy.lock().unwrap();
        let seq = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(1);
        let item = MutableItem::new(signer(full), &seal(full, &full.encode()), seq, None);
        dht.put_mutable(item, None).map(|_| ()).map_err(|e| e.to_string())
    }

    /// Guest: the newest code the host published, if any.
    #[allow(deprecated)]
    pub fn lookup(&self, c: &RoomCode) -> Option<RoomCode> {
        let dht = self.dht()?;
        let _g = self.busy.lock().unwrap();
        let key = signer(c).verifying_key().to_bytes();
        let item = dht.get_mutable_most_recent(&key, None)?;
        open(c, item.value())
    }
}

/// Did anything friends use to connect change?
pub fn addrs_differ(a: &RoomCode, b: &RoomCode) -> bool {
    a.v4 != b.v4 || a.v6 != b.v6 || a.port != b.port || a.alt != b.alt || a.relay != b.relay
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code() -> RoomCode {
        let mut c = RoomCode::generate("Bloodborne", 11010);
        c.v6 = Some("2804:d55:8615:9700::1".parse().unwrap());
        c
    }

    #[test]
    fn seal_open_and_wrong_room() {
        let c = code();
        let sealed = seal(&c, &c.encode());
        assert_eq!(open(&c, &sealed).unwrap(), c);
        let other = RoomCode::generate("Outra", 11010);
        assert!(open(&other, &sealed).is_none());
        let mut bad = sealed.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(open(&c, &bad).is_none());
    }

    #[test]
    fn publish_and_lookup_on_testnet() {
        let testnet = mainline::Testnet::new(10).unwrap();
        let mk = || {
            let mut b = Dht::builder();
            b.bootstrap(&testnet.bootstrap);
            Beacon { dht: OnceLock::from(Some(b.build().unwrap())), busy: Mutex::new(()) }
        };
        let (host, guest) = (mk(), mk());
        let old = code();
        let mut fresh = old.clone();
        fresh.v4 = Some("177.7.153.239".parse().unwrap());
        fresh.v6 = Some("2804:d55:aaaa:bbbb::1".parse().unwrap());
        host.publish(&fresh).unwrap();
        let got = guest.lookup(&old).unwrap();
        assert_eq!(got, fresh);
        assert!(addrs_differ(&old, &got));
    }

    /// Needs internet: `cargo test -p belfryd real_dht -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_dht() {
        let (host, guest) = (Beacon::default(), Beacon::default());
        let c = code();
        let t = std::time::Instant::now();
        host.publish(&c).unwrap();
        println!("publish: {:?}", t.elapsed());
        let t = std::time::Instant::now();
        assert_eq!(guest.lookup(&c).unwrap(), c);
        println!("lookup: {:?}", t.elapsed());
    }
}
