use super::*;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use serde_json::{Value, json};
use tower::ServiceExt;
struct Test;
#[tokio::test]
#[ignore = "interactive loopback echo server for client integration tests"]
async fn fixture() -> Result<()> {
    use std::io::Write;
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let dir = tempfile::tempdir()?;
    let (config, pin) = tls(dir.path(), None).await?;
    assert_eq!(pin, tls(dir.path(), None).await?.1);
    let (s, r) = api::create(rusqlite::Connection::open_in_memory()?, Test)?;
    serve(TcpListener::bind((Ipv4Addr::LOCALHOST, 18741))?, config, r)?;
    let mut file = tempfile::Builder::new()
        .prefix("ai-gateway-integration")
        .suffix(".txt")
        .rand_bytes(0)
        .tempfile()?;
    let code = s.lock().unwrap().issue();
    write!(file, "https://127.0.0.1:18741#{pin}#{code}")?;
    file.flush()?;
    tokio::time::sleep(std::time::Duration::from_secs(300)).await;
    Ok(())
}
impl provider::Provider for Test {
    async fn run(&self, r: provider::Request) -> Result<String> {
        if r.prompt == "wait" {
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        }
        Ok(r.prompt)
    }
}
async fn call(r: &Router, method: &str, url: &str, t: &str, p: Value, status: u16) -> Value {
    let req = Request::builder()
        .method(method)
        .uri(url)
        .header("Authorization", format!("Bearer {t}"))
        .header("Content-Type", "application/json")
        .body(Body::from(p.to_string()))
        .unwrap();
    let resp = r.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), status, "{method} {url}");
    let body = to_bytes(resp.into_body(), 32 << 20).await.unwrap();
    serde_json::from_slice(&body).unwrap_or_default()
}
async fn pair(s: &api::Shared, r: &Router) -> String {
    let code = s.lock().unwrap().issue();
    let p = json!({"name":"Test","code":code});
    let v = call(r, "POST", "/v1/pair", "", p.clone(), 200).await;
    call(r, "POST", "/v1/pair", "", p, 401).await;
    v["token"].as_str().unwrap().into()
}
#[tokio::test]
async fn isolation() -> Result<()> {
    let (s, r) = api::create(rusqlite::Connection::open_in_memory()?, Test)?;
    let a = pair(&s, &r).await;
    let b = pair(&s, &r).await;
    let v = call(
        &r,
        "POST",
        "/v1/responses",
        &a,
        json!({"prompt":"wait"}),
        202,
    )
    .await;
    let url = format!("/v1/jobs/{}", v["id"].as_str().unwrap());
    for m in ["GET", "DELETE"] {
        call(&r, m, &url, &b, Value::Null, 404).await;
    }
    assert_eq!(
        call(&r, "DELETE", &url, &a, Value::Null, 200).await["status"],
        "cancelled"
    );
    call(
        &r,
        "POST",
        "/v1/responses",
        &a,
        json!({"prompt":"x","command":"whoami"}),
        422,
    )
    .await;
    s.lock().unwrap().revoke(&api::hash(a.as_bytes()))?;
    call(&r, "GET", &url, &a, Value::Null, 401).await;
    s.lock().unwrap().pause();
    call(&r, "GET", "/v1/models", &b, Value::Null, 503).await;
    Ok(())
}
#[tokio::test]
#[ignore = "uses the signed-in Codex account"]
async fn live() -> Result<()> {
    let (s, r) = api::create(rusqlite::Connection::open_in_memory()?, provider::Codex)?;
    let token = pair(&s, &r).await;
    let mut refs = vec![];
    for (path, prompt) in [
        ("responses", "Reply with exactly GATEWAY_OK"),
        (
            "images/generations",
            "A single blue square centered on a plain white background",
        ),
        ("responses", "What color is the square? Answer one word."),
    ] {
        let v = call(
            &r,
            "POST",
            &format!("/v1/{path}"),
            &token,
            json!({"prompt":prompt,"refs":refs}),
            202,
        )
        .await;
        let url = format!("/v1/jobs/{}", v["id"].as_str().unwrap());
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            let v = call(&r, "GET", &url, &token, Value::Null, 200).await;
            match v["status"].as_str().unwrap() {
                "queued" | "running" => continue,
                "completed" => {
                    let out = v["result"].as_str().unwrap();
                    if path == "responses" {
                        println!("{out}");
                        assert!(out.to_lowercase().contains(if refs.is_empty() {
                            "gateway_ok"
                        } else {
                            "blue"
                        }))
                    } else {
                        assert!(out.starts_with("iVBOR"));
                        println!("PNG {} characters", out.len());
                        refs.push(out.to_owned())
                    }
                    break;
                }
                _ => panic!("{v}"),
            }
        }
    }
    Ok(())
}
#[tokio::test]
async fn limits_and_files() -> Result<()> {
    let (s, r) = api::create(rusqlite::Connection::open_in_memory()?, Test)?;
    let a = pair(&s, &r).await;
    let b = pair(&s, &r).await;
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let file = call(&r, "POST", "/v1/files", &a, json!({"data":png}), 200).await;
    let p = json!({"prompt":"ok","file_ids":[file["id"]]});
    call(&r, "POST", "/v1/responses", &b, p.clone(), 404).await;
    let response = call(&r, "POST", "/v1/responses?wait=true", &a, p.clone(), 200).await;
    assert_eq!(response["result"], "ok");
    s.lock()
        .unwrap()
        .db
        .execute("UPDATE clients SET images=0,files=0", [])?;
    call(&r, "POST", "/v1/responses", &a, p, 403).await;
    call(
        &r,
        "POST",
        "/v1/images/generations",
        &a,
        json!({"prompt":"x"}),
        403,
    )
    .await;
    for status in [202, 202, 202, 202, 429] {
        call(
            &r,
            "POST",
            "/v1/responses",
            &a,
            json!({"prompt":"wait"}),
            status,
        )
        .await;
    }
    s.lock().unwrap().pause();
    assert_eq!(s.lock().unwrap().counts(), (0, 0));
    Ok(())
}
#[test]
#[ignore = "requires a Windows Private default connection"]
fn private_interface() {
    assert!(network::private(&address().expect("private adapter")));
}
