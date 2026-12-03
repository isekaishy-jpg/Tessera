//! Stable UID lookup using compact pages for sequentially allocated entity slots.

use crate::Uid;
use rustc_hash::FxHashMap;
use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(test)]
#[path = "../tests/boundaries/uid_pages.rs"]
mod tests;

/// One block amortizes process-wide ID allocation and reverse lookup.
const SIZE: usize = 256;

/// Maximum number of missing page numbers to bridge in the compact directory.
const MAX_GAP: u64 = 8;

/// Next process-local block and occupied imported blocks beyond that frontier.
static ISSUER: Mutex<(u64, BTreeSet<u64>)> = Mutex::new((1, BTreeSet::new()));

/// Published import generation. Cached blocks from earlier generations are retired.
static IMPORTS: AtomicU64 = AtomicU64::new(0);

/// Reserve external IDs only after a complete import has been validated. Loads pass UIDs in
/// ascending order, so each page's run is adjacent and reaches the shared set once.
pub(crate) fn import(uids: &[Uid]) {
    if uids.is_empty() {
        return;
    }
    let mut issuer = ISSUER.lock().unwrap();
    let first = issuer.0;
    let mut previous = None;
    let pages = uids.iter().map(|uid| uid.get() / SIZE as u64);
    issuer
        .1
        .extend(pages.filter(|&page| page >= first && previous.replace(page) != Some(page)));
    IMPORTS.fetch_add(1, Ordering::Release);
}

/// A sequential run needs only its base slot. Irregular assignment materializes the slot map.
#[derive(Clone)]
struct Page {
    /// Slot corresponding to offset zero under wrapping arithmetic.
    base: u32,
    /// Explicit slots after the first nonsequential insertion.
    slots: Option<Box<[u32; SIZE]>>,
    /// Number of live UIDs in this page.
    count: usize,
}

impl Page {
    /// Create the run that will contain the given offset and entity slot.
    fn new(offset: usize, slot: u32) -> Self {
        Self {
            base: slot.wrapping_sub(offset as u32),
            slots: None,
            count: 0,
        }
    }

    /// Return the candidate slot. The caller verifies that it still owns the requested UID.
    fn slot(&self, offset: usize) -> u32 {
        self.slots
            .as_ref()
            .map_or_else(|| self.base.wrapping_add(offset as u32), |s| s[offset])
    }

    /// Record a live mapping, expanding irregular pages once.
    fn insert(&mut self, offset: usize, slot: u32) {
        if self.slot(offset) != slot {
            let slots = self.slots.get_or_insert_with(|| {
                Box::new(std::array::from_fn(|i| self.base.wrapping_add(i as u32)))
            });
            slots[offset] = slot;
        }
        self.count += 1;
    }
}

/// Index of live stable identities in one world.
#[derive(Default)]
pub(crate) struct Identities {
    /// Compact directory for nearby UID blocks, including small gaps from other worlds.
    pages: Vec<Option<Page>>,
    /// Page number at directory offset zero.
    first: u64,
    /// Pages separated by large gaps (for example when importing another world's data).
    other: FxHashMap<u64, Page>,
    /// Next unused UID inside this world's reserved block, or zero before initial allocation.
    cursor: u64,
    /// Generation of the process block containing cursor.
    imports: u64,
    /// Total live entities.
    pub(crate) len: usize,
}

impl Identities {
    /// Allocate the next fresh ID, reserving a process-unique page on exhaustion.
    #[inline]
    pub(crate) fn allocate(&mut self) -> Uid {
        if self.cursor.is_multiple_of(SIZE as u64)
            || self.imports != IMPORTS.load(Ordering::Acquire)
        {
            self.refill();
        }
        let raw = self.cursor;
        self.cursor += 1;
        Uid::new(raw).expect("reserved pages hold nonzero identities")
    }

    /// Allocate a page without colliding with an imported identity from any world.
    #[cold]
    fn refill(&mut self) {
        let mut issuer = ISSUER.lock().unwrap();
        loop {
            let page = issuer.0;
            assert!(
                page < u64::MAX / SIZE as u64,
                "exhausted ECS stable identities"
            );
            issuer.0 += 1;
            if !issuer.1.remove(&page) {
                self.cursor = page * SIZE as u64;
                self.imports = IMPORTS.load(Ordering::Relaxed);
                drop(issuer);
                self.focus(page);
                return;
            }
        }
    }

    /// Follow a new local allocation range after a large gap. Imports alone never move it.
    fn focus(&mut self, key: u64) {
        if !self.pages.is_empty()
            && key.wrapping_sub(self.first) <= self.pages.len() as u64 + MAX_GAP
        {
            return;
        }
        for (offset, page) in std::mem::take(&mut self.pages).into_iter().enumerate() {
            if let Some(page) = page {
                self.other.insert(self.first + offset as u64, page);
            }
        }
        self.first = key;
        self.pages.push(self.other.remove(&key));
    }

