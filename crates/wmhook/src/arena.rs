//! Book-keeping of a fixed address range handed out in page-sized pieces:
//! the game's large allocations, kept below 4 GB (see `hook::low_memory`).
//! Only addresses are tracked here; committing and releasing the memory is
//! the caller's job, so this part is plain and testable.

use std::collections::{BTreeMap, HashMap};

pub const PAGE: usize = 0x1000;

pub struct Arena {
    start: usize,
    end: usize,
    /// Free ranges: start -> length, never adjacent (they are merged).
    free: BTreeMap<usize, usize>,
    /// Handed-out ranges: start -> length.
    used: HashMap<usize, usize>,
}

impl Arena {
    pub fn new(start: usize, length: usize) -> Arena {
        let start = (start + PAGE - 1) & !(PAGE - 1);
        let length = length & !(PAGE - 1);
        let mut free = BTreeMap::new();
        if length > 0 {
            free.insert(start, length);
        }
        Arena { start, end: start + length, free, used: HashMap::new() }
    }

    pub fn contains(&self, address: usize) -> bool {
        (self.start..self.end).contains(&address)
    }

    /// A page-aligned range of at least `size` bytes (first fit), or `None`.
    pub fn alloc(&mut self, size: usize) -> Option<(usize, usize)> {
        let length = size.max(1).checked_add(PAGE - 1)? & !(PAGE - 1);
        let (&at, &free_length) = self.free.iter().find(|(_, l)| **l >= length)?;
        self.free.remove(&at);
        if free_length > length {
            self.free.insert(at + length, free_length - length);
        }
        self.used.insert(at, length);
        Some((at, length))
    }

    /// The length of the range handed out at `address`.
    pub fn size_of(&self, address: usize) -> Option<usize> {
        self.used.get(&address).copied()
    }

    /// Takes a range back; returns its length, `None` if it was not ours.
    pub fn free(&mut self, address: usize) -> Option<usize> {
        let length = self.used.remove(&address)?;
        let mut start = address;
        let mut total = length;
        // Merge with the free range just before and just after.
        if let Some((&before, &before_length)) = self.free.range(..address).next_back()
            && before + before_length == address
        {
            self.free.remove(&before);
            start = before;
            total += before_length;
        }
        if let Some(after_length) = self.free.remove(&(address + length)) {
            total += after_length;
        }
        self.free.insert(start, total);
        Some(length)
    }

    /// Bytes handed out.
    pub fn in_use(&self) -> usize {
        self.used.values().sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hands_out_pages_and_takes_them_back() {
        let mut a = Arena::new(0x10000, 0x10000);
        let (x, lx) = a.alloc(10).unwrap();
        assert_eq!((x, lx), (0x10000, PAGE));
        let (y, ly) = a.alloc(PAGE + 1).unwrap();
        assert_eq!((y, ly), (0x11000, 2 * PAGE));
        assert_eq!(a.size_of(y), Some(2 * PAGE));
        assert!(a.contains(y) && !a.contains(0x20000));
        assert_eq!(a.in_use(), 3 * PAGE);
        assert_eq!(a.free(x), Some(PAGE));
        assert_eq!(a.free(x), None);
        assert_eq!(a.free(0x12345), None);
        // The freed first page is reused for a small request.
        assert_eq!(a.alloc(1).unwrap().0, 0x10000);
    }

    #[test]
    fn freed_neighbours_merge_and_full_means_none() {
        let mut a = Arena::new(0, 4 * PAGE);
        let p: Vec<usize> = (0..4).map(|_| a.alloc(PAGE).unwrap().0).collect();
        assert!(a.alloc(1).is_none());
        a.free(p[1]);
        a.free(p[2]);
        // Two free pages in a row: a two-page request fits there.
        assert_eq!(a.alloc(2 * PAGE).unwrap().0, p[1]);
        a.free(p[0]);
        a.free(p[3]);
        a.free(p[1]);
        assert_eq!(a.alloc(4 * PAGE).unwrap().0, 0);
        assert!(a.alloc(usize::MAX).is_none());
    }
}
