//! The installer over real HTTP, against a server on this computer. Nothing leaves it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pdfcraft_ocr::ppocr_install::{InstallError, install, installed_dir};

use super::*;

/// How the server answers.
#[derive(Clone, Copy, PartialEq)]
enum Serve {
    Good,
    /// One byte of every answer is wrong.
    Wrong,
    /// The first answer stops half-way and drops the connection.
    DropsOnce,
    /// A little at a time, for many seconds.
    Slow,
}

type Requests = Arc<Mutex<Vec<Vec<String>>>>;

struct Server {
    port: u16,
    /// The lines of each request.
    requests: Requests,
    stop: Arc<AtomicBool>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, SeqCst);
        // Wakes the thread waiting for a connection.
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

fn body(i: usize) -> Vec<u8> {
    (0..200_000usize).map(|n| ((n * 31 + i * 7) % 251) as u8).collect()
}

fn answer(mut s: TcpStream, requests: &Requests, how: Serve, stop: &AtomicBool) -> std::io::Result<()> {
    let mut lines = Vec::new();
    for line in BufReader::new(s.try_clone()?).lines() {
        let line = line?;
        if line.is_empty() {
            break;
        }
        lines.push(line);
    }
    let path = lines.first().and_then(|l| l.split_whitespace().nth(1)).map(|p| p.trim_start_matches('/').to_string());
    let Some(i) = path.and_then(|p| p.parse::<usize>().ok()) else { return Ok(()) };
    let range = lines.iter().find_map(|l| l.to_ascii_lowercase().strip_prefix("range: bytes=").map(|r| r.trim_end_matches('-').to_string()));
    let from = range.and_then(|r| r.parse::<usize>().ok()).unwrap_or(0);
    let first = {
        let mut r = requests.lock().unwrap();
        r.push(lines);
        r.len() == 1
    };
    let mut bytes = body(i);
    if how == Serve::Wrong {
        bytes[1000] ^= 1;
    }
    let (total, rest) = (bytes.len(), &bytes[from..]);
    if from == 0 {
        write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n")?;
    } else {
        let (len, last) = (rest.len(), total - 1);
        write!(
            s,
            "HTTP/1.1 206 Partial Content\r\nContent-Length: {len}\r\nContent-Range: bytes {from}-{last}/{total}\r\nConnection: close\r\n\r\n"
        )?;
    }
    match how {
        Serve::DropsOnce if first => s.write_all(&rest[..total / 2]),
        Serve::Slow => {
            for piece in rest.chunks(1_000) {
                if stop.load(SeqCst) {
                    break;
                }
                s.write_all(piece)?;
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(())
        }
        _ => s.write_all(rest),
    }
}

fn serve(how: Serve) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (requests, stop) = (Requests::default(), Arc::new(AtomicBool::new(false)));
    let (log, end) = (requests.clone(), stop.clone());
    std::thread::spawn(move || {
        for s in listener.incoming() {
            if end.load(SeqCst) {
                break;
            }
            // A client that hung up is the point of some tests.
            let _ = s.and_then(|s| answer(s, &log, how, &end));
        }
    });
    Server { port, requests, stop }
}

fn files(server: &Server) -> Vec<ModelFile> {
    use sha2::{Digest, Sha256};
    (0..3)
        .map(|i| ModelFile {
            name: format!("model-{i}"),
            url: format!("http://127.0.0.1:{}/{i}", server.port),
            size: body(i).len() as u64,
            sha256: Sha256::digest(body(i)).iter().map(|b| format!("{b:02x}")).collect(),
        })
        .collect()
}

/// Only the lock file is left.
fn assert_nothing_left(root: &Path) {
    let left: Vec<_> = std::fs::read_dir(root).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert!(left.len() == 1 && left[0].to_string_lossy().ends_with(".lock"), "{left:?}");
}

/// The three files arrive, and the requests say nothing but what they ask for: a generic
/// client, and no cookie, token, referrer, language or identifier.
#[test]
fn the_files_arrive_and_the_requests_name_nobody() {
    let (server, dir) = (serve(Serve::Good), tempfile::tempdir().unwrap());
    let files = files(&server);
    install(dir.path(), &files, &HttpFetch::new().unwrap(), &mut |_, _| true).unwrap();
    for (i, f) in files.iter().enumerate() {
        assert_eq!(std::fs::read(installed_dir(dir.path()).join(&f.name)).unwrap(), body(i));
    }
    let requests = server.requests.lock().unwrap();
    assert_eq!(requests.iter().map(|r| r[0].as_str()).collect::<Vec<_>>(), ["GET /0 HTTP/1.1", "GET /1 HTTP/1.1", "GET /2 HTTP/1.1"]);
    for r in requests.iter() {
        let names: BTreeSet<String> = r[1..].iter().filter_map(|l| l.split_once(':')).map(|(n, _)| n.to_ascii_lowercase()).collect();
        let allowed = ["accept", "accept-encoding", "connection", "host", "user-agent"];
        assert!(names.iter().all(|n| allowed.contains(&n.as_str())), "{r:?}");
        let agent = r.iter().find(|l| l.to_ascii_lowercase().starts_with("user-agent:")).unwrap();
        assert_eq!(agent.split_once(':').unwrap().1.trim(), "model-downloader/1.0");
    }
}

