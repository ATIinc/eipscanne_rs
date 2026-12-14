//! The producing end of a single-cast safety connection: stamps the data in the consumer's time
//! and keeps that time in step through the consumer's Time Coordination messages.

use bilge::prelude::u2;

use crate::cip::io_data::RunOrIdle;
use crate::cip::safety::identity::SafetyId;
use crate::cip::safety::message::{DataMessage, ModeByte, TimeCoordination};
use crate::cip::safety::segment::SafetyNetworkSegment;
use crate::cip::safety::{Error, Result};

/// Worst clock drift between two devices (0.04 %) per 128 µs count, as a divisor of µs
const DRIFT_DIVISOR: u64 = 320_000;
/// Production of the ping interval at which a missing Time Coordination is counted
const TIME_COORDINATION_CHECK_PRODUCTION: u16 = 8;
/// Longest a Time Coordination may take to come back, in µs, before the 16-bit time wraps
const TIME_COORDINATION_RESPONSE_LIMIT_US: u64 = 5_000_000;
const MAX_TIME_COORDINATION_RESPONSE_EXPECTED_PACKET_INTERVALS: u64 = 1000;

/// The producer of one single-cast safety connection
#[derive(Debug, Clone)]
pub struct SafetyProducer {
    /// This end, seeding the data CRCs
    producer_identifier: SafetyId,
    /// The consumer, seeding the Time Coordination CRCs
    consumer_identifier: SafetyId,
    ping_interval_expected_packet_interval_multiplier: u16,
    timeout_multiplier: u8,
    time_drift_per_ping_interval: u16,
    connection_correction_constant: u16,
    time_coordination_response_expected_packet_interval_limit: u16,

    productions_in_ping_interval: u16,
    ping_count: u2,
    /// Set by the first valid Time Coordination: until then the data goes out Idle, stamped 0
    consumer_active: bool,
    pings_since_time_coordination: u8,
    consumer_time_value: u16,
    time_correction: u16,
}

// ======= Start of SafetyProducer impl ========

impl SafetyProducer {
    /// A producer for the connection the Safety network segment `segment` opened, sending every
    /// `expected_packet_interval_us` µs
    pub fn new(
        producer_identifier: SafetyId,
        consumer_identifier: SafetyId,
        segment: &SafetyNetworkSegment,
        expected_packet_interval_us: u32,
    ) -> Self {
        let expected_packet_interval_us = u64::from(expected_packet_interval_us);
        let ping_interval_us = expected_packet_interval_us
            * u64::from(segment.ping_interval_expected_packet_interval_multiplier);
        let timeout_multiplier = u64::from(segment.timeout_multiplier);
        let time_drift_per_ping_interval = ping_interval_us.div_ceil(DRIFT_DIVISOR).max(1);
        let time_drift_constant = ((timeout_multiplier + 1) * ping_interval_us)
            .div_ceil(DRIFT_DIVISOR)
            .max(1);
        let time_coordination_response_expected_packet_interval_limit =
            (TIME_COORDINATION_RESPONSE_LIMIT_US
                + u64::from(segment.time_coordination_message_min_multiplier) * 128)
                .div_ceil(expected_packet_interval_us)
                .min(MAX_TIME_COORDINATION_RESPONSE_EXPECTED_PACKET_INTERVALS);

        SafetyProducer {
            producer_identifier,
            consumer_identifier,
            ping_interval_expected_packet_interval_multiplier: segment
                .ping_interval_expected_packet_interval_multiplier,
            timeout_multiplier: segment.timeout_multiplier,
            time_drift_per_ping_interval: time_drift_per_ping_interval as u16,
            connection_correction_constant: (time_drift_constant as u16 + 1)
                .wrapping_sub(segment.time_coordination_message_min_multiplier),
            time_coordination_response_expected_packet_interval_limit:
                time_coordination_response_expected_packet_interval_limit as u16,
            productions_in_ping_interval: 0,
            ping_count: u2::new(0),
            consumer_active: false,
            pings_since_time_coordination: 0,
            consumer_time_value: 0,
            time_correction: 0,
        }
    }

    /// The data message for `data` sampled at `clock` (128 µs counts); called once per EPI.
    /// Fails once the consumer has not answered a ping for too long.
    pub fn produce(
        &mut self,
        clock: u16,
        data: Vec<u8>,
        run_or_idle: RunOrIdle,
    ) -> Result<Vec<u8>> {
        self.productions_in_ping_interval += 1;
        if self.productions_in_ping_interval
            >= self.ping_interval_expected_packet_interval_multiplier
        {
            self.ping_count = self.ping_count.wrapping_add(u2::new(1));
            self.productions_in_ping_interval = 0;
        }
        if self.productions_in_ping_interval == TIME_COORDINATION_CHECK_PRODUCTION {
            self.pings_since_time_coordination += 1;
            if self.pings_since_time_coordination >= self.timeout_multiplier + 2 {
                return Err(Error::Timeout);
            }
        }

        let (run_or_idle, time_stamp) = if self.consumer_active {
            (run_or_idle, clock.wrapping_add(self.time_correction))
        } else {
            (RunOrIdle::Idle, 0)
        };
        DataMessage {
            data,
            mode: ModeByte::new_checked(run_or_idle, self.ping_count),
            time_stamp,
        }
        .encode(self.producer_identifier)
    }

    /// Takes the consumer's Time Coordination message, received at `clock`; corrects the time
    /// stamps of the data that follows
    pub fn receive_time_coordination(&mut self, clock: u16, bytes: &[u8]) -> Result<()> {
        let Some(time_coordination) = TimeCoordination::decode(self.consumer_identifier, bytes)?
        else {
            return Ok(());
        };
        // A copy of the last one the network delivered twice
        if self.consumer_active && time_coordination.consumer_time_value == self.consumer_time_value
        {
            return Ok(());
        }

        // It answers this ping interval's ping or the one before, in time for the 16-bit clock
        let reply = time_coordination.ping_count_reply;
        if reply != self.ping_count && reply != self.ping_count.wrapping_sub(u2::new(1)) {
            return Err(Error::Sequence);
        }
        if self.consumer_active
            && self.productions_in_ping_interval
                > self.time_coordination_response_expected_packet_interval_limit
        {
            return Err(Error::Timeout);
        }

        let worst_case_correction = time_coordination
            .consumer_time_value
            .wrapping_sub(clock)
            .wrapping_sub(self.connection_correction_constant);
        let drift_since_last = (u16::from(self.pings_since_time_coordination) + 1)
            * self.time_drift_per_ping_interval
            + 1;
        // Keep the old correction less the drift when that is the earlier (safer) stamp
        let drifted_correction = self.time_correction.wrapping_sub(drift_since_last);
        self.time_correction = if self.consumer_active
            && drifted_correction
                .wrapping_sub(worst_case_correction)
                .cast_signed()
                >= 0
        {
            drifted_correction
        } else {
            worst_case_correction
        };

        self.consumer_time_value = time_coordination.consumer_time_value;
        self.consumer_active = true;
        self.pings_since_time_coordination = 0;
        Ok(())
    }

    /// The consumer has answered a ping: the data goes out as the application asks, not Idle
    pub fn is_active(&self) -> bool {
        self.consumer_active
    }
}

// ^^^^^^^^ End of SafetyProducer impl ^^^^^^^^
