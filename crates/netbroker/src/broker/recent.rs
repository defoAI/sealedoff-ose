// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! A map of what a broker remembers about addresses, which holds a limited number of them.
//!
//! A guest can ask for endless names, so what is remembered must not grow with them. When the map
//! is full, the address whose last answer is oldest is forgotten.
//!
//! Where it fits:
//! - `mod.rs` has three of these maps: the addresses an allowlist opened, the fake addresses of a
//!   proxy app, and the name of each address.

use std::collections::{HashMap, VecDeque};
use std::net::Ipv4Addr;

/// A value for each of the addresses that were answered most recently.
pub struct Recent<T> {
    of: HashMap<Ipv4Addr, T>,
    /// The addresses in `of`, with the one answered last at the back.
    order: VecDeque<Ipv4Addr>,
    /// How many addresses are remembered.
    most: usize,
}

impl<T: Default> Recent<T> {
    /// Makes an empty map for at most `most` addresses.
    pub fn new(most: usize) -> Self {
        Self {
            of: HashMap::new(),
            order: VecDeque::new(),
            most,
        }
    }

    /// Returns what is remembered about `ip`.
    pub fn get(&self, ip: &Ipv4Addr) -> Option<&T> {
        self.of.get(ip)
    }

    /// Marks `ip` as answered just now, and returns its value; a new value if `ip` was not known.
    pub fn answered(&mut self, ip: Ipv4Addr) -> &mut T {
        if let Some(i) = self.order.iter().position(|x| *x == ip) {
            self.order.remove(i);
        } else if self.order.len() >= self.most {
            if let Some(oldest) = self.order.pop_front() {
                self.of.remove(&oldest);
            }
        }
        self.order.push_back(ip);
        self.of.entry(ip).or_default()
    }

    /// Forgets every address whose value `keep` refuses.
    pub fn retain(&mut self, mut keep: impl FnMut(&mut T) -> bool) {
        self.of.retain(|_, v| keep(v));
        self.order.retain(|ip| self.of.contains_key(ip));
    }

    /// Returns the values of all addresses.
    pub fn values(&self) -> impl Iterator<Item = &T> {
        self.of.values()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_one_longest_not_answered_goes_first() {
        let ip = |n| Ipv4Addr::new(203, 0, 113, n);
        let mut r = Recent::<u8>::new(3);
        for n in 1..=3 {
            *r.answered(ip(n)) = n;
        }
        assert_eq!(*r.answered(ip(1)), 1, "known, and now the newest");
        *r.answered(ip(4)) = 4;
        assert_eq!(r.get(&ip(2)), None);
        r.retain(|v| *v != 1);
        *r.answered(ip(5)) = 5;
        let held: Vec<_> = (1..=5).filter(|n| r.get(&ip(*n)).is_some()).collect();
        assert_eq!(held, [3, 4, 5]);
    }
}