#[test]
fn bytes_with_the_wrong_hash_are_discarded() {
    let (server, dir) = (serve(Serve::Wrong), tempfile::tempdir().unwrap());
    let e = install(dir.path(), &files(&server), &HttpFetch::new().unwrap(), &mut |_, _| true).unwrap_err();
    assert!(matches!(&e, InstallError::Fetch(name, why) if name == "model-0" && why.contains("checksum")), "{e:?}");
    assert_nothing_left(dir.path());
    assert!(server.requests.lock().unwrap().iter().all(|r| r[0].starts_with("GET /0 ")), "it went on to the next file");
}

#[test]
fn a_dropped_connection_goes_on_where_it_stopped() {
    let (server, dir) = (serve(Serve::DropsOnce), tempfile::tempdir().unwrap());
    install(dir.path(), &files(&server), &HttpFetch::new().unwrap(), &mut |_, _| true).unwrap();
    assert_eq!(std::fs::read(installed_dir(dir.path()).join("model-0")).unwrap(), body(0));
    let requests = server.requests.lock().unwrap();
    assert!(requests[1].iter().any(|l| l.to_ascii_lowercase().starts_with("range: bytes=")), "{:?}", requests[1]);
}

/// Cancelled part-way, by the progress answer or from another thread: an error that says so,
/// soon, with nothing left.
#[test]
fn cancelling_part_way_stops_soon_and_leaves_nothing() {
    for from_outside in [false, true] {
        let (server, dir) = (serve(Serve::Slow), tempfile::tempdir().unwrap());
        let (fetch, cancelled) = (Arc::new(HttpFetch::new().unwrap()), Arc::new(AtomicBool::new(false)));
        let start = Instant::now();
        let outside = from_outside.then(|| {
            let (fetch, cancelled, requests) = (fetch.clone(), cancelled.clone(), server.requests.clone());
            std::thread::spawn(move || {
                while requests.lock().unwrap().is_empty() {
                    std::thread::sleep(Duration::from_millis(10));
                }
                std::thread::sleep(Duration::from_millis(200));
                cancelled.store(true, SeqCst);
                fetch.cancel();
            })
        });
        let r = install(dir.path(), &files(&server), fetch.as_ref(), &mut |done, _| {
            if !from_outside && done > 0 {
                cancelled.store(true, SeqCst);
            }
            !cancelled.load(SeqCst)
        });
        assert_eq!(r, Err(InstallError::Cancelled), "from outside: {from_outside}");
        // The whole of the first file would take ten seconds.
        assert!(start.elapsed() < Duration::from_secs(7), "{:?}", start.elapsed());
        assert_nothing_left(dir.path());
        if let Some(t) = outside {
            t.join().unwrap();
        }
    }
}

/// A transfer that goes on past the deadline is stopped with an error that says why, and
/// leaves nothing.
#[test]
fn a_transfer_past_the_deadline_is_stopped() {
    let (server, dir) = (serve(Serve::Slow), tempfile::tempdir().unwrap());
    let fetch = HttpFetch::new().unwrap().with_deadline(Duration::from_millis(300));
    let start = Instant::now();
    let e = install(dir.path(), &files(&server), &fetch, &mut |_, _| true).unwrap_err();
    assert!(matches!(&e, InstallError::Fetch(_, why) if why.contains("longer than")), "{e:?}");
    assert!(start.elapsed() < Duration::from_secs(7), "{:?}", start.elapsed());
    assert_nothing_left(dir.path());
}

/// Plain HTTP to another computer is refused before anything connects.
#[test]
fn plain_http_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let file = ModelFile { name: "m".into(), url: "http://192.0.2.1/m".into(), size: 1, sha256: "0".repeat(64) };
    let e = install(dir.path(), &[file], &HttpFetch::new().unwrap(), &mut |_, _| true).unwrap_err();
    assert!(matches!(&e, InstallError::Fetch(_, why) if why.contains("HTTPS")), "{e:?}");
    assert_nothing_left(dir.path());
}
