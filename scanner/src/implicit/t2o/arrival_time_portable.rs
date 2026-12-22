//! Arrival times where the kernel records none: the time each datagram is read.

use std::net::SocketAddr;
use std::time::SystemTime;

use tokio::net::UdpSocket;

/// Nothing to set: the socket records no receive times
pub fn record_arrival_times(_socket: &UdpSocket) -> std::io::Result<()> {
    Ok(())
}

/// Receives one datagram into `bytes`: its length, its sender, and now. Cancel safe.
pub async fn recv_with_arrival_time(
    socket: &UdpSocket,
    bytes: &mut [u8],
) -> std::io::Result<(usize, SocketAddr, SystemTime)> {
    let (len, from) = socket.recv_from(bytes).await?;
    Ok((len, from, SystemTime::now()))
}
