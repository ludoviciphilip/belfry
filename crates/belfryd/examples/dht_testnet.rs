//! Local DHT for tests: `cargo run -p belfryd --example dht_testnet -- 192.168.77.100`
//! prints the bootstrap list (comma separated) and keeps the nodes running.
fn main() {
    let ip: std::net::Ipv4Addr = std::env::args().nth(1).unwrap_or("127.0.0.1".into()).parse().unwrap();
    let t = mainline::Testnet::builder(8).bind_address(ip).build().unwrap();
    println!("{}", t.bootstrap.join(","));
    std::thread::park();
}
