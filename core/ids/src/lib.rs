//! Entity handles, world tags and stable identities shared by Tessera crates.
//!
//! An [`Entity`] names one incarnation of a slot in the world that issued its [`WorldId`]. A
//! [`Uid`] names an entity independently of its world and slot.

#![forbid(unsafe_code)]

use std::num::{NonZeroU32, NonZeroU64};
use std::sync::atomic::{AtomicU32, Ordering};

/// World tag shared by runtime entity and component handles. Tags order by issue.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct WorldId(NonZeroU32);

impl WorldId {
    /// Issue one tag for the life of the process. Refuse to wrap onto an existing world.
    pub fn issue() -> Self {
        static LAST: AtomicU32 = AtomicU32::new(0);

        let last = LAST
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("exhausted ECS world identities");
        Self(NonZeroU32::new(last + 1).unwrap())
    }
}

/// Runtime handle to one incarnation of an entity in its originating world.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Entity {
    /// Originating world.
    world: WorldId,
    /// Slot in the world's entity directory.
    index: u32,
    /// Incarnation of this slot.
    generation: u32,
}

impl Entity {
    /// The handle of incarnation `generation` of slot `index` in `world`.
    #[inline]
    pub const fn new(world: WorldId, index: u32, generation: u32) -> Self {
        Self {
            world,
            index,
            generation,
        }
    }

    /// Originating world.
    #[inline]
    pub const fn world(self) -> WorldId {
        self.world
    }

    /// Slot in the world's entity directory.
    #[inline]
    pub const fn index(self) -> u32 {
        self.index
    }

    /// Incarnation of this slot.
    #[inline]
    pub const fn generation(self) -> u32 {
        self.generation
    }
}

/// Stable identity allocated independently of an entity's runtime slot.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Uid(NonZeroU64);

impl Uid {
    /// The identity with numeric value `raw`, or `None` for zero.
    #[inline]
    pub const fn new(raw: u64) -> Option<Self> {
        match NonZeroU64::new(raw) {
            Some(raw) => Some(Self(raw)),
            None => None,
        }
    }

    /// Numeric value of the stable ID.
    #[inline]
    pub const fn get(self) -> u64 {
        self.0.get()
    }
}
