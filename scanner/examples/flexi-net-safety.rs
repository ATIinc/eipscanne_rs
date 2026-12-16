//! Exchanges safe I/O with a SICK flexi-net over two CIP Safety connections, base format; `main`
//! is the five stages of `opener-implicit` in order. A safety connection carries safety data one
//! way only, so the safe inputs and the safe outputs are a connection each:
//!
//! | Connection | Safety data | Back the other way | Transport |
//! |---|---|---|---|
//! | inputs | T->O, checked by a `SafetyConsumer` | O->T Time Coordination | class 0, client |
//! | outputs | O->T, made by a `SafetyProducer` | T->O Time Coordination | class 0, server |
//!
//! Each Forward_Open's path is the electronic key, the configuration instance (or the device's
//! null instance), the two connection points with the null instance on the Time Coordination
//! side, and a Safety network segment naming both ends (UNIDs), the configuration the device must
//! run (SCID) and the timing of the safety checks.
//!
//! The outputs count like `flexi-net-implicit`'s; they go out Idle until the device has answered
//! the first ping. The inputs print once they arrive Run. The safety connection points, their
//! sizes and the null instance come from the device's Safety Designer configuration.
//!
//! This scanner is not a certified safety controller: the data is checked as CIP Safety
//! requires, but the example is a test of the protocol, not a safety function.
//!
//! `cargo run --example flexi-net-safety -- --host 172.31.19.210 --originator-ip 172.31.19.1
//! --null-instance <N> --input-point <N> --input-size <N> --output-point <N> --output-size <N>`

use std::io::Cursor;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use bilge::prelude::{u4, u7, u9};
use binrw::BinRead;
use clap::Parser;
use jiff::civil::{self, DateTime};
use tokio::net::UdpSocket;
use tokio::signal::ctrl_c;
use tokio::time::{interval, sleep_until};

use eipscanne_rs::cip::connection_manager::forward_open::ForwardOpenRequest;
use eipscanne_rs::cip::connection_manager::parameters::{
    ConnectionPriority, ConnectionSizeType, ConnectionTimeoutMultiplier, ConnectionType, Direction,
    NetworkConnectionParameters, PriorityTimeTick, ProductionTrigger, RealTimeFormat,
    RedundantOwner, StandardNetworkConnectionParameters, TransportClass, TransportTypeTrigger,
};
use eipscanne_rs::cip::connection_manager::shared::ConnectionTriad;
use eipscanne_rs::cip::io_data::RunOrIdle;
use eipscanne_rs::cip::message::data::CipDataOpt;
use eipscanne_rs::cip::object_ids::ASSEMBLY_CLASS_ID;
use eipscanne_rs::cip::path::{
    CipPath, ElectronicKey, LogicalPathSegment, LogicalSegmentType, MajorRevisionCompatibility,
    PathSegment,
};
use eipscanne_rs::cip::safety::consumer::SafetyConsumer;
use eipscanne_rs::cip::safety::identity::{
    SafetyConfigurationIdentifier, SafetyId, UniqueNodeIdentifier,
};
use eipscanne_rs::cip::safety::message::{DataMessage, TIME_COORDINATION_LEN};
use eipscanne_rs::cip::safety::producer::SafetyProducer;
use eipscanne_rs::cip::safety::reply::SafetyApplicationReply;
use eipscanne_rs::cip::safety::segment::{SafetyNetworkSegment, connection_parameters_crc};
use eipscanne_rs::cip::types::{CipUdint, CipUint, CipUsint};
use eipscanne_rs::eip::constants::{ETHERNET_IP_IO_UDP_PORT, ETHERNET_IP_TCP_PORT};
use eipscanne_rs::eip::io_packet::EnIpIoPacket;
use scanner::error::Error;
use scanner::implicit::connection::{ImplicitConnection, forward_close, forward_open_implicit};
use scanner::implicit::o2t::{build_o2t_packet, send_io_packet};
use scanner::implicit::t2o::{
    FIRST_PACKET_GRACE, accept_t2o_packet, bind_io_socket, input_timeout, recv_io_packet,
};
use scanner::session::{Session, SessionConfig};

