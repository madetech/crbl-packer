//! Loopback HTTP stub for fetch/install tests.
#![allow(dead_code)]

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use crbl_packer::tree::PackTree;
use tiny_http::{Header, Response, Server};

type Route = (u16, Vec<u8>, Vec<(String, String)>);

/// One request the stub saw: path and lowercase-named headers.
#[derive(Clone, Debug)]
pub struct Hit {
    pub path: String,
    pub headers: Vec<(String, String)>,
}

pub struct Stub {
    pub base: String,
    server: Arc<Server>,
    routes: Arc<Mutex<HashMap<String, Route>>>,
    hits: Arc<Mutex<Vec<Hit>>>,
}

impl Stub {
    pub fn start() -> Stub {
        let server = Arc::new(Server::http("127.0.0.1:0").expect("bind stub"));
        let port = server.server_addr().to_ip().unwrap().port();
        let routes: Arc<Mutex<HashMap<String, Route>>> = Arc::default();
        let hits: Arc<Mutex<Vec<Hit>>> = Arc::default();
        let (srv, r, h) = (server.clone(), routes.clone(), hits.clone());
        std::thread::spawn(move || {
            for req in srv.incoming_requests() {
                let path = req.url().to_owned();
                h.lock().unwrap().push(Hit {
                    path: path.clone(),
                    headers: req
                        .headers()
                        .iter()
                        .map(|x| {
                            (
                                x.field.as_str().as_str().to_ascii_lowercase(),
                                x.value.as_str().to_owned(),
                            )
                        })
                        .collect(),
                });
                let (status, body, headers) = r.lock().unwrap().get(&path).cloned().unwrap_or((
                    404,
                    b"not found".to_vec(),
                    vec![],
                ));
                let mut resp = Response::from_data(body).with_status_code(status);
                for (k, v) in headers {
                    resp.add_header(Header::from_bytes(k.as_bytes(), v.as_bytes()).unwrap());
                }
                let _ = req.respond(resp);
            }
        });
        Stub {
            base: format!("http://127.0.0.1:{port}"),
            server,
            routes,
            hits,
        }
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    pub fn route(&self, path: &str, status: u16, body: impl Into<Vec<u8>>) {
        self.route_with(path, status, body, &[]);
    }

    pub fn route_with(
        &self,
        path: &str,
        status: u16,
        body: impl Into<Vec<u8>>,
        headers: &[(&str, &str)],
    ) {
        let headers = headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        self.routes
            .lock()
            .unwrap()
            .insert(path.to_owned(), (status, body.into(), headers));
    }

    pub fn hits(&self) -> Vec<Hit> {
        self.hits.lock().unwrap().clone()
    }

    pub fn paths(&self) -> Vec<String> {
        self.hits().into_iter().map(|h| h.path).collect()
    }
}

impl Drop for Stub {
    fn drop(&mut self) {
        self.server.unblock();
    }
}

pub fn leaf_crbl() -> Vec<u8> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/packs/leaf-basic");
    PackTree::from_dir(&dir).unwrap().to_crbl_bytes().unwrap()
}

pub fn write(dir: &Path, rel: &str, body: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, body).unwrap();
}

/// Parent pack at `dir` with a Chain to `@leaf/normalize` and the given manifest.
pub fn parent(dir: &Path, manifest: &str) {
    write(dir, "crbl-packer.yml", manifest);
    write(
        dir,
        "default/pipelines/main/conf.yml",
        "output: default\nfunctions:\n  - id: chain\n    filter: 'true'\n    conf:\n      processor: \"@leaf/normalize\"\n",
    );
    write(dir, "package.json", "{\"name\":\"parent\"}");
}

pub fn url_manifest(alias: &str, url: &str, sha: &str) -> String {
    format!("deps:\n  {alias}:\n    url: {url}\n    sha256: {sha}\n")
}

/// Independent sha256 (test-side, not crbl_packer::fetch).
pub fn sha(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
