use crate::provider::{Provider, Request};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, StatusCode as Code},
    response::sse::{Event, KeepAlive, Sse},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, watch};

pub fn hash(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}
fn id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}
pub type Shared = Arc<Mutex<Store>>;
pub struct Store {
    pub db: Connection,
    pub paused: bool,
    pair: Option<(String, Instant)>,
    jobs: HashMap<String, Job>,
    files: HashMap<String, (String, Instant, Vec<u8>)>,
    queue: mpsc::Sender<Work>,
}
struct Work {
    key: String,
    input: Request,
    cancel: watch::Receiver<bool>,
}
struct Job {
    owner: String,
    status: &'static str,
    result: Option<String>,
    error: Option<String>,
    changed: Instant,
    cancel: watch::Sender<bool>,
}
impl Job {
    fn active(&self) -> bool {
        matches!(self.status, "queued" | "running")
    }
    fn stop(&mut self) {
        self.cancel.send_replace(true);
        self.status = "cancelled";
        self.changed = Instant::now();
    }
}
impl Store {
    pub fn issue(&mut self) -> String {
        let secret = id();
        self.pair = Some((hash(secret.as_bytes()), Instant::now()));
        secret
    }
    pub fn counts(&self) -> (usize, usize) {
        let count = |s| self.jobs.values().filter(|j| j.status == s).count();
        (count("running"), count("queued"))
    }
    pub fn revoke(&mut self, key: &str) -> rusqlite::Result<()> {
        self.db.execute("DELETE FROM clients WHERE key=?", [key])?;
        self.jobs.retain(|_, j| {
            if j.owner == key {
                j.stop();
                false
            } else {
                true
            }
        });
        self.files.retain(|_, f| f.0 != key);
        Ok(())
    }
    pub fn pause(&mut self) {
        self.paused = !self.paused;
        self.pair = None;
        for j in self.jobs.values_mut().filter(|j| j.active()) {
            j.stop();
        }
    }
    fn clean(&mut self) {
        self.jobs
            .retain(|_, j| j.active() || j.changed.elapsed().as_secs() < 600);
        self.files.retain(|_, f| f.1.elapsed().as_secs() < 600);
    }
    fn auth(&self, h: &HeaderMap) -> Result<(String, bool, bool), Code> {
        if self.paused {
            return Err(Code::SERVICE_UNAVAILABLE);
        }
        let t = h
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.strip_prefix("Bearer "))
            .ok_or(Code::UNAUTHORIZED)?;
        let key = hash(t.as_bytes());
        self.db
            .query_row(
                "SELECT images,files FROM clients WHERE key=?",
                [&key],
                |r| Ok((key.clone(), r.get(0)?, r.get(1)?)),
            )
            .map_err(|_| Code::UNAUTHORIZED)
    }
}
pub fn create(
    db: Connection,
    provider: impl Provider + 'static,
) -> anyhow::Result<(Shared, Router)> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS clients(key TEXT PRIMARY KEY,name TEXT,images INTEGER DEFAULT 1,files INTEGER DEFAULT 1)")?;
    let (queue, mut rx) = mpsc::channel::<Work>(8);
    let s = Arc::new(Mutex::new(Store {
        db,
        paused: false,
        pair: None,
        jobs: HashMap::new(),
        files: HashMap::new(),
        queue,
    }));
    let state = s.clone();
    tokio::spawn(async move {
        while let Some(mut work) = rx.recv().await {
            {
                let mut data = state.lock().unwrap();
                let Some(j) = data.jobs.get_mut(&work.key) else {
                    continue;
                };
                if !j.active() {
                    continue;
                }
                j.status = "running";
            }
            let out = tokio::select! {
            biased;
            _=work.cancel.changed()=>continue,
            result=tokio::time::timeout(Duration::from_secs(600),provider.run(work.input))=>result
            };
            let mut data = state.lock().unwrap();
            if let Some(j) = data.jobs.get_mut(&work.key).filter(|j| j.active()) {
                j.changed = Instant::now();
                match out {
                    Ok(Ok(v)) => {
                        j.result = Some(v);
                        j.status = "completed"
                    }
                    other => {
                        j.status = "failed";
                        j.error = Some(
                            if other.is_err() {
                                "Timeout"
                            } else {
                                "Codex failed. Check CLI login, limits and output."
                            }
                            .into(),
                        )
                    }
                }
            }
        }
    });
    let weak = Arc::downgrade(&s);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let Some(s) = weak.upgrade() else { break };
            s.lock().unwrap().clean();
        }
    });
    let router = Router::new()
        .route(
            "/v1/health",
            get(|State(s): State<Shared>| async move {
                Json(json!({"status":if s.lock().unwrap().paused{"paused"}else{"ok"}}))
            }),
        )
        .route(
            "/v1/models",
            get(|State(s): State<Shared>, h: HeaderMap| async move {
                s.lock().unwrap().auth(&h)?;
                Ok::<_, Code>(Json(json!({"data":[{"id":"codex-default"}]})))
            }),
        )
        .route("/v1/pair", post(pair).layer(DefaultBodyLimit::max(1024)))
        .route("/v1/files", post(upload))
        .route("/v1/responses", post(submit))
        .route("/v1/images/generations", post(submit))
        .route("/v1/jobs/{id}", get(read).delete(cancel))
        .route("/v1/jobs/{id}/events", get(events))
        .layer(DefaultBodyLimit::max(16 * 1024 * 1024))
        .layer(axum::middleware::from_fn_with_state(s.clone(), gate))
        .with_state(s.clone());
    Ok((s, router))
}
#[derive(Deserialize)]
struct Pair {
    code: String,
    name: String,
}
type Reply = Result<Json<Value>, Code>;
async fn pair(State(s): State<Shared>, Json(p): Json<Pair>) -> Reply {
    let mut d = s.lock().unwrap();
    if d.paused
        || !d
            .pair
            .as_ref()
            .is_some_and(|(k, t)| t.elapsed().as_secs() < 300 && *k == hash(p.code.as_bytes()))
    {
        return Err(Code::UNAUTHORIZED);
    }
    if p.name.trim().is_empty()
        || p.name.len() > 48
        || p.name.contains(['\n', '\r', '\0', '&', '\t'])
    {
        return Err(Code::BAD_REQUEST);
    }
    let token = id() + &id();
    d.db.execute(
        "INSERT INTO clients(key,name) VALUES(?,?)",
        [hash(token.as_bytes()), p.name],
    )
    .map_err(|_| Code::INTERNAL_SERVER_ERROR)?;
    d.pair = None;
    Ok(Json(json!({"token":token})))
}
#[derive(Deserialize)]
struct File {
    data: String,
}
fn decode(s: &str) -> Result<Vec<u8>, Code> {
    let bytes = STANDARD.decode(s).map_err(|_| Code::BAD_REQUEST)?;
    let decoder = png::Decoder::new(std::io::Cursor::new(&bytes));
    let reader = decoder
        .read_info()
        .map_err(|_| Code::UNPROCESSABLE_ENTITY)?;
    let (w, h) = reader.info().size();
    if u64::from(w) * u64::from(h) > 20_000_000 || bytes.len() > 10 * 1024 * 1024 {
        return Err(Code::PAYLOAD_TOO_LARGE);
    }
    drop(reader);
    Ok(bytes)
}
async fn upload(State(s): State<Shared>, h: HeaderMap, Json(f): Json<File>) -> Reply {
    let mut d = s.lock().unwrap();
    let (owner, _, files) = d.auth(&h)?;
    if !files {
        return Err(Code::FORBIDDEN);
    }
    if d.files.len() >= 12 {
        return Err(Code::TOO_MANY_REQUESTS);
    }
    let key = id();
    d.files
        .insert(key.clone(), (owner, Instant::now(), decode(&f.data)?));
    Ok(Json(json!({"id":key})))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    prompt: String,
    #[serde(default)]
    refs: Vec<String>,
    #[serde(default)]
    file_ids: Vec<String>,
}
async fn gate(
    State(s): State<Shared>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Result<axum::response::Response, Code> {
    if req.headers().contains_key("origin") {
        return Err(Code::FORBIDDEN);
    }
    if !matches!(req.uri().path(), "/v1/pair" | "/v1/health") {
        s.lock().unwrap().auth(req.headers())?;
    }
    let mut res = next.run(req).await;
    res.headers_mut().insert(
        "cache-control",
        axum::http::HeaderValue::from_static("no-store"),
    );
    Ok(res)
}
async fn submit(
    State(s): State<Shared>,
    h: HeaderMap,
    uri: axum::http::Uri,
    Json(p): Json<Input>,
) -> Result<(Code, Json<Value>), Code> {
    let key = enqueue(&s, &h, uri.path().ends_with("/generations"), p)?;
    if uri.query() == Some("wait=true") {
        for _ in 0..240 {
            let value = snapshot(&s, &h, &key, false)?;
            if !matches!(value.0["status"].as_str(), Some("queued" | "running")) {
                return Ok((Code::OK, value));
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
    Ok((Code::ACCEPTED, Json(json!({"id":key}))))
}
fn enqueue(s: &Shared, h: &HeaderMap, generate: bool, p: Input) -> Result<String, Code> {
    let mut d = s.lock().unwrap();
    let (owner, images, files) = d.auth(h)?;
    let n = p.refs.len() + p.file_ids.len();
    if generate && !images || n > 0 && !files {
        return Err(Code::FORBIDDEN);
    }
    if p.prompt.trim().is_empty() || p.prompt.len() > 128 * 1024 || n > 8 {
        return Err(Code::BAD_REQUEST);
    }
    if d.jobs
        .values()
        .filter(|j| j.owner == owner && j.active())
        .count()
        >= 4
    {
        return Err(Code::TOO_MANY_REQUESTS);
    }
    if d.jobs.len() >= 32 {
        let oldest = d
            .jobs
            .iter()
            .filter(|(_, j)| !j.active())
            .min_by_key(|(_, j)| j.changed)
            .map(|(k, _)| k.clone())
            .ok_or(Code::TOO_MANY_REQUESTS)?;
        d.jobs.remove(&oldest);
    }
    let mut refs = p
        .refs
        .iter()
        .map(|r| decode(r))
        .collect::<Result<Vec<_>, _>>()?;
    for f in p.file_ids {
        refs.push(
            d.files
                .get(&f)
                .filter(|x| x.0 == owner)
                .ok_or(Code::NOT_FOUND)?
                .2
                .clone(),
        )
    }
    if refs.iter().map(Vec::len).sum::<usize>() > 16 * 1024 * 1024 {
        return Err(Code::PAYLOAD_TOO_LARGE);
    }
    let key = id();
    let (cancel, rx) = watch::channel(false);
    d.queue
        .try_send(Work {
            key: key.clone(),
            input: Request {
                prompt: p.prompt,
                images: refs,
                generate,
            },
            cancel: rx,
        })
        .map_err(|_| Code::TOO_MANY_REQUESTS)?;
    d.jobs.insert(
        key.clone(),
        Job {
            owner,
            status: "queued",
            result: None,
            error: None,
            changed: Instant::now(),
            cancel,
        },
    );
    Ok(key)
}
fn snapshot(s: &Shared, h: &HeaderMap, key: &str, stop: bool) -> Reply {
    let mut d = s.lock().unwrap();
    let (owner, _, _) = d.auth(h)?;
    let j = d
        .jobs
        .get_mut(key)
        .filter(|j| j.owner == owner)
        .ok_or(Code::NOT_FOUND)?;
    if stop && j.active() {
        j.stop()
    }
    Ok(Json(
        json!({"id":key,"status":j.status,"result":j.result,"error":j.error}),
    ))
}
async fn read(State(s): State<Shared>, h: HeaderMap, Path(k): Path<String>) -> Reply {
    snapshot(&s, &h, &k, false)
}
async fn cancel(State(s): State<Shared>, h: HeaderMap, Path(k): Path<String>) -> Reply {
    snapshot(&s, &h, &k, true)
}
async fn events(
    State(s): State<Shared>,
    h: HeaderMap,
    Path(k): Path<String>,
) -> Result<impl axum::response::IntoResponse, Code> {
    let _ = snapshot(&s, &h, &k, false)?;
    Ok(Sse::new(async_stream::stream!{
 let mut last=String::new();
 while let Ok(Json(v))=snapshot(&s,&h,&k,false){
 let status=v["status"].as_str().unwrap().to_owned();
 if status!=last{yield Ok::<_,std::convert::Infallible>(Event::default().data(v.to_string()));last=status;}
 if !matches!(last.as_str(),"queued"|"running"){break}
 tokio::time::sleep(Duration::from_millis(300)).await;
 }
 }).keep_alive(KeepAlive::default()))
}