/// Who this scanner is (the same as `flexi-net-implicit`); each connection has its own serial
/// number, which also makes this end's PID and CID differ between them
const ORIGINATOR_VENDOR_ID: u16 = 342;
const ORIGINATOR_SERIAL_NUMBER: u32 = 0x0001_2345;
const INPUT_CONNECTION_SERIAL_NUMBER: u16 = 1;
const OUTPUT_CONNECTION_SERIAL_NUMBER: u16 = 2;
/// The connection IDs on the packets the flexi-net sends: one per connection, easy to spot
const INPUT_T2O_NETWORK_CONNECTION_ID: u32 = 0x1234_5678;
const OUTPUT_T2O_NETWORK_CONNECTION_ID: u32 = 0x1234_5679;

/// The flexi-net's Identity object: a safety open's electronic key has no wildcards
const VENDOR_ID: CipUint = 808;
const DEVICE_TYPE: CipUint = 100;
const PRODUCT_CODE: CipUint = 11584;
const MAJOR_REVISION: CipUsint = 1;
const MINOR_REVISION: CipUsint = 1;

/// The flexi-net's Safety Network Number, which Safety Designer shows as 4D43_0404_A178. The
/// scanner is on the same network.
const SAFETY_NETWORK_NUMBER: DateTime = civil::date(2026, 2, 25).at(18, 43, 32, 344_000_000);
/// The configuration on the device (SCID): its CRC and when Safety Designer made it
const CONFIGURATION_CRC: CipUdint = 0x53E6_936A;
const CONFIGURATION_TIME_STAMP: DateTime = civil::date(2026, 12, 10).at(21, 6, 50, 170_000_000);

/// Productions per ping interval, the usual values for inputs and outputs
const INPUT_PING_INTERVAL_EXPECTED_PACKET_INTERVAL_MULTIPLIER: u16 = 100;
const OUTPUT_PING_INTERVAL_EXPECTED_PACKET_INTERVAL_MULTIPLIER: u16 = 19;
/// The base format allows EPIs below 100 ms on EtherNet/IP
const MAX_BASE_FORMAT_EXPECTED_PACKET_INTERVAL_MS: u32 = 99;
/// Longest the first Time Coordination may take before the input connection must close
const INITIALIZATION_TIMEOUT: Duration = Duration::from_secs(10);
/// The safety clock counts every 128 µs
const SAFETY_CLOCK_TICK_US: u128 = 128;

/// How far each output byte counts: byte `i` covers `10 * i ..= 10 * i + 10`
const COUNT_STEPS: u8 = 10;

/// Exchanges safe I/O with a SICK flexi-net over two CIP Safety connections
#[derive(Parser)]
#[command(version)]
struct Args {
    /// IP address of the flexi-net
    #[arg(long, default_value = "172.31.19.210")]
    host: Ipv4Addr,

    /// This host's IP address on the flexi-net's network: the node address of the scanner's UNID
    #[arg(long)]
    originator_ip: Ipv4Addr,

    /// The device's null assembly instance, standing for "nothing" in a safety path
    #[arg(long)]
    null_instance: u16,

    /// Configuration assembly instance; the null instance when the device takes no configuration
    #[arg(long)]
    configuration_instance: Option<u16>,

    /// Connection point of the safe inputs
    #[arg(long)]
    input_point: u16,

    /// Bytes of safe input data
    #[arg(long)]
    input_size: usize,

    /// Connection point of the safe outputs
    #[arg(long)]
    output_point: u16,

    /// Bytes of safe output data
    #[arg(long)]
    output_size: usize,

    /// Expected packet interval of the safety data, in milliseconds (below 100)
    #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u32).range(1..=MAX_BASE_FORMAT_EXPECTED_PACKET_INTERVAL_MS as i64))]
    expected_packet_interval_ms: u32,

    /// Missed productions (1 to 4) before a safety connection faults
    #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u8).range(1..=4))]
    timeout_multiplier: u8,

    /// Time between two counts of the outputs, in milliseconds; rounded up to whole EPIs
    #[arg(long, default_value_t = 1000)]
    count_delay: u64,
}

/// Which of the two connections a Forward_Open is for
#[derive(Clone, Copy)]
enum SafetyConnection {
    Inputs,
    Outputs,
}

