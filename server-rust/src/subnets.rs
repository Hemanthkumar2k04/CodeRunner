//! Addresses for the networks of the sessions.
//!
//! Left to itself, Docker runs out of addresses after about 30 networks, because it
//! gives each of them thousands. These get 32 each, which allows for 3840 networks.

use std::{
    collections::{HashMap, HashSet},
    sync::Mutex,
};

use anyhow::{Context, Result, ensure};

use crate::{access::Network, session::lock};

/// The first two numbers of an address range, such as `10.201`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pool(u8, u8);

impl std::str::FromStr for Pool {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        let (a, b) = value.split_once('.').context("expected e.g. 10.201")?;
        Ok(Self(a.parse()?, b.parse()?))
    }
}

impl Pool {
    pub fn network(self) -> Network {
        let Self(a, b) = self;
        Network::new([a, b, 0, 0].into(), 16).expect("a pool is a range")
    }
}

/// How many `a.b.x.0/24` of a pool are for sessions, in eight parts each.
const FOR_SESSIONS: usize = 240;
const PER_POOL: usize = FOR_SESSIONS * 8;
/// The others are for the network that leads to the internet. It takes four of them, for
/// about 1000 users who are online at the same time.
const INTERNETS_PER_POOL: usize = (256 - FOR_SESSIONS) / 4;

pub struct Subnets {
    pools: [Pool; 2],
    state: Mutex<State>,
}

struct State {
    next: usize,
    by_network: HashMap<String, usize>,
}

impl Subnets {
    /// `start` is where to begin. Servers on the same machine should differ in it.
    pub fn new(pools: [Pool; 2], start: usize) -> Result<Self> {
        ensure!(pools[0] != pools[1], "the two subnet pools must differ");
        Ok(Self {
            pools,
            state: Mutex::new(State {
                next: start,
                by_network: HashMap::new(),
            }),
        })
    }

    /// Reserve a subnet for a network. Goes round in circles, so that trying again
    /// gives another one, in case something else on the machine uses the first.
    pub fn take(&self, network: &str) -> Option<String> {
        let mut state = lock(&self.state);
        let total = self.pools.len() * PER_POOL;
        let used: HashSet<_> = state.by_network.values().copied().collect();
        let mut candidates = (0..total).map(|i| (state.next + i) % total);
        let index = candidates.find(|index| !used.contains(index))?;
        state.next = index + 1;
        state.by_network.insert(network.to_owned(), index);
        Some(self.subnet(index))
    }

    pub fn give_back(&self, network: &str) {
        lock(&self.state).by_network.remove(network);
    }

    /// Subnets for the network that leads to the internet, in the order to try them.
    pub fn internet(&self) -> impl Iterator<Item = String> {
        let total = self.pools.len() * INTERNETS_PER_POOL;
        let start = lock(&self.state).next;
        (0..total).map(move |i| {
            let index = (start + i) % total;
            let Pool(a, b) = self.pools[index % self.pools.len()];
            let block = index / self.pools.len();
            format!("{a}.{b}.{}.0/22", FOR_SESSIONS + block * 4)
        })
    }

    /// Alternates between the pools, in case all of one is taken.
    fn subnet(&self, index: usize) -> String {
        let Pool(a, b) = self.pools[index % self.pools.len()];
        let block = index / self.pools.len();
        format!("{a}.{b}.{}.{}/27", block / 8, block % 8 * 32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const POOLS: [Pool; 2] = [Pool(10, 201), Pool(10, 202)];

    #[test]
    fn hands_out_every_subnet_once() {
        let subnets = Subnets::new(POOLS, 3000).unwrap();
        let all: HashSet<_> = (0..3840)
            .map(|i| subnets.take(&i.to_string()).unwrap())
            .collect();
        assert_eq!(all.len(), 3840);
        for expected in ["10.201.0.0/27", "10.202.0.32/27", "10.202.239.224/27"] {
            assert!(all.contains(expected), "{expected}");
        }
        assert_eq!(subnets.take("one too many"), None);
        subnets.give_back("7");
        assert!(subnets.take("fits again").is_some());
    }

    #[test]
    fn keeps_the_way_to_the_internet_apart_from_the_sessions() {
        let subnets = Subnets::new(POOLS, 5).unwrap();
        let all: HashSet<_> = subnets.internet().collect();
        assert_eq!(all.len(), 8);
        for expected in ["10.201.240.0/22", "10.202.252.0/22"] {
            assert!(all.contains(expected), "{expected}");
        }
        for subnet in all {
            subnet.parse::<Network>().unwrap();
        }
    }

    #[test]
    fn does_not_repeat_a_subnet_right_away() {
        let subnets = Subnets::new(POOLS, 0).unwrap();
        let first = subnets.take("a");
        subnets.give_back("a");
        assert_ne!(subnets.take("a"), first);
    }

    #[test]
    fn reads_pools() {
        assert_eq!("10.210".parse::<Pool>().unwrap(), Pool(10, 210));
        for bad in ["10", "10.256", "10.1.2", "10.201.", ""] {
            assert!(bad.parse::<Pool>().is_err(), "{bad}");
        }
        assert!(Subnets::new([Pool(10, 1), Pool(10, 1)], 0).is_err());
    }
}
