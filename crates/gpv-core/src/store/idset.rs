//! Set of identifiers read from files, for the passes that must count each
//! version once.
//!
//! A bitmap as long as the largest identifier would let one damaged key
//! claim any amount of memory (`tests/fuzz_store.rs` found 60 GB, and an
//! abort). Here the bitmap is cut into pages allocated when first used:
//! the memory follows the identifiers actually read. They come in order,
//! so the current page is kept at hand.

use std::collections::HashMap;

/// Words of a page: 4 096 identifiers.
const WORDS: usize = 64;

/// Identifiers seen so far.
#[derive(Default)]
pub struct IdSet {
    current: Option<(u64, Box<[u64; WORDS]>)>,
    others: HashMap<u64, Box<[u64; WORDS]>>,
}

impl IdSet {
    /// Adds `id`; true if it was not there yet.
    pub fn insert(&mut self, id: u64) -> bool {
        let page = id >> 12;
        if self.current.as_ref().is_none_or(|(p, _)| *p != page) {
            let next = self
                .others
                .remove(&page)
                .unwrap_or_else(|| Box::new([0; WORDS]));
            if let Some((p, words)) = self.current.replace((page, next)) {
                self.others.insert(p, words);
            }
        }
        let bit = 1_u64 << (id & 63);
        let word = ((id >> 6) & 63) as usize;
        match self.current.as_mut().and_then(|(_, w)| w.get_mut(word)) {
            Some(w) if *w & bit == 0 => {
                *w |= bit;
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_identifier_counts_once_whatever_its_size() {
        let mut s = IdSet::default();
        let ids = [
            0,
            1,
            63,
            64,
            4095,
            4096,
            7,
            1 << 40,
            u64::MAX,
            4097,
            1 << 63,
        ];
        for id in ids {
            assert!(s.insert(id), "{id}");
        }
        for id in ids {
            assert!(!s.insert(id), "{id}");
        }
        assert!(s.insert(2) && s.insert(u64::MAX - 1));
    }
}