impl Args {
    fn expected_packet_interval_us(&self) -> u32 {
        self.expected_packet_interval_ms * 1000
    }

    /// The Safety network segment of a connection, its CPCRC still 0
    fn safety_segment(
        &self,
        ping_interval_expected_packet_interval_multiplier: u16,
    ) -> SafetyNetworkSegment {
        // EPI x (timeout multiplier + 2) in 128 µs counts: the oldest the data may get
        let network_time_expectation_multiplier = (self.expected_packet_interval_us()
            * (u32::from(self.timeout_multiplier) + 2))
            .div_ceil(128) as u16;
        let safety_network_number = SAFETY_NETWORK_NUMBER
            .try_into()
            .expect("the SNN date is within the CIP date range");
        SafetyNetworkSegment {
            safety_configuration_identifier: SafetyConfigurationIdentifier {
                configuration_crc: CONFIGURATION_CRC,
                configuration_time_stamp: CONFIGURATION_TIME_STAMP
                    .try_into()
                    .expect("the SCTS date is within the CIP date range"),
            },
            target_unique_node_identifier: UniqueNodeIdentifier {
                safety_network_number,
                node_address: u32::from(self.host),
            },
            originator_unique_node_identifier: UniqueNodeIdentifier {
                safety_network_number,
                node_address: u32::from(self.originator_ip),
            },
            ping_interval_expected_packet_interval_multiplier,
            time_coordination_message_min_multiplier: 0,
            network_time_expectation_multiplier,
            timeout_multiplier: self.timeout_multiplier,
            max_consumer_number: 1,
            connection_parameters_crc: 0,
        }
    }

