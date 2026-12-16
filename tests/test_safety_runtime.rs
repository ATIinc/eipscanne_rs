use bilge::prelude::{u4, u9};

use eipscanne_rs::cip::connection_manager::forward_open::ForwardOpenRequest;
use eipscanne_rs::cip::connection_manager::parameters::{
    ConnectionPriority, ConnectionSizeType, ConnectionTimeoutMultiplier, ConnectionType, Direction,
    NetworkConnectionParameters, PriorityTimeTick, ProductionTrigger, RedundantOwner,
    StandardNetworkConnectionParameters, TransportClass, TransportTypeTrigger,
};
use eipscanne_rs::cip::connection_manager::shared::ConnectionTriad;
use eipscanne_rs::cip::io_data::RunOrIdle;
use eipscanne_rs::cip::path::{CipPath, LogicalPathSegment, LogicalSegmentType, PathSegment};
use eipscanne_rs::cip::safety::Error;
use eipscanne_rs::cip::safety::consumer::SafetyConsumer;
use eipscanne_rs::cip::safety::identity::SafetyId;
use eipscanne_rs::cip::safety::producer::SafetyProducer;
use eipscanne_rs::cip::safety::segment::{SafetyNetworkSegment, connection_parameters_crc};

const PRODUCER_IDENTIFIER: SafetyId = SafetyId {
    vendor_id: 808,
    device_serial_number: 0x0123_4567,
    connection_serial_number: 7,
};
const CONSUMER_IDENTIFIER: SafetyId = SafetyId {
    vendor_id: 342,
    device_serial_number: 0x0001_2345,
    connection_serial_number: 7,
};
const EXPECTED_PACKET_INTERVAL_US: u32 = 10_000;
/// 128 µs counts per EPI, rounded down: the producer's clock is the slower one
const COUNTS_PER_EXPECTED_PACKET_INTERVAL: u16 = 78;
/// The two clocks are unrelated
const CONSUMER_CLOCK_OFFSET: u16 = 30_000;

fn segment() -> SafetyNetworkSegment {
    SafetyNetworkSegment {
        ping_interval_expected_packet_interval_multiplier: 19,
        timeout_multiplier: 2,
        // EPI x (timeout multiplier + 2), in 128 µs counts
        network_time_expectation_multiplier: 313,
        max_consumer_number: 1,
        ..SafetyNetworkSegment::default()
    }
}

/// Produces at `production` and delivers each message to the consumer, and each Time Coordination
/// back to the producer, without delay
fn exchange(
    producer: &mut SafetyProducer,
    consumer: &mut SafetyConsumer,
    production: u16,
) -> Result<(Vec<u8>, RunOrIdle), Error> {
    let producer_clock = production.wrapping_mul(COUNTS_PER_EXPECTED_PACKET_INTERVAL);
    let consumer_clock = producer_clock.wrapping_add(CONSUMER_CLOCK_OFFSET);
    let bytes = producer.produce(
        producer_clock,
        vec![production as u8, 0, 0, 1],
        RunOrIdle::Run,
    )?;
    let consumed = consumer.receive(consumer_clock, &bytes)?;
    if let Some(time_coordination) = consumed.time_coordination {
        producer.receive_time_coordination(producer_clock, &time_coordination)?;
    }
    Ok((consumed.data, consumed.run_or_idle))
}

#[test]
fn test_connection_runs_after_the_first_time_coordination() {
    let mut producer = SafetyProducer::new(
        PRODUCER_IDENTIFIER,
        CONSUMER_IDENTIFIER,
        &segment(),
        EXPECTED_PACKET_INTERVAL_US,
    );
    let mut consumer = SafetyConsumer::new(PRODUCER_IDENTIFIER, CONSUMER_IDENTIFIER, &segment());

    // The first message asks for a Time Coordination and goes out Idle
    let (_, first) = exchange(&mut producer, &mut consumer, 0).unwrap();
    assert_eq!(first, RunOrIdle::Idle);
    assert!(producer.is_active());

    // Past several ping intervals and a 16-bit clock wrap (838 EPIs)
    for production in 1..2000 {
        let (data, run_or_idle) = exchange(&mut producer, &mut consumer, production).unwrap();
        assert_eq!(run_or_idle, RunOrIdle::Run, "production {production}");
        assert_eq!(data, vec![production as u8, 0, 0, 1]);
    }
    assert!(consumer.is_initialized());
}

#[test]
fn test_producer_times_out_without_time_coordination() {
    let mut producer = SafetyProducer::new(
        PRODUCER_IDENTIFIER,
        CONSUMER_IDENTIFIER,
        &segment(),
        EXPECTED_PACKET_INTERVAL_US,
    );

    // Timeout multiplier + 2 ping intervals of 19 productions
    let failure = (0..200)
        .map(|production: u16| {
            producer.produce(
                production.wrapping_mul(COUNTS_PER_EXPECTED_PACKET_INTERVAL),
                vec![0],
                RunOrIdle::Run,
            )
        })
        .position(|produced| produced.is_err());
    assert_eq!(failure, Some(3 * 19 + 7));
}

