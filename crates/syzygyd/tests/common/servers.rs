// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Servers for the sync tests: a Radicale of their own, played against over
//! HTTP as another CalDAV and CardDAV client would, and a bare ICS feed.

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tempfile::TempDir;

/// The user every test signs in as. Radicale runs without authentication,
/// so any password is right, but a user is still needed: collections live
/// under `/<user>/`.
pub const USER: &str = "alice";
pub const PASSWORD: &str = "secret";

/// A Radicale serving an empty storage on a port of its own.
pub struct Radicale {
    child: Child,
    port: u16,
    http: reqwest::Client,
    _dir: TempDir,
}

impl Radicale {
    pub fn start() -> Self {
        // A Radicale that lost its port to another test exits at once; one
        // more try on another port settles it.
        for _ in 0..5 {
            if let Some(radicale) = Self::try_start() {
                return radicale;
            }
        }
        panic!("radicale did not start");
    }

    fn try_start() -> Option<Self> {
        let dir = tempfile::tempdir().unwrap();
        let port = free_port();
        let config = dir.path().join("config");
        std::fs::write(
            &config,
            format!(
                "[server]\nhosts = 127.0.0.1:{port}\n\
                 [auth]\ntype = none\n\
                 [rights]\ntype = owner_only\n\
                 [storage]\nfilesystem_folder = {}\n\
                 [logging]\nlevel = warning\n",
                dir.path().join("collections").display()
            ),
        )
        .unwrap();
        let mut child = Command::new("radicale")
            .arg("--config")
            .arg(&config)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("radicale must be on PATH; run the tests inside `nix develop`");

        // Ready once it answers HTTP. A bare connect is not enough: dialling
        // a port nobody listens on yet can connect the socket to itself (the
        // kernel picks the same port for its own end), which both passes the
        // check and takes the port from Radicale.
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if child.try_wait().unwrap().is_some() {
                return None;
            }
            if answers_http(port) {
                break;
            }
            assert!(Instant::now() < deadline, "radicale did not start");
            std::thread::sleep(Duration::from_millis(50));
        }

        Some(Self {
            child,
            port,
            http: reqwest::Client::new(),
            _dir: dir,
        })
    }

    /// Where an account starts discovery.
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/", self.port)
    }

    fn at(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}/{USER}/{path}", self.port)
    }

    async fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<(&str, &str)>,
    ) -> reqwest::Response {
        let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let mut request = self
            .http
            .request(method, self.at(path))
            .basic_auth(USER, Some(PASSWORD));
        if let Some((content_type, body)) = body {
            request = request
                .header("Content-Type", content_type)
                .body(body.to_owned());
        }
        request.send().await.unwrap()
    }

    /// Makes a calendar at `/alice/<name>/`.
    pub async fn make_calendar(&self, name: &str) {
        let response = self.send("MKCALENDAR", &format!("{name}/"), None).await;
        assert!(
            response.status().is_success(),
            "MKCALENDAR: {}",
            response.status()
        );
    }

    /// Makes an address book at `/alice/<name>/`.
    pub async fn make_address_book(&self, name: &str) {
        let body = r#"<?xml version="1.0" encoding="utf-8"?>
<mkcol xmlns="DAV:" xmlns:C="urn:ietf:params:xml:ns:carddav">
  <set><prop><resourcetype><collection/><C:addressbook/></resourcetype></prop></set>
</mkcol>"#;
        let response = self
            .send(
                "MKCOL",
                &format!("{name}/"),
                Some(("application/xml", body)),
            )
            .await;
        assert!(
            response.status().is_success(),
            "MKCOL: {}",
            response.status()
        );
    }

    /// Writes a resource, as another client would.
    pub async fn put(&self, path: &str, content_type: &str, body: &str) {
        let response = self.send("PUT", path, Some((content_type, body))).await;
        assert!(
            response.status().is_success(),
            "PUT {path}: {}",
            response.status()
        );
    }

    /// A resource's body, or `None` if the server has none.
    pub async fn get(&self, path: &str) -> Option<String> {
        let response = self.send("GET", path, None).await;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return None;
        }
        assert!(
            response.status().is_success(),
            "GET {path}: {}",
            response.status()
        );
        Some(response.text().await.unwrap())
    }
}

impl Drop for Radicale {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// An HTTP server answering every request with one ICS body, counting them.
pub struct Feed {
    port: u16,
    pub requests: Arc<AtomicUsize>,
}

impl Feed {
    pub fn serve(body: &'static str) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&requests);
        // Lives as long as the test process; nothing else listens there.
        std::thread::spawn(move || {
            for mut stream in listener.incoming().filter_map(Result::ok) {
                counted.fetch_add(1, Ordering::SeqCst);
                let mut request = Vec::new();
                let mut buffer = [0; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => request.extend_from_slice(&buffer[..n]),
                    }
                }
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/calendar\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Self { port, requests }
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/holidays.ics", self.port)
    }
}

/// Whether something on `port` answers an HTTP request with an HTTP
/// response; a socket connected to itself only hears its own request back.
fn answers_http(port: u16) -> bool {
    let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    if stream.write_all(b"GET / HTTP/1.0\r\n\r\n").is_err() {
        return false;
    }
    let mut start = [0; 5];
    stream.read_exact(&mut start).is_ok() && &start == b"HTTP/"
}

/// A port nothing listens on, as far as anyone can tell, and never one
/// handed out before in this process: tests run side by side, and the kernel
/// may offer a port again the moment it is released.
pub fn free_port() -> u16 {
    static GIVEN: Mutex<BTreeSet<u16>> = Mutex::new(BTreeSet::new());
    loop {
        let port = TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        if GIVEN.lock().unwrap().insert(port) {
            return port;
        }
    }
}

/// An HTTP server that refuses every request as unauthorised, remembering
/// each one's method, path and `Authorization` header: enough to see what a
/// client sends to a server, and with which credentials.
pub struct Recorder {
    port: u16,
    seen: Arc<Mutex<Vec<(String, String, String)>>>,
}

impl Recorder {
    pub fn serve() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&seen);
        std::thread::spawn(move || {
            for mut stream in listener.incoming().filter_map(Result::ok) {
                let mut request = Vec::new();
                let mut buffer = [0; 4096];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => request.extend_from_slice(&buffer[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&request);
                let mut lines = head.lines();
                let mut first = lines.next().unwrap_or_default().split_whitespace();
                let method = first.next().unwrap_or_default().to_owned();
                let path = first.next().unwrap_or_default().to_owned();
                let authorization = lines
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("authorization")
                            .then(|| value.trim().to_owned())
                    })
                    .unwrap_or_default();
                record.lock().unwrap().push((method, path, authorization));
                let _ = write!(
                    stream,
                    "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
            }
        });
        Self { port, seen }
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/dav/", self.port)
    }

    /// The `Authorization` headers seen so far, in order.
    pub fn authorizations(&self) -> Vec<String> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .map(|(_, _, authorization)| authorization.clone())
            .collect()
    }
}
