//! The ranges of one object on their way, shared by all its readers.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use super::RemoteError;
use super::fetch::Progress;

pub(super) struct Flight {
    pub progress: Progress,
    failure: OnceLock<RemoteError>,
}

impl Flight {
    pub fn failure(&self) -> Option<&RemoteError> {
        self.failure.get()
    }
}

struct Airborne {
    flight: Arc<Flight>,
    next_block: u64,
    end_block: u64,
    starter_wants_it: bool,
    awaited: Vec<u64>,
}

impl Airborne {
    const fn brings(&self, block: u64) -> bool {
        self.next_block <= block && block < self.end_block
    }

    fn is_needed(&self) -> bool {
        self.starter_wants_it || self.awaited.iter().any(|block| self.brings(*block))
    }
}

#[derive(Default)]
pub(super) struct FlightTable {
    airborne: Vec<Airborne>,
}

impl FlightTable {
    fn find(&self, flight: &Arc<Flight>) -> Option<&Airborne> {
        self.airborne
            .iter()
            .find(|airborne| Arc::ptr_eq(&airborne.flight, flight))
    }

    fn find_mut(&mut self, flight: &Arc<Flight>) -> Option<&mut Airborne> {
        self.airborne
            .iter_mut()
            .find(|airborne| Arc::ptr_eq(&airborne.flight, flight))
    }

    pub fn start(&mut self, first: u64, end: u64) -> Arc<Flight> {
        let flight = Arc::new(Flight {
            progress: Progress::new(),
            failure: OnceLock::new(),
        });
        self.airborne.push(Airborne {
            flight: Arc::clone(&flight),
            next_block: first,
            end_block: end,
            starter_wants_it: true,
            awaited: Vec::new(),
        });
        flight
    }

    pub fn join(&mut self, block: u64) -> Option<Arc<Flight>> {
        let airborne = self
            .airborne
            .iter_mut()
            .filter(|airborne| airborne.brings(block))
            .max_by_key(|airborne| airborne.is_needed())?;
        airborne.awaited.push(block);
        Some(Arc::clone(&airborne.flight))
    }

    pub fn leave(&mut self, flight: &Arc<Flight>, block: u64) {
        if let Some(airborne) = self.find_mut(flight)
            && let Some(at) = airborne
                .awaited
                .iter()
                .position(|awaited| *awaited == block)
        {
            airborne.awaited.swap_remove(at);
        }
    }

    pub fn abandon(&mut self, flight: &Arc<Flight>) {
        if let Some(airborne) = self.find_mut(flight) {
            airborne.starter_wants_it = false;
        }
    }

    pub fn brings(&self, flight: &Arc<Flight>, block: u64) -> bool {
        self.find(flight)
            .is_some_and(|airborne| airborne.brings(block))
    }

    pub fn is_flying(&self, flight: &Arc<Flight>) -> bool {
        self.find(flight)
            .is_some_and(|airborne| airborne.next_block < airborne.end_block)
    }

    pub fn is_needed(&self, flight: &Arc<Flight>) -> bool {
        self.find(flight).is_some_and(Airborne::is_needed)
    }

    pub fn is_on_its_way(&self, block: u64) -> bool {
        self.airborne
            .iter()
            .any(|airborne| airborne.brings(block) && airborne.is_needed())
    }

    #[cfg(test)]
    pub fn waiting(&self) -> usize {
        self.airborne
            .iter()
            .map(|airborne| airborne.awaited.len())
            .sum()
    }

    #[cfg(test)]
    pub const fn is_empty(&self) -> bool {
        self.airborne.is_empty()
    }

    pub fn remove(&mut self, flight: &Arc<Flight>) {
        self.airborne
            .retain(|airborne| !Arc::ptr_eq(&airborne.flight, flight));
    }
}

#[derive(Default)]
pub(super) struct Flights {
    table: Mutex<FlightTable>,
    arrived: Condvar,
}

impl Flights {
    pub fn table(&self) -> MutexGuard<'_, FlightTable> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn wait(&self, table: MutexGuard<'_, FlightTable>, limit: Duration) {
        drop(
            self.arrived
                .wait_timeout(table, limit)
                .unwrap_or_else(PoisonError::into_inner),
        );
    }

    pub fn arrived(&self, flight: &Arc<Flight>, next_block: u64) {
        if let Some(airborne) = self.table().find_mut(flight) {
            airborne.next_block = next_block;
        }
        self.arrived.notify_all();
    }

    pub fn end(&self, flight: &Arc<Flight>, failure: Option<RemoteError>) {
        let mut table = self.table();
        table.remove(flight);
        if let Some(failure) = failure {
            let _ = flight.failure.set(failure);
        }
        drop(table);
        self.arrived.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::RemoteFailure;

    #[test]
    fn a_flight_brings_the_blocks_still_to_come() {
        let flights = Flights::default();
        let flight = flights.table().start(4, 8);
        assert!(flights.table().is_on_its_way(4));
        assert!(!flights.table().is_on_its_way(8));
        flights.arrived(&flight, 6);
        assert!(!flights.table().is_on_its_way(5));
        assert!(flights.table().brings(&flight, 6));
        flights.arrived(&flight, 8);
        assert!(!flights.table().is_flying(&flight));
        flights.end(&flight, None);
        assert!(flight.failure().is_none());
        assert!(flights.table().airborne.is_empty());
    }

    #[test]
    fn an_abandoned_flight_is_needed_while_a_reader_waits_for_a_block_to_come() {
        let flights = Flights::default();
        let flight = flights.table().start(0, 4);
        let joined = flights.table().join(2).expect("the flight brings block 2");
        assert!(Arc::ptr_eq(&flight, &joined));
        flights.table().abandon(&flight);
        assert!(flights.table().is_needed(&flight));
        flights.arrived(&flight, 3);
        assert!(!flights.table().is_needed(&flight));
        assert!(!flights.table().is_on_its_way(3));
        assert!(flights.table().join(3).is_some());
        flights.table().leave(&flight, 3);
        assert!(!flights.table().is_needed(&flight));
    }

    #[test]
    fn a_wait_prefers_a_flight_somebody_needs() {
        let flights = Flights::default();
        let abandoned = flights.table().start(0, 8);
        flights.table().abandon(&abandoned);
        let needed = flights.table().start(4, 8);
        let joined = flights.table().join(5).expect("both bring block 5");
        assert!(Arc::ptr_eq(&needed, &joined));
    }

    #[test]
    fn a_failure_is_told_by_the_flight_and_not_by_the_table() {
        let flights = Flights::default();
        let flight = flights.table().start(0, 2);
        flights.end(
            &flight,
            Some(RemoteError::new(RemoteFailure::Rejected, "refused")),
        );
        assert_eq!(
            flight.failure().map(|error| error.failure),
            Some(RemoteFailure::Rejected)
        );
        assert!(flights.table().join(0).is_none());
    }
}
