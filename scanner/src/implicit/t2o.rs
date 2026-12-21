//! Stage 3, T->O: the inputs, always as bytes. The caller passes every packet to
//! [`accept_t2o_packet`] and keeps the deadline: [`input_timeout`] after the last accepted packet,
//! or [`FIRST_PACKET_GRACE`] if longer before the first. Nothing here keeps state.

use std::io::Cursor;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::{Duration, SystemTime};

use binrw::BinRead;
use tokio::net::UdpSocket;

use eipscanne_rs::cip::connection_manager::parameters::{
    ConnectionSizeType, RealTimeFormat, TransportClass, connected_data_header_len,
};
use eipscanne_rs::cip::io_data::CipIoData;
use eipscanne_rs::cip::message::data::CipDataOpt;
use eipscanne_rs::cip::types::CipUdint;
use eipscanne_rs::eip::io_packet::{EnIpIoPacket, SequencedAddress};

use crate::error::{Error, Result};
use crate::implicit::connection::{ImplicitConnection, data_len_matches_connection, data_size};

#[cfg(target_os = "linux")]
#[path = "t2o/arrival_time_linux.rs"]
mod arrival_time;
#[cfg(not(target_os = "linux"))]
#[path = "t2o/arrival_time_portable.rs"]
mod arrival_time;

/// The largest UDP payload, so no packet is cut short
const MAX_UDP_PAYLOAD: usize = 65_535;

/// Binds the I/O socket to UDP `port` on every interface, before the Forward_Open: adapters send
/// as soon as they reply. One socket carries both directions: the adapter sends the inputs to this
/// host on `port` (2222 unless the Forward_Open names another), and the outputs leave from it.
/// On Linux the kernel records when each packet arrives.
pub async fn bind_io_socket(port: u16) -> Result<UdpSocket> {
    let socket = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port)).await?;
    arrival_time::record_arrival_times(&socket)?;
    tracing::debug!(local = %socket.local_addr()?, "I/O socket bound");
    Ok(socket)
}

/// Receives one I/O packet and its sender. Cancel safe.
pub async fn recv_io_packet(socket: &UdpSocket) -> Result<(EnIpIoPacket, SocketAddr)> {
    let (packet, from, _) = recv_io_packet_timestamped(socket).await?;
    Ok((packet, from))
}

/// Receives one I/O packet, its sender, and when it arrived: the kernel's receive time on Linux,
/// else (or on a socket not from [`bind_io_socket`]) the time it was read. Cancel safe.
pub async fn recv_io_packet_timestamped(
    socket: &UdpSocket,
) -> Result<(EnIpIoPacket, SocketAddr, SystemTime)> {
    let mut bytes = vec![0u8; MAX_UDP_PAYLOAD];
    let (len, from, arrived_at): (usize, SocketAddr, SystemTime) =
        arrival_time::recv_with_arrival_time(socket, &mut bytes).await?;
    bytes.truncate(len);

    let packet = EnIpIoPacket::read(&mut Cursor::new(&bytes))?;
    Ok((packet, from, arrived_at))
}

/// The least time the adapter gets for its first packet
pub const FIRST_PACKET_GRACE: Duration = Duration::from_secs(10);
/// The smallest allowed sequence number gap
const MIN_ALLOWED_SEQUENCE_GAP: u32 = 16;

/// Screens a packet of `connection` from `from`, given the last accepted encapsulation sequence
/// number (`None` before the first). Returns its Sequenced Address and Connected Data Item, or
/// `Error::UnexpectedPacket` saying why it was discarded (`Error::Parse` if the data does not
/// decode).
pub fn accept_t2o_packet(
    connection: &ImplicitConnection,
    packet: &EnIpIoPacket,
    from: SocketAddr,
    last_sequence_number: Option<CipUdint>,
) -> Result<(SequencedAddress, CipIoData)> {
    // 1. It is for this connection
    let address: SequencedAddress = packet.sequenced_address;
    if address.connection_id != connection.response.t2o_network_connection_id {
        return Err(Error::UnexpectedPacket(format!(
            "packet for another connection ({:#010x})",
            address.connection_id
        )));
    }

    // 2. It comes from the adapter (whatever port it chose)
    if from.ip() != IpAddr::V4(connection.target_ip) {
        return Err(Error::UnexpectedPacket(format!(
            "packet from {from}, not the adapter"
        )));
    }

    // 3. It is newer than the last accepted one (distance modulo 2^32 in 1..2^31), by at most
    //    the timeout multiplier plus one (never under 16). Any first number is accepted
    if let Some(last) = last_sequence_number {
        let received: CipUdint = address.encapsulation_sequence_number;
        let distance: u32 = received.wrapping_sub(last);
        if distance == 0 || distance >= 1 << 31 {
            return Err(Error::UnexpectedPacket(format!(
                "stale sequence number {received} (last accepted {last})"
            )));
        }
        // The timeout multiplier as a factor: 4, 8, ... 512
        let multiplier: u32 = connection
            .request
            .connection_timeout_multiplier
            .multiplier();
        let allowed: u32 = MIN_ALLOWED_SEQUENCE_GAP.max(multiplier.saturating_add(1));
        if distance > allowed {
            return Err(Error::UnexpectedPacket(format!(
                "sequence number {received} is more than {allowed} ahead of the last accepted {last}"
            )));
        }
    }

    // 4. Its data has the agreed size and decodes in this direction's shape
    let CipDataOpt::Raw(bytes) = &packet.connected_data else {
        return Err(Error::UnexpectedPacket(
            "packet whose Connected Data Item is not raw".to_string(),
        ));
    };
    let transport_class: TransportClass =
        connection.request.transport_type_trigger.transport_class();
    let real_time_format: RealTimeFormat = connection.t2o_real_time_format;
    let (expected, size_type): (u16, ConnectionSizeType) = data_size(
        &connection.request.t2o_network_connection_parameters,
        transport_class,
        real_time_format,
    );
    // The sequence count and header precede the data
    let overhead = usize::from(connected_data_header_len(transport_class, real_time_format));
    let data_len = bytes.len().saturating_sub(overhead);
    if bytes.len() < overhead || !data_len_matches_connection(data_len, expected, size_type) {
        return Err(Error::UnexpectedPacket(format!(
            "{data_len} input bytes, the connection carries {expected}"
        )));
    }
    // A Connected Data Item's length is a 16-bit field on the wire
    let inputs = CipIoData::read_le_args(
        &mut Cursor::new(bytes),
        (bytes.len() as u16, transport_class, real_time_format),
    )?;

    Ok((address, inputs))
}

