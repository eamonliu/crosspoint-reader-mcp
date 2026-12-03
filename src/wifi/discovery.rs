use super::HOST;
use if_addrs::IfAddr;
use std::{
    collections::HashSet,
    io,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    time::Duration,
};
use tokio::{net::UdpSocket, time::timeout};

const DISCOVERY_PORT: u16 = 8134;
const MAX_READERS: usize = 16;
const BROADCAST_WAIT: Duration = Duration::from_millis(650);

pub(super) async fn addresses() -> Vec<SocketAddr> {
    let (mdns, broadcast) = tokio::join!(
        timeout(Duration::from_millis(3500), lookup_reader()),
        broadcast_addresses(),
    );
    let mut seen = HashSet::new();
    mdns.ok()
        .and_then(Result::ok)
        .unwrap_or_default()
        .into_iter()
        .chain(broadcast)
        .filter(|address| address.is_ipv4() && seen.insert(*address))
        .take(MAX_READERS)
        .collect()
}

async fn broadcast_addresses() -> Vec<SocketAddr> {
    let interfaces = tokio::task::spawn_blocking(if_addrs::get_if_addrs).await;
    let Ok(Ok(interfaces)) = interfaces else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let queries = interfaces.into_iter().filter_map(|interface| {
        if !interface.is_oper_up() || interface.is_p2p() {
            return None;
        }
        let IfAddr::V4(address) = interface.addr else {
            return None;
        };
        let broadcast = address.broadcast?;
        // Point-to-point and /31 or /32 interfaces have no usable directed broadcast.
        if address.ip.is_loopback()
            || address.prefixlen >= 31
            || !seen.insert((address.ip, broadcast))
        {
            return None;
        }
        Some(async move {
            let socket = UdpSocket::bind((address.ip, 0)).await?;
            socket.set_broadcast(true)?;
            let target = SocketAddrV4::new(broadcast, DISCOVERY_PORT);
            collect_replies(&socket, target, address.netmask).await
        })
    });
    futures_util::future::join_all(queries)
        .await
        .into_iter()
        .filter_map(Result::ok)
        .flatten()
        .collect()
}

async fn collect_replies(
    socket: &UdpSocket,
    target: SocketAddrV4,
    netmask: Ipv4Addr,
) -> io::Result<HashSet<SocketAddr>> {
    let SocketAddr::V4(local) = socket.local_addr()? else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    socket.send_to(b"hello", target).await?;
    let mut addresses = HashSet::new();
    let mut packet = [0; 256];
    let mask = u32::from(netmask);
    let subnet = u32::from(*local.ip()) & mask;
    let _ = timeout(BROADCAST_WAIT, async {
        while let Ok((len, SocketAddr::V4(from))) = socket.recv_from(&mut packet).await {
            let ip = *from.ip();
            let reply = packet[..len].trim_ascii();
            if from.port() == target.port()
                && !ip.is_unspecified()
                && !ip.is_multicast()
                && (u32::from(ip) & mask) == subnet
                && reply.starts_with(b"crosspoint (on ")
                && reply.ends_with(b");81")
                && addresses.insert(SocketAddr::from((ip, 80)))
                && addresses.len() == MAX_READERS
            {
                break;
            }
        }
    })
    .await;
    Ok(addresses)
}

#[cfg(unix)]
async fn lookup_reader() -> std::io::Result<Vec<SocketAddr>> {
    tokio::task::spawn_blocking(|| {
        use std::{ffi::CString, net::Ipv4Addr, ptr};

        struct AddrInfo(*mut libc::addrinfo);
        impl Drop for AddrInfo {
            fn drop(&mut self) {
                // SAFETY: This list was returned by a successful getaddrinfo call.
                unsafe { libc::freeaddrinfo(self.0) };
            }
        }

        // CrossPoint advertises IPv4. A dual-stack lookup may wait for an AAAA record
        // until the discovery deadline, even after the IPv4 response has arrived.
        let hostname = CString::new(HOST).expect("valid reader hostname");
        // SAFETY: All other addrinfo fields are optional and must be zero-initialized.
        let mut hints: libc::addrinfo = unsafe { std::mem::zeroed() };
        hints.ai_family = libc::AF_INET;
        hints.ai_socktype = libc::SOCK_STREAM;
        let mut list = ptr::null_mut();
        // SAFETY: The name is NUL-terminated, hints are initialized, and list is writable.
        let code = unsafe { libc::getaddrinfo(hostname.as_ptr(), ptr::null(), &hints, &mut list) };
        if code != 0 || list.is_null() {
            return Vec::new();
        }
        let list = AddrInfo(list);
        let mut addresses = Vec::new();
        let mut current = list.0;
        // SAFETY: The list remains live until AddrInfo drops. AF_INET entries contain sockaddr_in.
        while let Some(entry) = unsafe { current.as_ref() } {
            if entry.ai_family == libc::AF_INET
                && entry.ai_addrlen as usize >= std::mem::size_of::<libc::sockaddr_in>()
                && let Some(addr) = unsafe { entry.ai_addr.cast::<libc::sockaddr_in>().as_ref() }
            {
                let ip = Ipv4Addr::from(addr.sin_addr.s_addr.to_ne_bytes());
                addresses.push(SocketAddr::from((ip, 80)));
            }
            current = entry.ai_next;
        }
        addresses
    })
    .await
    .map_err(std::io::Error::other)
}

#[cfg(not(unix))]
async fn lookup_reader() -> std::io::Result<Vec<SocketAddr>> {
    Ok(tokio::net::lookup_host((HOST, 80)).await?.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn broadcast_uses_the_sender_of_a_crosspoint_reply_as_the_http_candidate() {
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let SocketAddr::V4(target) = server.local_addr().unwrap() else {
            unreachable!()
        };
        let receive = async {
            let mut request = [0; 16];
            let (length, client) = server.recv_from(&mut request).await.unwrap();
            assert_eq!(&request[..length], b"hello");
            server.send_to(b"another service", client).await.unwrap();
            for _ in 0..2 {
                server
                    .send_to(b"crosspoint (on reader);81", client)
                    .await
                    .unwrap();
            }
        };
        let (addresses, ()) = tokio::join!(
            collect_replies(&client, target, Ipv4Addr::new(255, 0, 0, 0)),
            receive,
        );
        assert_eq!(
            addresses.unwrap(),
            HashSet::from([SocketAddr::from((Ipv4Addr::LOCALHOST, 80))])
        );
    }
}
