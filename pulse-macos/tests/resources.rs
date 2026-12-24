use pulse_core::*;
use pulse_macos::Mac;
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant, SystemTime},
};

#[test]
#[ignore = "Requires macOS network statistics access; uses only self-owned loopback traffic"]
fn live_process_counters() {
    let mut source = Mac::with_network(Arc::new(AtomicBool::new(true)));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let mut server = listener.accept().unwrap().0;
    client
        .set_write_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut sample = |generation, prev: Option<&Snapshot>| {
        Snapshot::derive(
            generation,
            Instant::now(),
            SystemTime::now(),
            source.read(generation),
            prev,
            Duration::from_secs(1),
        )
        .unwrap()
    };
    let transfer = |client: &mut TcpStream, server: &mut TcpStream| {
        let mut buf = [0; 8192];
        for _ in 0..128 {
            client.write_all(&buf).unwrap();
            server.read_exact(&mut buf).unwrap();
        }
        std::thread::sleep(Duration::from_millis(300));
    };
    transfer(&mut client, &mut server);
    let a = sample(1, None);
    transfer(&mut client, &mut server);
    let b = sample(2, Some(&a));
    let me = b
        .rows
        .iter()
        .find(|p| p.key.pid == std::process::id() as i32)
        .unwrap();
    let observed = b
        .rows
        .iter()
        .filter(|p| p.resources.network.bytes.is_ok())
        .count();
    eprintln!(
        "readable network rows={observed}/{}; self={:?}; aggregate={:?}",
        b.rows.len(),
        me.resources,
        b.resources
    );
    assert!(b.resources.disk.rate[0].is_ok());
    assert!(b.resources.network.rate[0].is_ok());
    assert!(me.resources.power_mw.unwrap() > 0.);
    assert!(me.resources.disk.bytes.is_ok());
    for (new, old) in me
        .resources
        .network
        .bytes
        .unwrap()
        .into_iter()
        .zip(a.get(me.key).unwrap().resources.network.bytes.unwrap())
    {
        assert!(new >= old + 1_048_576);
    }
}