/// How long the inputs may stop before the connection times out: the timeout multiplier times
/// the T->O actual packet interval
pub fn input_timeout(connection: &ImplicitConnection) -> Duration {
    // The timeout multiplier as a factor: 4, 8, ... 512
    let multiplier: u32 = connection
        .request
        .connection_timeout_multiplier
        .multiplier();
    // x512 on a 10 s interval overflows 32-bit microseconds
    Duration::from_micros(
        u64::from(multiplier) * u64::from(connection.response.t2o_actual_packet_interval),
    )
}

#[cfg(test)]
mod tests {
    use bilge::prelude::u2;

    use eipscanne_rs::cip::connection_manager::parameters::{
        ConnectionSizeType, ConnectionTimeoutMultiplier, RealTimeFormat,
    };
    use eipscanne_rs::cip::io_data::{OutputControlHeader, RunOrIdle};
    use eipscanne_rs::cip::types::CipUint;

    use crate::implicit::connection::test_support::{
        T2O_NETWORK_CONNECTION_ID, TARGET_IP, sample_connection, standard_parameters,
    };
    use crate::implicit::o2t::send_io_packet;

    use super::*;

    /// Where the adapter sends from (the port is its choice)
    fn from_adapter() -> SocketAddr {
        SocketAddr::V4(SocketAddrV4::new(TARGET_IP, 2222))
    }

    /// An input packet of the sample connection, as the wire delivers it: the data raw
    fn input_packet(sequence_number: CipUdint, count: CipUint, data: &[u8]) -> EnIpIoPacket {
        let mut bytes = count.to_le_bytes().to_vec();
        bytes.extend_from_slice(data);
        EnIpIoPacket::new(
            T2O_NETWORK_CONNECTION_ID,
            sequence_number,
            CipDataOpt::Raw(bytes),
        )
    }

    /// Accepts a 32-byte input packet numbered `received` after one numbered `last`
    fn accept_after(
        connection: &ImplicitConnection,
        last: CipUdint,
        received: CipUdint,
    ) -> Result<(SequencedAddress, CipIoData)> {
        accept_t2o_packet(
            connection,
            &input_packet(received, 1, &[0; 32]),
            from_adapter(),
            Some(last),
        )
    }