#[test]
fn test_consumer_refuses_old_and_out_of_order_data() {
    let mut producer = SafetyProducer::new(
        PRODUCER_IDENTIFIER,
        CONSUMER_IDENTIFIER,
        &segment(),
        EXPECTED_PACKET_INTERVAL_US,
    );
    let mut consumer = SafetyConsumer::new(PRODUCER_IDENTIFIER, CONSUMER_IDENTIFIER, &segment());
    for production in 0..50 {
        exchange(&mut producer, &mut consumer, production).unwrap();
    }

    // Received 1 s after it was sampled
    let bytes = producer
        .produce(
            50 * COUNTS_PER_EXPECTED_PACKET_INTERVAL,
            vec![0, 0, 0, 0],
            RunOrIdle::Run,
        )
        .unwrap();
    let late_clock = (50 * COUNTS_PER_EXPECTED_PACKET_INTERVAL)
        .wrapping_add(CONSUMER_CLOCK_OFFSET)
        .wrapping_add(7812);
    assert_eq!(
        consumer.clone().receive(late_clock, &bytes),
        Err(Error::Age)
    );

    // An older message after a newer one
    let older = producer
        .produce(
            40 * COUNTS_PER_EXPECTED_PACKET_INTERVAL,
            vec![0, 0, 0, 0],
            RunOrIdle::Run,
        )
        .unwrap();
    consumer
        .receive(
            (50 * COUNTS_PER_EXPECTED_PACKET_INTERVAL).wrapping_add(CONSUMER_CLOCK_OFFSET),
            &bytes,
        )
        .unwrap();
    assert_eq!(
        consumer.receive(
            (51 * COUNTS_PER_EXPECTED_PACKET_INTERVAL).wrapping_add(CONSUMER_CLOCK_OFFSET),
            &older
        ),
        Err(Error::Sequence)
    );
}

fn forward_open_request() -> ForwardOpenRequest {
    let parameters = |size: u16| {
        NetworkConnectionParameters::Standard(
            StandardNetworkConnectionParameters::builder()
                .connection_size(u9::new(size))
                .connection_size_type(ConnectionSizeType::Fixed)
                .priority(ConnectionPriority::High)
                .connection_type(ConnectionType::PointToPoint)
                .redundant_owner(RedundantOwner::Exclusive)
                .build(),
        )
    };
    ForwardOpenRequest {
        priority_time_tick: PriorityTimeTick::builder()
            .tick_time(u4::new(10))
            .priority(false)
            .build(),
        timeout_ticks: 5,
        o2t_network_connection_id: 0,
        t2o_network_connection_id: 0x1234_5678,
        connection_triad: ConnectionTriad {
            connection_serial_number: 7,
            originator_vendor_id: 342,
            originator_serial_number: 0x0001_2345,
        },
        connection_timeout_multiplier: ConnectionTimeoutMultiplier::X4,
        o2t_requested_packet_interval: EXPECTED_PACKET_INTERVAL_US,
        o2t_network_connection_parameters: parameters(6),
        t2o_requested_packet_interval: EXPECTED_PACKET_INTERVAL_US,
        t2o_network_connection_parameters: parameters(16),
        transport_type_trigger: TransportTypeTrigger::builder()
            .transport_class(TransportClass::Class0)
            .production_trigger(ProductionTrigger::ApplicationObject)
            .direction(Direction::Client)
            .build(),
        connection_path: CipPath::from_segments(vec![
            PathSegment::Logical(LogicalPathSegment::new_u8(LogicalSegmentType::ClassId, 4)),
            PathSegment::Logical(LogicalPathSegment::new_u8(
                LogicalSegmentType::InstanceId,
                0x97,
            )),
            PathSegment::SafetyNetwork(segment()),
        ]),
    }
}

#[test]
fn test_connection_parameters_crc_covers_what_the_target_uses() {
    let request = forward_open_request();
    let crc = connection_parameters_crc(&request).unwrap();
    assert_eq!(crc, 0x22EB_31EC);

    // Not covered: connection IDs, request timing, originator serial number, the CPCRC itself
    let mut uncovered = request.clone();
    uncovered.timeout_ticks = 9;
    uncovered.t2o_network_connection_id = 0xCAFE;
    uncovered.connection_triad.originator_serial_number = 0xBEEF;
    let Some(PathSegment::SafetyNetwork(safety)) = uncovered.connection_path.segments.last_mut()
    else {
        panic!("the path ends in a Safety network segment");
    };
    safety.connection_parameters_crc = 0xFFFF;
    assert_eq!(connection_parameters_crc(&uncovered).unwrap(), crc);

    // Covered: the RPI and the safety parameters
    let mut covered = request.clone();
    covered.o2t_requested_packet_interval = 20_000;
    assert_ne!(connection_parameters_crc(&covered).unwrap(), crc);
    let mut covered = request;
    let Some(PathSegment::SafetyNetwork(safety)) = covered.connection_path.segments.last_mut()
    else {
        panic!("the path ends in a Safety network segment");
    };
    safety.ping_interval_expected_packet_interval_multiplier = 20;
    assert_ne!(connection_parameters_crc(&covered).unwrap(), crc);
}
