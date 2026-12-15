//! A real single-instance Cribl in Docker, driven through the REST API recorded in
//! `docs/cribl-format-notes.md` section 8.

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use testcontainers::core::{Host, IntoContainerPort};
use testcontainers::runners::SyncRunner;
use testcontainers::{Container, GenericImage, ImageExt};

const API_PORT: u16 = 9000;
const SOURCE_PORT: u16 = 10080;
const SOURCE_ID: &str = "e2e_in";
const OUTPUT_ID: &str = "e2e_out";
const ROUTE_ID: &str = "e2e";
/// Only used if Cribl forces a first-login password change.
const NEW_PASSWORD: &str = "Crbl-Packer-1!";
/// Config changes reach the worker processes asynchronously.
const CONFIG_SETTLE: Duration = Duration::from_secs(3);

pub struct Cribl {
    // Dropping the container stops and removes it.
    _container: Container<GenericImage>,
    api: String,
    source: String,
    token: String,
    http: ureq::Agent,
}

fn image() -> (String, String) {
    let pinned = include_str!("CRIBL_IMAGE").trim();
    let (name, tag) = pinned
        .rsplit_once(':')
        .unwrap_or_else(|| panic!("CRIBL_IMAGE must be name:tag, got {pinned:?}"));
    (name.to_owned(), tag.to_owned())
}

/// Status and body of a response; transport errors become `Err`.
type Reply = Result<(u16, String), String>;

fn reply(r: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Reply {
    let mut resp = r.map_err(|e| e.to_string())?;
    let status = resp.status().as_u16();
    let body = resp.body_mut().read_to_string().unwrap_or_default();
    Ok((status, body))
}

fn ok_json(what: &str, r: Reply) -> Result<Value, String> {
    match r {
        Ok((s, body)) if (200..300).contains(&s) => {
            serde_json::from_str(&body).map_err(|e| format!("{what}: bad JSON ({e}): {body}"))
        }
        Ok((s, body)) => Err(format!("{what}: HTTP {s}: {body}")),
        Err(e) => Err(format!("{what}: {e}")),
    }
}

fn poll(what: &str, timeout: Duration, mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < timeout, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_secs(2));
    }
}