    /// A class 0, application-triggered, point-to-point safety Forward_Open; the safety data
    /// goes every EPI and the Time Coordination once per ping interval
    fn forward_open_request(&self, connection: SafetyConnection) -> ForwardOpenRequest {
        let data_expected_packet_interval_us = self.expected_packet_interval_us();
        let (serial_number, t2o_id, ping_multiplier, direction) = match connection {
            SafetyConnection::Inputs => (
                INPUT_CONNECTION_SERIAL_NUMBER,
                INPUT_T2O_NETWORK_CONNECTION_ID,
                INPUT_PING_INTERVAL_EXPECTED_PACKET_INTERVAL_MULTIPLIER,
                Direction::Client,
            ),
            SafetyConnection::Outputs => (
                OUTPUT_CONNECTION_SERIAL_NUMBER,
                OUTPUT_T2O_NETWORK_CONNECTION_ID,
                OUTPUT_PING_INTERVAL_EXPECTED_PACKET_INTERVAL_MULTIPLIER,
                Direction::Server,
            ),
        };
        let time_coordination_expected_packet_interval_us =
            data_expected_packet_interval_us * u32::from(ping_multiplier);
        let input_len = DataMessage::len(self.input_size) as u16;
        let output_len = DataMessage::len(self.output_size) as u16;
        let time_coordination_len = TIME_COORDINATION_LEN as u16;
        // (O->T RPI, O->T size, T->O RPI, T->O size, consumed point, produced point)
        let (o2t_rpi, o2t_size, t2o_rpi, t2o_size, o2t_point, t2o_point) = match connection {
            SafetyConnection::Inputs => (
                time_coordination_expected_packet_interval_us,
                time_coordination_len,
                data_expected_packet_interval_us,
                input_len,
                self.null_instance,
                self.input_point,
            ),
            SafetyConnection::Outputs => (
                data_expected_packet_interval_us,
                output_len,
                time_coordination_expected_packet_interval_us,
                time_coordination_len,
                self.output_point,
                self.null_instance,
            ),
        };

        let mut request = ForwardOpenRequest {
            // 5 ticks of 1024 ms (2^10): about 5 s for the device to answer the request itself
            priority_time_tick: PriorityTimeTick::builder()
                .tick_time(u4::new(10))
                .priority(false)
                .build(),
            timeout_ticks: 5,
            // Point-to-point: the adapter chooses the O->T connection ID and returns it
            o2t_network_connection_id: 0,
            t2o_network_connection_id: t2o_id,
            connection_triad: ConnectionTriad {
                connection_serial_number: serial_number,
                originator_vendor_id: ORIGINATOR_VENDOR_ID,
                originator_serial_number: ORIGINATOR_SERIAL_NUMBER,
            },
            connection_timeout_multiplier: ConnectionTimeoutMultiplier::X4,
            o2t_requested_packet_interval: o2t_rpi,
            o2t_network_connection_parameters: network_connection_parameters(o2t_size),
            t2o_requested_packet_interval: t2o_rpi,
            t2o_network_connection_parameters: network_connection_parameters(t2o_size),
            transport_type_trigger: TransportTypeTrigger::builder()
                .transport_class(TransportClass::Class0)
                .production_trigger(ProductionTrigger::ApplicationObject)
                .direction(direction)
                .build(),
            connection_path: CipPath::from_segments(vec![
                PathSegment::ElectronicKey(ElectronicKey {
                    vendor_id: VENDOR_ID,
                    device_type: DEVICE_TYPE,
                    product_code: PRODUCT_CODE,
                    major_revision_compatibility: MajorRevisionCompatibility::builder()
                        .major_revision(u7::new(MAJOR_REVISION))
                        .compatibility(false)
                        .build(),
                    minor_revision: MINOR_REVISION,
                }),
                PathSegment::Logical(LogicalPathSegment::new_u8(
                    LogicalSegmentType::ClassId,
                    ASSEMBLY_CLASS_ID,
                )),
                PathSegment::Logical(LogicalPathSegment::new_u16(
                    LogicalSegmentType::InstanceId,
                    self.configuration_instance.unwrap_or(self.null_instance),
                )),
                PathSegment::Logical(LogicalPathSegment::new_u16(
                    LogicalSegmentType::ConnectionPoint,
                    o2t_point,
                )),
                PathSegment::Logical(LogicalPathSegment::new_u16(
                    LogicalSegmentType::ConnectionPoint,
                    t2o_point,
                )),
                PathSegment::SafetyNetwork(self.safety_segment(ping_multiplier)),
            ]),
        };

        // The CPCRC covers the request itself, so it goes in last
        let connection_parameters_crc =
            connection_parameters_crc(&request).expect("an in-memory write cannot fail");
        if let Some(PathSegment::SafetyNetwork(segment)) =
            request.connection_path.segments.last_mut()
        {
            segment.connection_parameters_crc = connection_parameters_crc;
        }
        request
    }
}

