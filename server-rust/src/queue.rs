//! Decides who may run now, so that a full class cannot overload the machine.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use tokio::sync::oneshot;

use crate::session::lock;

#[derive(Clone)]
pub struct Queue(Arc<Inner>);

struct Inner {
    max_running: usize,
    max_waiting: usize,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    running: usize,
    /// People at the keyboard go first, scripts second.
    waiting: [VecDeque<oneshot::Sender<Slot>>; 2],
}

/// The right of one user to run programs. Dropping it lets the next one start.
pub struct Slot(Arc<Inner>);

pub enum Place {
    Ready(Slot),
    /// Yields the slot when it is this one's turn. Dropping it leaves the queue.
    InLine(oneshot::Receiver<Slot>),
}

impl Queue {
    pub fn new(max_running: usize, max_waiting: usize) -> Self {
        Self(Arc::new(Inner {
            max_running,
            max_waiting,
            state: Mutex::default(),
        }))
    }

    /// Get a slot or a place in line. `None` if the queue is full.
    pub fn enter(&self, first: bool) -> Option<Place> {
        let mut state = lock(&self.0.state);
        if state.running < self.0.max_running {
            state.running += 1;
            return Some(Place::Ready(Slot(self.0.clone())));
        }
        for line in &mut state.waiting {
            line.retain(|waiting| !waiting.is_closed());
        }
        if state.waiting.iter().map(VecDeque::len).sum::<usize>() >= self.0.max_waiting {
            return None;
        }
        let (sender, receiver) = oneshot::channel();
        state.waiting[usize::from(!first)].push_back(sender);
        Some(Place::InLine(receiver))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let next = {
            let mut state = lock(&self.0.state);
            let next = state.waiting.iter_mut().find_map(VecDeque::pop_front);
            if next.is_none() {
                state.running -= 1;
            }
            next
        };
        if let Some(next) = next {
            // If the receiver has left, this drops the new slot, which tries the next one.
            let _ = next.send(Slot(self.0.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready(place: Option<Place>) -> Slot {
        match place {
            Some(Place::Ready(slot)) => slot,
            _ => panic!("expected a slot"),
        }
    }

    fn in_line(place: Option<Place>) -> oneshot::Receiver<Slot> {
        match place {
            Some(Place::InLine(receiver)) => receiver,
            _ => panic!("expected to wait"),
        }
    }

    #[test]
    fn serves_people_first_and_otherwise_in_order() {
        let queue = Queue::new(1, 10);
        let slot = ready(queue.enter(true));
        let mut script = in_line(queue.enter(false));
        let mut people = [in_line(queue.enter(true)), in_line(queue.enter(true))];

        drop(slot);
        let slot = people[0].try_recv().unwrap();
        assert!(people[1].try_recv().is_err() && script.try_recv().is_err());
        drop(slot);
        let slot = people[1].try_recv().unwrap();
        assert!(script.try_recv().is_err());
        drop(slot);
        script.try_recv().unwrap();
    }

    #[test]
    fn turns_away_when_full_but_forgets_those_who_left() {
        let queue = Queue::new(1, 1);
        let _slot = ready(queue.enter(true));
        let waiting = in_line(queue.enter(true));
        assert!(queue.enter(true).is_none());
        drop(waiting);
        in_line(queue.enter(true));
    }

    #[test]
    fn never_loses_a_slot() {
        let queue = Queue::new(2, 10);
        let slots = [ready(queue.enter(true)), ready(queue.enter(true))];
        let [left_before, left_after] = [(); 2].map(|()| in_line(queue.enter(true)));
        drop(left_before);
        drop(slots); // the slot goes to `left_after`, which never picks it up
        drop(left_after);
        let _both = [ready(queue.enter(true)), ready(queue.enter(true))];
        in_line(queue.enter(true));
    }
}