impl Cribl {
    pub fn start() -> Cribl {
        let (name, tag) = image();
        eprintln!("starting {name}:{tag} ...");
        let container = GenericImage::new(name, tag)
            .with_exposed_port(API_PORT.tcp())
            .with_exposed_port(SOURCE_PORT.tcp())
            .with_host("host.docker.internal", Host::HostGateway)
            .start()
            .expect("start Cribl container (is Docker running?)");
        let host = container.get_host().expect("container host").to_string();
        let api_port = container.get_host_port_ipv4(API_PORT).expect("API port");
        let source_port = container
            .get_host_port_ipv4(SOURCE_PORT)
            .expect("source port");
        let http: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(60)))
            .build()
            .into();
        let mut cribl = Cribl {
            _container: container,
            api: format!("http://{host}:{api_port}/api/v1"),
            source: format!("http://{host}:{source_port}"),
            token: String::new(),
            http,
        };

        let health = format!("{}/health", cribl.api);
        poll("Cribl /health", Duration::from_secs(240), || {
            matches!(reply(cribl.http.get(&health).call()), Ok((200, _)))
        });
        cribl.login();
        // /health goes green before all handlers are registered; wait for a real one.
        poll("Cribl API handlers", Duration::from_secs(120), || {
            matches!(cribl.get("/system/inputs"), Ok((200, _)))
        });
        eprintln!("Cribl ready at {}", cribl.api);
        cribl
    }

    fn login(&mut self) {
        let url = format!("{}/auth/login", self.api);
        let body = json!({"username": "admin", "password": "admin"}).to_string();
        // Login is rate limited, so retry slowly rather than hammering it.
        let mut last = String::new();
        for _ in 0..10 {
            let r = reply(
                self.http
                    .post(&url)
                    .header("content-type", "application/json")
                    .send(&body),
            );
            match ok_json("login", r) {
                Ok(v) if v["token"].is_string() => {
                    self.token = v["token"].as_str().unwrap().to_owned();
                    if v["forcePasswordChange"] == json!(true) {
                        let user = json!({
                            "id": "admin", "username": "admin", "first": "admin",
                            "last": "admin", "email": "admin", "roles": ["admin"],
                            "disabled": false, "password": NEW_PASSWORD,
                        });
                        ok_json(
                            "password change",
                            self.call("PATCH", "/system/users/admin", Some(&user)),
                        )
                        .expect("forced password change");
                    }
                    return;
                }
                Ok(v) => last = v.to_string(),
                Err(e) => last = e,
            }
            std::thread::sleep(Duration::from_secs(3));
        }
        panic!("Cribl login failed: {last}");
    }

    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Reply {
        let url = format!("{}{path}", self.api);
        let auth = format!("Bearer {}", self.token);
        let body = body.map(|b| b.to_string()).unwrap_or_default();
        let r = match method {
            "GET" => self.http.get(&url).header("authorization", &auth).call(),
            "DELETE" => self.http.delete(&url).header("authorization", &auth).call(),
            "POST" | "PATCH" | "PUT" => {
                let req = match method {
                    "POST" => self.http.post(&url),
                    "PATCH" => self.http.patch(&url),
                    _ => self.http.put(&url),
                };
                req.header("authorization", &auth)
                    .header("content-type", "application/json")
                    .send(&body)
            }
            other => panic!("unsupported method {other}"),
        };
        reply(r)
    }

    fn get(&self, path: &str) -> Reply {
        self.call("GET", path, None)
    }

    pub fn import_pack(&self, pack_id: &str, crbl: &[u8]) -> Result<(), String> {
        let url = format!("{}/packs?filename={pack_id}.crbl", self.api);
        let r = reply(
            self.http
                .put(&url)
                .header("authorization", &format!("Bearer {}", self.token))
                .header("content-type", "application/octet-stream")
                .send(crbl),
        );
        let up = ok_json("pack upload", r)?;
        let source = up["source"]
            .as_str()
            .ok_or_else(|| format!("pack upload: no source in {up}"))?;
        let installed = ok_json(
            "pack install",
            self.call("POST", "/packs", Some(&json!({"source": source}))),
        )?;
        let id = &installed["items"][0]["id"];
        if id != pack_id {
            return Err(format!(
                "pack install: expected id {pack_id}, got {installed}"
            ));
        }
        let warnings = &installed["items"][0]["warnings"];
        if warnings.as_array().is_some_and(|w| !w.is_empty()) {
            eprintln!("  pack {pack_id} installed with warnings: {warnings}");
        }
        Ok(())
    }

    /// Runs `events` through `pack:<pack_id>` in preview and returns the response body.
    #[allow(dead_code)] // used by the fuzz suite, which shares this harness
    pub fn preview(&self, pack_id: &str, events: &[Value]) -> Result<Value, String> {
        let body = json!({
            "mode": "pipe", "pipelineId": format!("pack:{pack_id}"), "level": 3,
            "sampleId": "", "dropped": true, "cpuProfile": false, "memory": 2048,
            "timeout": 30000, "events": events,
        });
        ok_json("preview", self.call("POST", "/preview", Some(&body)))
    }

    fn has_pack(&self, pack_id: &str) -> Result<bool, String> {
        let packs = ok_json("list packs", self.get("/packs"))?;
        let items = packs["items"]
            .as_array()
            .ok_or_else(|| format!("list packs: no items in {packs}"))?;
        Ok(items.iter().any(|p| p["id"] == pack_id))
    }

    /// Makes sure pack `pack_id` is not installed; a missing pack is not an error.
    /// Points the global route table back at `main` first, because Cribl refuses to
    /// delete a pack a route references.
    pub fn delete_pack(&self, pack_id: &str) -> Result<(), String> {
        self.set_route("main", "default")?;
        if self.has_pack(pack_id)? {
            ok_json(
                &format!("delete pack {pack_id}"),
                self.call("DELETE", &format!("/packs/{pack_id}"), None),
            )?;
        }
        if self.has_pack(pack_id)? {
            return Err(format!("pack {pack_id} is still installed after delete"));
        }
        Ok(())
    }

    /// Creates `path/<id>` from `body` if it does not exist, else updates it in place.
    fn ensure(&self, path: &str, id: &str, body: &Value) -> Result<(), String> {
        let exists = matches!(self.get(&format!("{path}/{id}")), Ok((200, _)));
        let r = if exists {
            self.call("PATCH", &format!("{path}/{id}"), Some(body))
        } else {
            self.call("POST", path, Some(body))
        };
        ok_json(&format!("ensure {path}/{id}"), r).map(|_| ())
    }

    fn set_route(&self, pipeline: &str, output: &str) -> Result<(), String> {
        let table = json!({"id": "default", "routes": [{
            "id": ROUTE_ID, "name": ROUTE_ID, "final": true, "disabled": false,
            "pipeline": pipeline, "description": "", "enableOutputExpression": false,
            "filter": "true", "clones": [], "output": output,
        }]});
        ok_json(
            "set route",
            self.call("PATCH", "/routes/default", Some(&table)),
        )?;
        std::thread::sleep(CONFIG_SETTLE);
        Ok(())
    }

    /// Ensures HTTP source `e2e_in` and NDJSON webhook `e2e_out` exist, then makes the
    /// single global route send everything through `pack:<pack_id>` to the webhook.
    pub fn route_to_pack(&self, pack_id: &str, webhook_url: &str) -> Result<(), String> {
        self.ensure(
            "/system/inputs",
            SOURCE_ID,
            &json!({
                "id": SOURCE_ID, "type": "http", "disabled": false, "host": "0.0.0.0",
                "port": SOURCE_PORT, "authTokens": [], "pipeline": "", "connections": [],
            }),
        )?;
        self.ensure(
            "/system/outputs",
            OUTPUT_ID,
            &json!({
                "id": OUTPUT_ID, "type": "webhook", "url": webhook_url, "method": "POST",
                "format": "ndjson",
            }),
        )?;
        self.set_route(&format!("pack:{pack_id}"), OUTPUT_ID)
    }

    /// POSTs NDJSON events to the HTTP source's bulk endpoint, retrying while the
    /// source is still starting to listen.
    pub fn send(&self, ndjson: &str) -> Result<(), String> {
        let url = format!("{}/cribl/_bulk", self.source);
        let start = Instant::now();
        loop {
            let r = reply(
                self.http
                    .post(&url)
                    .header("content-type", "application/x-ndjson")
                    .send(ndjson),
            );
            match r {
                Ok((200, _)) => return Ok(()),
                other if start.elapsed() > Duration::from_secs(30) => {
                    return Err(format!("send to {url}: {other:?}"));
                }
                _ => std::thread::sleep(Duration::from_secs(1)),
            }
        }
    }
}