/// One direction's 16-bit parameter word: fixed size, high priority, exclusive point-to-point
fn network_connection_parameters(size: u16) -> NetworkConnectionParameters {
    NetworkConnectionParameters::Standard(
        StandardNetworkConnectionParameters::builder()
            .connection_size(u9::new(size))
            .connection_size_type(ConnectionSizeType::Fixed)
            .priority(ConnectionPriority::High)
            .connection_type(ConnectionType::PointToPoint)
            .redundant_owner(RedundantOwner::Exclusive)
            .build(),
    )
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt::init();
    let args = Args::parse();

    // ========= 1. Register the session ============
    println!("REGISTERING a session with {}", args.host);
    let mut session = Session::register(
        (args.host.to_string().as_str(), ETHERNET_IP_TCP_PORT),
        SessionConfig::default(),
    )
    .await?;

    // ========= 2. Open the connections ============
    // The socket first: the adapter starts sending as soon as it has replied
    let socket: UdpSocket = bind_io_socket(ETHERNET_IP_IO_UDP_PORT).await?;
    println!("OPENING the input and output safety connections");
    let inputs = open(
        &mut session,
        args.forward_open_request(SafetyConnection::Inputs),
    )
    .await?;
    let outputs = open(
        &mut session,
        args.forward_open_request(SafetyConnection::Outputs),
    )
    .await?;
    let established_at = Instant::now();

    // The device's end of each connection comes back in its reply: the PID of its inputs, the
    // CID of the Time Coordination for the outputs
    let input_pid = safety_reply(&inputs)?.target_id;
    let output_cid = safety_reply(&outputs)?.target_id;
    let input_consumer_identifier = SafetyId {
        vendor_id: ORIGINATOR_VENDOR_ID,
        device_serial_number: ORIGINATOR_SERIAL_NUMBER,
        connection_serial_number: INPUT_CONNECTION_SERIAL_NUMBER,
    };
    let output_producer_identifier = SafetyId {
        connection_serial_number: OUTPUT_CONNECTION_SERIAL_NUMBER,
        ..input_consumer_identifier
    };
    let mut consumer = SafetyConsumer::new(
        input_pid,
        input_consumer_identifier,
        &args.safety_segment(INPUT_PING_INTERVAL_EXPECTED_PACKET_INTERVAL_MULTIPLIER),
    );
    let mut producer = SafetyProducer::new(
        output_producer_identifier,
        output_cid,
        &args.safety_segment(OUTPUT_PING_INTERVAL_EXPECTED_PACKET_INTERVAL_MULTIPLIER),
        args.expected_packet_interval_us(),
    );

    // ========= 3. Exchange safe I/O ============
    let mut send_timer = interval(Duration::from_micros(u64::from(
        args.expected_packet_interval_us(),
    )));
    let mut output_sequence_number: u32 = rand::random();
    let mut time_coordination_sequence_number: u32 = rand::random();
    let count_delay = Duration::from_millis(args.count_delay);
    let mut next_count_at = Instant::now() + count_delay;
    let mut step: u8 = 0;
    let last_step = args.output_size as u8 * (COUNT_STEPS + 1) - 1;

    let timeout: Duration = input_timeout(&inputs);
    let mut last_input_sequence_number: Option<u32> = None;
    let mut last_output_sequence_number: Option<u32> = None;
    let mut deadline = established_at + FIRST_PACKET_GRACE.max(timeout);

    let ctrl_c = ctrl_c();
    tokio::pin!(ctrl_c);
    loop {
        tokio::select! {
            _ = send_timer.tick() => {
                if !consumer.is_initialized() && established_at.elapsed() > INITIALIZATION_TIMEOUT {
                    eprintln!("the inputs never left their initialization");
                    break;
                }
                if Instant::now() >= next_count_at {
                    if step == last_step {
                        break;
                    }
                    step += 1;
                    next_count_at += count_delay;
                }
                let outputs_data = count(step, args.output_size);
                let message = match producer.produce(safety_clock(established_at), outputs_data.clone(), RunOrIdle::Run) {
                    Ok(message) => message,
                    Err(error) => {
                        eprintln!("the output connection faulted: {error}");
                        break;
                    }
                };
                send(&socket, &outputs, &mut output_sequence_number, message).await?;
                if producer.is_active() {
                    println!("SENT     {}", hex(&outputs_data));
                }
            }

            received = recv_io_packet(&socket) => {
                let (packet, from): (EnIpIoPacket, SocketAddr) = match received {
                    Ok(received) => received,
                    Err(Error::Parse(error)) => {
                        eprintln!("DISCARDED a datagram that does not parse: {error}");
                        continue;
                    }
                    Err(error) => return Err(error.into()),
                };
                let clock = safety_clock(established_at);
                let connection_id = packet.sequenced_address.connection_id;
                if connection_id == inputs.response.t2o_network_connection_id {
                    let bytes = match accept_t2o_packet(&inputs, &packet, from, last_input_sequence_number) {
                        Ok((address, data)) => {
                            last_input_sequence_number = Some(address.encapsulation_sequence_number);
                            data.data
                        }
                        Err(discarded) => {
                            eprintln!("DISCARDED {discarded}");
                            continue;
                        }
                    };
                    let CipDataOpt::Raw(bytes) = bytes else { continue };
                    let consumed = match consumer.receive(clock, &bytes) {
                        Ok(consumed) => consumed,
                        Err(error) => {
                            eprintln!("the input connection faulted: {error}");
                            break;
                        }
                    };
                    deadline = Instant::now() + timeout;
                    if let Some(time_coordination) = consumed.time_coordination {
                        send(&socket, &inputs, &mut time_coordination_sequence_number, time_coordination.to_vec()).await?;
                    }
                    if consumed.run_or_idle == RunOrIdle::Run {
                        println!("RECEIVED {}", hex(&consumed.data));
                    }
                } else if connection_id == outputs.response.t2o_network_connection_id {
                    let bytes = match accept_t2o_packet(&outputs, &packet, from, last_output_sequence_number) {
                        Ok((address, data)) => {
                            last_output_sequence_number = Some(address.encapsulation_sequence_number);
                            data.data
                        }
                        Err(discarded) => {
                            eprintln!("DISCARDED {discarded}");
                            continue;
                        }
                    };
                    let CipDataOpt::Raw(bytes) = bytes else { continue };
                    if let Err(error) = producer.receive_time_coordination(clock, &bytes) {
                        eprintln!("the output connection faulted: {error}");
                        break;
                    }
                } else {
                    eprintln!("DISCARDED a packet for connection {connection_id:#010x}");
                }
            }

            _ = sleep_until(tokio::time::Instant::from_std(deadline)) => {
                eprintln!("the input connection timed out: no input packet in time");
                break;
            }

            _ = &mut ctrl_c => {
                println!("Ctrl+C: stopping");
                break;
            }
        }
    }

    // ========= 4. Close the connections ============
    println!("CLOSING the safety connections");
    forward_close(&mut session, &outputs.request).await?;
    forward_close(&mut session, &inputs.request).await?;

    // ========= 5. End the session ============
    println!("UNREGISTERING the session");
    session.unregister().await?;

    Ok(())
}

