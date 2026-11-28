//! Stable UID lookup using compact pages for sequentially allocated entity slots.

use crate::Uid;
use rustc_hash::FxHashMap;
use std::collections::BTreeSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// One block amortizes process-wide ID allocation and reverse lookup.
const SIZE: usize = 256;

/// Next process-local block and occupied imported blocks beyond that frontier.
static ISSUER: Mutex<(u64, BTreeSet<u64>)> = Mutex::new((1, BTreeSet::new()));
/// Published import generation. Cached blocks from earlier generations are retired.
static IMPORTS: AtomicU64 = AtomicU64::new(0);

/// Reserve external IDs only after a complete import has been validated.
pub(crate) fn import(uids: &[Uid]) {
    if uids.is_empty() {
        return;
    }
    let mut issuer = ISSUER.lock().unwrap();
    let first = issuer.0;
    let pages = uids.iter().map(|uid| uid.get() / SIZE as u64);
    issuer.1.extend(pages.filter(|&page| page >= first));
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
    /// Compact directory for contiguous process UID blocks owned by this world.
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
        Uid::allocated(raw)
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
                return;
            }
        }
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
        } else if index == self.pages.len() as u64 && !self.other.contains_key(&key) {
            self.pages.push(Some(Page::new(offset, slot)));
            self.pages.last_mut().unwrap().as_mut().unwrap()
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
        let key = uid.get() / SIZE as u64;
        self.len -= 1;
        let index = key.wrapping_sub(self.first);
        if index < self.pages.len() as u64 {
            let entry = &mut self.pages[index as usize];
            let p = entry.as_mut().unwrap();
            p.count -= 1;
            if p.count == 0 {
                *entry = None;
            }
        } else {
            let page = self.other.get_mut(&key).unwrap();
            page.count -= 1;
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

    /// Release directory space left by a long succession of retired UID pages.
    pub(crate) fn trim(&mut self) {
        let start = self.pages.iter().position(Option::is_some);
        if let Some(start) = start {
            let end = self.pages.iter().rposition(Option::is_some).unwrap() + 1;
            self.pages.truncate(end);
            self.pages.drain(..start);
            self.first += start as u64;
        } else {
            self.pages.clear();
            if let Some(&key) = self.other.keys().next() {
                self.first = key;
                self.pages.push(self.other.remove(&key));
            }
        }
        self.pages.shrink_to_fit();
        self.other.shrink_to_fit();
    }
}
