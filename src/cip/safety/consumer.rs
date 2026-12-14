//! The consuming end of a single-cast safety connection: checks every data message and answers
//! each ping with a Time Coordination message.

use bilge::prelude::u2;

use crate::cip::io_data::RunOrIdle;
use crate::cip::safety::identity::SafetyId;
use crate::cip::safety::message::{DataMessage, TIME_COORDINATION_LEN, TimeCoordination};
use crate::cip::safety::segment::SafetyNetworkSegment;
use crate::cip::safety::{Error, Result};

/// The consumer of one single-cast safety connection.
///
/// The producer stamps its data 0 and sends it Idle until it has the first Time Coordination;
/// the connection must be closed if that takes more than 10 s ([`SafetyConsumer::is_initialized`]).
#[derive(Debug, Clone)]
pub struct SafetyConsumer {
    /// The producer, seeding the data CRCs
    producer_identifier: SafetyId,
    /// This end, seeding the Time Coordination CRCs
    consumer_identifier: SafetyId,
    network_time_expectation_multiplier: u16,

    initialized: bool,
    /// Starts at a count the first message cannot carry, so that one asks for a Time Coordination
    last_ping_count: u2,
    last_time_stamp: u16,
}

/// A data message that passed every check
#[derive(Debug, PartialEq, Clone)]
pub struct Consumed {
    pub data: Vec<u8>,
    /// Run only once the producer stamps its data in this end's time and its application runs
    pub run_or_idle: RunOrIdle,
    /// The Time Coordination message to send back now, when the ping count changed
    pub time_coordination: Option<[u8; TIME_COORDINATION_LEN]>,
}

// ======= Start of SafetyConsumer impl ========

impl SafetyConsumer {
    /// A consumer for the connection the Safety network segment `segment` opened
    pub fn new(
        producer_identifier: SafetyId,
        consumer_identifier: SafetyId,
        segment: &SafetyNetworkSegment,
    ) -> Self {
        SafetyConsumer {
            producer_identifier,
            consumer_identifier,
            network_time_expectation_multiplier: segment.network_time_expectation_multiplier,
            initialized: false,
            last_ping_count: u2::new(3),
            last_time_stamp: 0,
        }
    }

    /// Checks the data message `bytes` received at `clock` (128 µs counts)
    pub fn receive(&mut self, clock: u16, bytes: &[u8]) -> Result<Consumed> {
        let message = DataMessage::decode(self.producer_identifier, bytes)?;

        // In order, and no further ahead than the data may age
        if self.initialized
            && message.time_stamp.wrapping_sub(self.last_time_stamp)
                > self.network_time_expectation_multiplier
        {
            return Err(Error::Sequence);
        }

        let time_coordination = (message.mode.ping_count() != self.last_ping_count).then(|| {
            TimeCoordination {
                ping_count_reply: message.mode.ping_count(),
                consumer_time_value: clock,
            }
            .encode(self.consumer_identifier)
        });
        self.last_ping_count = message.mode.ping_count();

        // A stamp or a Run means the producer has a Time Coordination and stamps in this time
        let run_or_idle = message.mode.run_or_idle();
        self.initialized |= message.time_stamp != 0 || run_or_idle == RunOrIdle::Run;
        self.last_time_stamp = message.time_stamp;

        if self.initialized
            && clock.wrapping_sub(message.time_stamp) > self.network_time_expectation_multiplier
        {
            return Err(Error::Age);
        }

        Ok(Consumed {
            data: message.data,
            run_or_idle: if self.initialized {
                run_or_idle
            } else {
                RunOrIdle::Idle
            },
            time_coordination,
        })
    }

    /// The producer has the first Time Coordination and stamps its data in this end's time
    pub fn is_initialized(&self) -> bool {
        self.initialized
    }
}

// ^^^^^^^^ End of SafetyConsumer impl ^^^^^^^^