    /// Why a packet numbered `received` after one numbered `last` is discarded
    fn discarded_after(
        connection: &ImplicitConnection,
        last: CipUdint,
        received: CipUdint,
    ) -> String {
        accept_after(connection, last, received)
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn inputs_are_read_in_the_shape_of_the_connection() {
        // Modeless and fixed: any first sequence number, any adapter port
        let data: Vec<u8> = (0..32).rev().collect();
        let any_port = SocketAddr::V4(SocketAddrV4::new(TARGET_IP, 49152));
        let (address, inputs) = accept_t2o_packet(
            &sample_connection(),
            &input_packet(0xdead_beef, 7, &data),
            any_port,
            None,
        )
        .unwrap();
        assert_eq!(
            address,
            SequencedAddress {
                connection_id: T2O_NETWORK_CONNECTION_ID,
                encapsulation_sequence_number: 0xdead_beef,
            }
        );
        assert_eq!(
            inputs,
            CipIoData {
                cip_sequence_count: Some(7),
                output_control_header: None,
                data: CipDataOpt::Raw(data),
            }
        );

        // Variable: the data may be shorter
        let mut variable = sample_connection();
        variable.request.t2o_network_connection_parameters =
            standard_parameters(34, ConnectionSizeType::Variable);
        let (_, inputs) = accept_t2o_packet(
            &variable,
            &input_packet(1, 1, &[7; 3]),
            from_adapter(),
            None,
        )
        .unwrap();
        assert_eq!(inputs.data, CipDataOpt::Raw(vec![7; 3]));

        // A 32-bit header: the same 32 bytes of data behind it
        let mut header = sample_connection();
        header.t2o_real_time_format = RealTimeFormat::Header32Bit;
        header.request.t2o_network_connection_parameters =
            standard_parameters(38, ConnectionSizeType::Fixed);
        let idle_header = OutputControlHeader::builder()
            .run_or_idle(RunOrIdle::Idle)
            .claim_output_ownership(false)
            .ready_for_ownership_of_outputs(u2::new(0))
            .build();
        let mut bytes = u32::from(idle_header).to_le_bytes().to_vec();
        bytes.extend_from_slice(&[0; 32]);
        let (_, inputs) =
            accept_t2o_packet(&header, &input_packet(1, 1, &bytes), from_adapter(), None).unwrap();
        assert_eq!(
            inputs,
            CipIoData {
                cip_sequence_count: Some(1),
                output_control_header: Some(idle_header),
                data: CipDataOpt::Raw(vec![0; 32]),
            }
        );
    }

    #[test]
    fn foreign_and_malformed_packets_are_discarded() {
        let stranger = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(172, 28, 0, 99), 2222));
        let cases = [
            (
                EnIpIoPacket::new(
                    T2O_NETWORK_CONNECTION_ID + 1,
                    1,
                    CipDataOpt::Raw(vec![0; 34]),
                ),
                from_adapter(),
                "packet for another connection (0x12345679)",
            ),
            (
                input_packet(1, 1, &[0; 32]),
                stranger,
                "packet from 172.28.0.99:2222, not the adapter",
            ),
            (
                input_packet(1, 1, &[0; 31]),
                from_adapter(),
                "31 input bytes, the connection carries 32",
            ),
            (
                input_packet(1, 1, &[0; 33]),
                from_adapter(),
                "33 input bytes, the connection carries 32",
            ),
            // Not even a sequence count
            (
                EnIpIoPacket::new(T2O_NETWORK_CONNECTION_ID, 1, CipDataOpt::Raw(vec![0])),
                from_adapter(),
                "0 input bytes, the connection carries 32",
            ),
        ];

        for (packet, from, reason) in cases {
            assert_eq!(
                accept_t2o_packet(&sample_connection(), &packet, from, None)
                    .unwrap_err()
                    .to_string(),
                format!("unexpected packet: {reason}")
            );
        }
    }

    #[test]
    fn sequence_numbers_move_forward_within_the_allowed_gap() {
        let connection = sample_connection();

        // Repeated, older, or back across the rollover: stale
        for (last, received) in [(10, 10), (10, 9), (1, CipUdint::MAX)] {
            assert_eq!(
                discarded_after(&connection, last, received),
                format!(
                    "unexpected packet: stale sequence number {received} (last accepted {last})"
                )
            );
        }
        assert!(accept_after(&connection, CipUdint::MAX, 0).is_ok());

        // x4 is below the floor of 16
        assert!(accept_after(&connection, 100, 116).is_ok());
        assert_eq!(
            discarded_after(&connection, 116, 133),
            "unexpected packet: sequence number 133 is more than 16 ahead of the last accepted 116"
        );

        // x512 allows the multiplier plus one
        let mut large = sample_connection();
        large.request.connection_timeout_multiplier = ConnectionTimeoutMultiplier::X512;
        assert!(accept_after(&large, 1000, 1513).is_ok());
        assert_eq!(
            discarded_after(&large, 1513, 2027),
            "unexpected packet: sequence number 2027 is more than 513 ahead of the last accepted 1513"
        );
    }

    #[test]
    fn timeout_is_the_multiplier_times_the_interval() {
        // x4 on a 1 s interval
        let mut connection = sample_connection();
        assert_eq!(input_timeout(&connection), Duration::from_secs(4));

        // The largest multiplier and interval do not overflow
        connection.request.connection_timeout_multiplier = ConnectionTimeoutMultiplier::X512;
        connection.response.t2o_actual_packet_interval = 10_000_000;
        assert_eq!(input_timeout(&connection), Duration::from_secs(5120));
    }

    // Elsewhere the arrival time is the time the packet is read
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn packets_carry_their_arrival_time() {
        let socket = bind_io_socket(0).await.unwrap();
        let port = socket.local_addr().unwrap().port();
        let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let sent = input_packet(1, 1, &[0; 32]);
        send_io_packet(&sender, &sent, SocketAddrV4::new(Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();

        // The packet waits in the socket buffer
        tokio::time::sleep(Duration::from_millis(50)).await;
        let (packet, from, arrived_at) = recv_io_packet_timestamped(&socket).await.unwrap();
        assert_eq!(packet.connected_data, sent.connected_data);
        assert_eq!(from, sender.local_addr().unwrap());
        let waited = SystemTime::now().duration_since(arrived_at).unwrap();
        assert!(waited >= Duration::from_millis(50), "waited {waited:?}");
    }
}
