//! Webhook receiver for Cribl's output: collects NDJSON events (gzip or plain).

use std::io::Read;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;
use serde_json::Value;
use tiny_http::{Response, Server};

/// After the expected count arrives, keep listening this long to catch extras.
const SETTLE: Duration = Duration::from_secs(2);

pub struct Listener {
    server: Arc<Server>,
    port: u16,
    events: Arc<Mutex<Vec<Value>>>,
    thread: Option<JoinHandle<()>>,
}

fn decode(req: &mut tiny_http::Request) -> Result<String, String> {
    let gzip = req.headers().iter().any(|h| {
        h.field.equiv("content-encoding") && h.value.as_str().eq_ignore_ascii_case("gzip")
    });
    let mut raw = Vec::new();
    req.as_reader()
        .read_to_end(&mut raw)
        .map_err(|e| e.to_string())?;
    let mut text = String::new();
    if gzip {
        GzDecoder::new(&raw[..])
            .read_to_string(&mut text)
            .map_err(|e| format!("gunzip: {e}"))?;
    } else {
        text = String::from_utf8(raw).map_err(|e| e.to_string())?;
    }
    Ok(text)
}

impl Listener {
    pub fn start() -> Listener {
        let server = Arc::new(Server::http("0.0.0.0:0").expect("bind webhook listener"));
        let port = server.server_addr().to_ip().expect("listener is IP").port();
        let events = Arc::new(Mutex::new(Vec::new()));
        let (srv, sink) = (server.clone(), events.clone());
        let thread = std::thread::spawn(move || {
            for mut req in srv.incoming_requests() {
                let status = match decode(&mut req) {
                    Ok(text) => {
                        let mut got = sink.lock().unwrap();
                        for line in text.lines().filter(|l| !l.trim().is_empty()) {
                            match serde_json::from_str(line) {
                                Ok(v) => got.push(v),
                                Err(e) => eprintln!("listener: bad JSON line ({e}): {line}"),
                            }
                        }
                        200
                    }
                    Err(e) => {
                        eprintln!("listener: {e}");
                        400
                    }
                };
                let _ = req.respond(Response::empty(status));
            }
        });
        Listener {
            server,
            port,
            events,
            thread: Some(thread),
        }
    }

    /// The URL Cribl, inside the container, uses to reach this listener.
    pub fn container_url(&self) -> String {
        format!("http://host.docker.internal:{}/", self.port)
    }

    pub fn clear(&self) {
        self.events.lock().unwrap().clear();
    }

    /// Waits until at least `n` events have arrived (or `timeout` passes), then a short
    /// settle period so that unexpected extra events are caught too.
    pub fn wait_for(&self, n: usize, timeout: Duration) -> Vec<Value> {
        let start = Instant::now();
        while self.events.lock().unwrap().len() < n && start.elapsed() < timeout {
            std::thread::sleep(Duration::from_millis(200));
        }
        std::thread::sleep(SETTLE);
        self.events.lock().unwrap().clone()
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.server.unblock();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
