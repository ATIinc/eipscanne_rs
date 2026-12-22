//! Arrival times from the kernel: `SO_TIMESTAMPNS` stamps each datagram on `CLOCK_REALTIME`.

use std::io::IoSliceMut;
use std::net::{SocketAddr, SocketAddrV4};
use std::os::fd::AsRawFd;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nix::sys::socket::{
    ControlMessageOwned, MsgFlags, SockaddrIn, recvmsg, setsockopt, sockopt::ReceiveTimestampns,
};
use nix::sys::time::TimeSpec;
use tokio::io::Interest;
use tokio::net::UdpSocket;

/// Has the kernel stamp each datagram `socket` receives
pub fn record_arrival_times(socket: &UdpSocket) -> std::io::Result<()> {
    Ok(setsockopt(socket, ReceiveTimestampns, &true)?)
}

/// Receives one datagram into `bytes`: its length, its sender, and the kernel's receive time (now
/// if the socket records none). Cancel safe.
pub async fn recv_with_arrival_time(
    socket: &UdpSocket,
    bytes: &mut [u8],
) -> std::io::Result<(usize, SocketAddr, SystemTime)> {
    let mut control: Vec<u8> = nix::cmsg_space!(TimeSpec);
    let (len, from, arrived_at): (usize, SocketAddrV4, Option<SystemTime>) = socket
        .async_io(Interest::READABLE, || {
            let mut iov = [IoSliceMut::new(bytes)];
            let message = recvmsg::<SockaddrIn>(
                socket.as_raw_fd(),
                &mut iov,
                Some(&mut control),
                MsgFlags::empty(),
            )?;
            let from = message
                .address
                .ok_or_else(|| std::io::Error::other("a datagram without a sender"))?;
            let arrived_at = message
                .cmsgs()
                .into_iter()
                .flatten()
                .find_map(|control_message| match control_message {
                    ControlMessageOwned::ScmTimestampns(time) => {
                        Some(UNIX_EPOCH + Duration::from(time))
                    }
                    _ => None,
                });
            Ok((message.bytes, SocketAddrV4::from(from), arrived_at))
        })
        .await?;
    Ok((
        len,
        SocketAddr::V4(from),
        arrived_at.unwrap_or_else(SystemTime::now),
    ))
}
