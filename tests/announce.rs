// Regression test: torrent-fish must announce to trackers as a live peer.
//
// It adds torrents with upload_mode on and auto_managed off. An earlier version
// also set every piece priority to 0 to avoid downloading; that made libtorrent
// treat the torrent as having nothing left to want and announce `event=paused`.
// Real trackers drop paused peers, so downloaders never discovered the fish and
// metadata was never served -- a silent, total compatibility failure.
//
// This test runs the real binary against a synthetic torrent that points at a
// local HTTP tracker, and asserts the announce event is `started` (never
// `paused` or `stopped`). It uses no external network, client, or fixture.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_torrent-fish"))
}

fn tempdir(tag: &str) -> PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!(
        "tf-ann-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&p).unwrap();
    p
}

/// Build a minimal but valid single-file v1 torrent whose only tracker is
/// `announce`. The piece data is never checked because torrent-fish keeps the
/// torrent in upload_mode and never reads payload from disk.
fn synthetic_torrent(announce: &str) -> Vec<u8> {
    let name = b"tf-announce-test";
    let piece_len = 16384u32;
    let mut info = Vec::new();
    info.extend_from_slice(b"d");
    info.extend_from_slice(b"6:lengthi");
    info.extend_from_slice(piece_len.to_string().as_bytes());
    info.extend_from_slice(b"e4:name");
    info.extend_from_slice(name.len().to_string().as_bytes());
    info.extend_from_slice(b":");
    info.extend_from_slice(name);
    info.extend_from_slice(b"12:piece lengthi");
    info.extend_from_slice(piece_len.to_string().as_bytes());
    info.extend_from_slice(b"e6:pieces20:");
    info.extend_from_slice(&[0u8; 20]); // one bogus SHA-1; contents are never read
    info.extend_from_slice(b"e");

    let mut tor = Vec::new();
    tor.extend_from_slice(b"d8:announce");
    tor.extend_from_slice(announce.len().to_string().as_bytes());
    tor.extend_from_slice(b":");
    tor.extend_from_slice(announce.as_bytes());
    tor.extend_from_slice(b"4:info");
    tor.extend_from_slice(&info);
    tor.extend_from_slice(b"e");
    tor
}

/// A one-shot-per-request HTTP tracker that reports the `event` parameter of
/// every announce it receives over an mpsc channel. It replies with a valid,
/// empty compact peer list so the client keeps going.
fn spawn_tracker() -> (u16, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel();

    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let tx = tx.clone();
            std::thread::spawn(move || {
                if let Some(event) = handle_announce(&mut stream) {
                    let _ = tx.send(event);
                }
            });
        }
    });
    (port, rx)
}

fn handle_announce(stream: &mut TcpStream) -> Option<String> {
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line).ok()?;
    // Drain headers.
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 || line == "\r\n" {
            break;
        }
    }
    if !request_line.starts_with("GET ") || !request_line.contains("/announce") {
        return None;
    }
    let query = request_line.split_whitespace().nth(1)?.split('?').nth(1)?;
    let mut event = None;
    for pair in query.split('&') {
        if let Some(v) = pair.strip_prefix("event=") {
            event = Some(v.to_string());
        }
    }

    // Valid bencoded response: interval + empty compact peers.
    let body: &[u8] = b"d8:intervali3e5:peers0:e";
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(resp.as_bytes()).ok()?;
    stream.write_all(body).ok()?;
    stream.flush().ok()?;
    event
}

/// Collect announce events until a `started` event arrives (then linger briefly
/// to catch any later `paused`/`stopped`) or the timeout elapses. Returns every
/// event seen, for a useful failure message.
fn collect_events(rx: &mpsc::Receiver<String>, timeout: Duration) -> Vec<String> {
    let deadline = Instant::now() + timeout;
    let mut seen = Vec::new();
    let mut grace: Option<Instant> = None;
    while Instant::now() < deadline {
        if let Some(until) = grace {
            if Instant::now() >= until {
                break;
            }
        }
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(e) => {
                let started = e == "started";
                seen.push(e);
                // Once we have `started`, wait a short grace period for any
                // contradicting (paused/stopped) announce, then stop.
                if started && grace.is_none() {
                    grace = Some(Instant::now() + Duration::from_secs(1));
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    seen
}

#[test]
fn announces_as_started_not_paused() {
    let dir = tempdir("announce");
    let torrents = dir.join("torrents");
    let save = dir.join("save");
    std::fs::create_dir_all(&torrents).unwrap();

    let (tracker_port, rx) = spawn_tracker();
    let announce = format!("http://127.0.0.1:{tracker_port}/announce");
    std::fs::write(
        torrents.join("synthetic.torrent"),
        synthetic_torrent(&announce),
    )
    .unwrap();

    let port = 17802u16;
    let mut child: Child = Command::new(bin())
        .arg("-l")
        .arg(&torrents)
        .arg("-s")
        .arg(&save)
        .arg("-p")
        .arg(port.to_string())
        .arg("-i")
        .arg("127.0.0.1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn torrent-fish");

    // Give the session time to add the torrent, start listening, and announce.
    let events = collect_events(&rx, Duration::from_secs(15));
    let _ = child.kill();
    let _ = child.wait();

    assert!(
        !events.is_empty(),
        "torrent-fish never announced to the tracker (no announce received)"
    );
    // The bug this guards against: a paused (or stopped) announce means real
    // trackers drop us and downloaders can never find the fish.
    assert!(
        !events.iter().any(|e| e == "paused"),
        "torrent-fish announced event=paused (trackers drop paused peers): {events:?}"
    );
    assert!(
        !events.iter().any(|e| e == "stopped"),
        "torrent-fish announced event=stopped: {events:?}"
    );
    assert!(
        events.iter().any(|e| e == "started"),
        "torrent-fish never sent event=started (a live, discoverable peer): {events:?}"
    );
}
