use axum::{
    extract::{ConnectInfo, Request, State},
    http::StatusCode,
    middleware::Next,
    response::Response,
};
use std::net::{Ipv4Addr, SocketAddr};
use windows::Win32::{Networking::NetworkListManager::*, System::Com::*};

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}
// A private IP alone says nothing about the Windows network category.
fn trusted(host: Ipv4Addr, peer: Ipv4Addr) -> Option<bool> {
    let adapter = if_addrs::get_if_addrs()
        .ok()?
        .into_iter()
        .find(|i| i.ip() == host)?;
    let if_addrs::IfAddr::V4(v4) = adapter.addr else {
        return None;
    };
    if !peer.is_private()
        || v4.prefixlen == 0
        || host.to_bits() & v4.netmask.to_bits() != peer.to_bits() & v4.netmask.to_bits()
    {
        return Some(false);
    }
    let name = adapter.adapter_name.trim_matches(['{', '}']);
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
        let _apt = Apartment;
        let mgr: INetworkListManager =
            CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL).ok()?;
        let list = mgr.GetNetworkConnections().ok()?;
        loop {
            let mut entry = [None];
            list.Next(&mut entry, None).ok()?;
            let conn = entry[0].take()?;
            if format!("{:?}", conn.GetAdapterId().ok()?).eq_ignore_ascii_case(name) {
                return Some(
                    conn.GetNetwork().ok()?.GetCategory().ok()? == NLM_NETWORK_CATEGORY_PRIVATE,
                );
            }
        }
    }
}
pub async fn filter(
    State(host): State<Ipv4Addr>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let SocketAddr::V4(peer) = addr else {
        return Err(StatusCode::FORBIDDEN);
    };
    let allowed = tokio::task::spawn_blocking(move || trusted(host, *peer.ip())).await;
    if !matches!(allowed, Ok(Some(true))) {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(next.run(req).await)
}
pub fn private(ip: &Ipv4Addr) -> bool {
    trusted(*ip, *ip) == Some(true)
}
