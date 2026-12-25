#![windows_subsystem = "windows"]
mod api;
mod network;
mod provider;
mod tray;
use anyhow::Result;
use axum_server::tls_rustls::{RustlsConfig, from_tcp_rustls};
use std::{
    fs,
    net::{Ipv4Addr, TcpListener, UdpSocket},
    path::Path,
    sync::Arc,
};
use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};
const PORT: u16 = 8741;
fn protect(data: &mut [u8], encrypt: bool) -> Result<Vec<u8>> {
    use std::ptr::{null, null_mut};
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_mut_ptr(),
    };
    unsafe {
        let mut out = std::mem::zeroed::<CRYPT_INTEGER_BLOB>();
        let ok = if encrypt {
            CryptProtectData(&input, null(), null(), null_mut(), null(), 1, &mut out)
        } else {
            CryptUnprotectData(&input, null_mut(), null(), null_mut(), null(), 1, &mut out)
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData.cast());
        Ok(v)
    }
}
fn address() -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("192.0.2.1:80").ok()?;
    match sock.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) if ip.is_private() => Some(ip),
        _ => None,
    }
}
async fn tls(dir: &Path, ip: Option<Ipv4Addr>) -> Result<(RustlsConfig, String)> {
    let path = dir.join("identity.dpapi");
    let (cert, key): (Vec<u8>, Vec<u8>) = if path.exists() {
        serde_json::from_slice(&protect(&mut fs::read(path)?, false)?)?
    } else {
        let mut names = vec!["localhost".to_owned(), "127.0.0.1".to_owned()];
        if let Some(ip) = ip {
            names.push(ip.to_string())
        }
        let c = rcgen::generate_simple_self_signed(names)?;
        let pair = (c.cert.der().to_vec(), c.signing_key.serialize_der());
        fs::write(path, protect(&mut serde_json::to_vec(&pair)?, true)?)?;
        pair
    };
    let pin = api::hash(&cert);
    Ok((RustlsConfig::from_der(vec![cert], key).await?, pin))
}
fn serve(listener: TcpListener, tls: RustlsConfig, router: axum::Router) -> Result<()> {
    listener.set_nonblocking(true)?;
    let server = from_tcp_rustls(listener, tls)?;
    tokio::spawn(async move {
        if let Err(e) = server
            .serve(router.into_make_service_with_connect_info::<std::net::SocketAddr>())
            .await
        {
            tray::message(&format!("Server stopped. {e}"));
            std::process::exit(1)
        }
    });
    Ok(())
}
async fn start() -> Result<()> {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let local = TcpListener::bind((Ipv4Addr::LOCALHOST, PORT))?;
    let dir = std::path::PathBuf::from(std::env::var("LOCALAPPDATA")?).join("AI Gateway");
    fs::create_dir_all(&dir)?;
    let ip = address().filter(network::private);
    let (tls, pin) = tls(&dir, ip).await?;
    let (s, router) = api::create(
        rusqlite::Connection::open(dir.join("gateway.sqlite"))?,
        provider::Codex,
    )?;
    serve(local, tls.clone(), router.clone())?;
    let mut discovery = None;
    if let Some(ip) = ip {
        serve(
            TcpListener::bind((ip, PORT))?,
            tls,
            router.layer(axum::middleware::from_fn_with_state(ip, network::filter)),
        )?;
        if let Ok(daemon) = mdns_sd::ServiceDaemon::new() {
            let _ = daemon.disable_interface(mdns_sd::IfKind::All);
            let _ = daemon.enable_interface(mdns_sd::IfKind::Addr(ip.into()));
            let name = std::env::var("COMPUTERNAME").unwrap_or("Gateway".into());
            if let Ok(service) = mdns_sd::ServiceInfo::new(
                "_ai-gateway._tcp.local.",
                &name,
                &format!("{name}.local."),
                std::net::IpAddr::V4(ip),
                PORT,
                None,
            ) {
                let _ = daemon.register(service);
            }
            discovery = Some(daemon);
        }
    }
    let result = tray::run(Arc::clone(&s), ip, &pin);
    s.lock().unwrap().pause();
    if let Some(d) = discovery {
        let _ = d.shutdown();
    }
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    result
}
#[tokio::main(worker_threads = 3)]
async fn main() {
    if let Err(e) = start().await {
        tray::message(&format!("Cannot start AI Gateway. {e:#}"));
    }
}

#[cfg(test)]
mod tests;