/// Opens one safety connection; both directions are plain class 0 data, the safety message
async fn open(
    session: &mut Session,
    request: ForwardOpenRequest,
) -> Result<ImplicitConnection, Error> {
    let connection = forward_open_implicit(
        session,
        request,
        RealTimeFormat::Modeless,
        RealTimeFormat::Modeless,
        ETHERNET_IP_IO_UDP_PORT,
    )
    .await?;
    println!(
        "  O->T {:#010x} every {} us, T->O {:#010x} every {} us",
        connection.response.o2t_network_connection_id,
        connection.response.o2t_actual_packet_interval,
        connection.response.t2o_network_connection_id,
        connection.response.t2o_actual_packet_interval,
    );
    Ok(connection)
}

/// The safety part of a connection's Forward_Open reply
fn safety_reply(connection: &ImplicitConnection) -> binrw::BinResult<SafetyApplicationReply> {
    SafetyApplicationReply::read_le(&mut Cursor::new(&connection.response.application_reply))
}

/// The safety clock: 128 µs counts since the connections opened, wrapping at 16 bits
fn safety_clock(established_at: Instant) -> u16 {
    (established_at.elapsed().as_micros() / SAFETY_CLOCK_TICK_US) as u16
}

/// Sends one safety message on `connection`'s O->T; the encapsulation sequence number advances
async fn send(
    socket: &UdpSocket,
    connection: &ImplicitConnection,
    encapsulation_sequence_number: &mut u32,
    message: Vec<u8>,
) -> Result<(), Error> {
    // Class 0 carries no CIP sequence count, and the run/idle is in the safety message
    let packet: EnIpIoPacket = build_o2t_packet(
        connection,
        *encapsulation_sequence_number,
        0,
        CipDataOpt::Raw(message),
        RunOrIdle::Run,
    )?;
    *encapsulation_sequence_number = encapsulation_sequence_number.wrapping_add(1);
    send_io_packet(socket, &packet, connection.o2t_endpoint).await
}

/// The outputs at `step` of the count (0 is all zeros): byte `i` steps from `10 * i` to
/// `10 * i + 10`, the bytes before it hold their end and the bytes after it are still 0
fn count(step: u8, size: usize) -> Vec<u8> {
    let counting = step / (COUNT_STEPS + 1);
    let offset = step % (COUNT_STEPS + 1);
    (0..size)
        .map(|index| {
            let start = COUNT_STEPS * index as u8;
            match (index as u8).cmp(&counting) {
                std::cmp::Ordering::Less => start + COUNT_STEPS,
                std::cmp::Ordering::Equal => start + offset,
                std::cmp::Ordering::Greater => 0,
            }
        })
        .collect()
}

/// The bytes as one hex string, two digits each, in wire order
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