    /// Register a validated UID and slot.
    #[inline]
    pub(crate) fn insert(&mut self, uid: Uid, slot: u32) {
        let raw = uid.get();
        let key = raw / SIZE as u64;
        let offset = (raw % SIZE as u64) as usize;
        if self.pages.is_empty() {
            self.first = key;
        }
        let index = key.wrapping_sub(self.first);
        let page = if index < self.pages.len() as u64 {
            self.pages[index as usize].get_or_insert_with(|| Page::new(offset, slot))
        } else if index <= self.pages.len() as u64 + MAX_GAP {
            // Lookup and removal consult only this directory inside its window.
            for i in self.pages.len()..=index as usize {
                self.pages.push(self.other.remove(&(self.first + i as u64)));
            }
            self.pages[index as usize].get_or_insert_with(|| Page::new(offset, slot))
        } else {
            self.other
                .entry(key)
                .or_insert_with(|| Page::new(offset, slot))
        };
        page.insert(offset, slot);
        self.len += 1;
    }

    /// Resolve a candidate slot. The world validates UID equality before publishing the handle.
    #[inline]
    fn slot(&self, uid: Uid) -> Option<u32> {
        let raw = uid.get();
        let key = raw / SIZE as u64;
        let index = key.wrapping_sub(self.first);
        let page = if index < self.pages.len() as u64 {
            self.pages[index as usize].as_ref()?
        } else {
            self.other.get(&key)?
        };
        Some(page.slot((raw % SIZE as u64) as usize))
    }

    /// Sequential allocation starts at slot zero. Verify the prediction against the live UID
    /// before consulting the page map for imported, recycled or interleaved allocations.
    #[inline]
    pub(crate) fn resolve(&self, uid: Uid, owners: &[Option<Uid>]) -> Option<u32> {
        let predicted = uid.get().wrapping_sub(self.first * SIZE as u64);
        if predicted < owners.len() as u64 && owners[predicted as usize] == Some(uid) {
            return Some(predicted as u32);
        }
        let slot = self.slot(uid)?;
        (owners.get(slot as usize) == Some(&Some(uid))).then_some(slot)
    }

    /// Retire a live mapping; release its page as soon as the last owner leaves.
    pub(crate) fn remove(&mut self, uid: Uid) {
        self.retire_page(uid.get() / SIZE as u64, 1);
    }

    /// Group adjacent retired owners by page, including pages from imported scenes.
    pub(crate) fn remove_batch(&mut self, uids: impl Iterator<Item = Uid>) {
        let mut pages = uids.map(|uid| uid.get() / SIZE as u64);
        let Some(mut current) = pages.next() else {
            return;
        };
        let mut count = 1;
        for page in pages {
            if page == current {
                count += 1;
            } else {
                self.retire_page(current, count);
                current = page;
                count = 1;
            }
        }
        self.retire_page(current, count);
    }

    /// Release one or more known live mappings and reclaim an emptied page.
    #[inline]
    fn retire_page(&mut self, key: u64, count: usize) {
        self.len -= count;
        let index = key.wrapping_sub(self.first);
        if index < self.pages.len() as u64 {
            let entry = &mut self.pages[index as usize];
            let p = entry.as_mut().unwrap();
            p.count -= count;
            if p.count == 0 {
                *entry = None;
            }
        } else {
            let page = self.other.get_mut(&key).unwrap();
            page.count -= count;
            if page.count == 0 {
                self.other.remove(&key);
            }
        }
    }

    /// Preserve live mappings. The clone must reserve a new allocation block for its own spawns.
    pub(crate) fn snapshot(&self) -> Self {
        Self {
            pages: self.pages.clone(),
            first: self.first,
            other: self.other.clone(),
            cursor: 0,
            imports: 0,
            len: self.len,
        }
    }

    /// Compact the largest group of nearby occupied pages. Prefer a shorter span, then
    /// a lower starting page when groups contain the same number of pages.
    pub(crate) fn trim(&mut self) {
        if self.other.is_empty() && self.pages.iter().all(Option::is_some) {
            self.pages.shrink_to_fit();
            self.other.shrink_to_fit();
            return;
        }
        let mut live: Vec<_> = self.other.drain().collect();
        for (i, page) in self.pages.drain(..).enumerate() {
            if let Some(page) = page {
                live.push((self.first + i as u64, page));
            }
        }
        live.sort_unstable_by_key(|entry| entry.0);
        let best = live
            .chunk_by(|a, b| b.0 - a.0 <= MAX_GAP + 1)
            .min_by_key(|group| {
                let span = group.last().unwrap().0 - group[0].0;
                (Reverse(group.len()), span, group[0].0)
            });
        if let Some(group) = best {
            self.first = group[0].0;
            let last = group.last().unwrap().0;
            self.pages
                .resize_with((last - self.first + 1) as usize, || None);
            for (key, page) in live {
                if (self.first..=last).contains(&key) {
                    self.pages[(key - self.first) as usize] = Some(page);
                } else {
                    self.other.insert(key, page);
                }
            }
        }
        self.pages.shrink_to_fit();
        self.other.shrink_to_fit();
    }
}
