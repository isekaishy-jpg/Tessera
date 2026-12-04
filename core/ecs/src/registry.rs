//! Type and runtime component descriptions for a single world.

use crate::WorldId;
use rustc_hash::{FxHashMap, FxHasher};
use std::alloc::Layout;
use std::any::{TypeId, type_name};
use std::collections::HashMap;
use std::fmt;
use std::hash::{BuildHasher, BuildHasherDefault};
use std::sync::Arc;

/// Capacity of the inline descriptor directory. Each lookup probes at most two slots.
pub(crate) const DIRECT_SLOTS: usize = 32;

/// Compact runtime index qualified by its world of registration.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ComponentId {
    /// Owner of the registry.
    pub(crate) world: WorldId,
    /// Index into the descriptor vector.
    pub(crate) index: u32,
}

/// Display name and memory requirements for a component type.
#[derive(Clone, Debug)]
pub struct ComponentInfo {
    /// Diagnostic name for Rust types or registered runtime name.
    name: Arc<str>,
    /// Layout of one value.
    layout: Layout,
    /// Rust type, if this descriptor was registered by type.
    rust_type: Option<TypeId>,
    /// Only the owning world API changes values of this component (`Component::MANAGED`).
    managed: bool,
}

impl ComponentInfo {
    /// Whether only the owning world API changes values of this component.
    pub(crate) fn managed(&self) -> bool {
        self.managed
    }

    /// Full diagnostic Rust type name or explicit runtime name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Memory requirements for one value, including alignment.
    pub fn layout(&self) -> Layout {
        self.layout
    }

    /// Rust type for typed registrations. Runtime data is opaque.
    pub fn rust_type(&self) -> Option<TypeId> {
        self.rust_type
    }
}

/// Error registering a runtime component descriptor.
#[derive(Debug, Eq, PartialEq)]
pub enum RegistryError {
    /// Runtime names must contain at least one non-whitespace character.
    EmptyName,
    /// The same runtime name already has a different layout.
    LayoutConflict(String),
}

impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyName => f.write_str("runtime component name is empty"),
            Self::LayoutConflict(name) => write!(f, "conflicting layout for component {name:?}"),
        }
    }
}

impl std::error::Error for RegistryError {}

/// First inline directory bucket for a type. Typed lookups fold this hash to a constant.
#[inline]
pub(crate) fn type_bucket(ty: TypeId) -> usize {
    BuildHasherDefault::<FxHasher>::default().hash_one(ty) as usize % DIRECT_SLOTS
}

/// Maps Rust types and script-defined component names to world-local descriptors.
pub struct Registry {
    /// Origin for all IDs this registry issues.
    world: WorldId,
    /// Existing component descriptors in registration order.
    entries: Vec<ComponentInfo>,
    /// Lookup of typed components by Rust identity.
    typed: FxHashMap<TypeId, ComponentId>,
    /// A type can occupy its primary slot or the following slot on a collision.
    direct: [Option<(TypeId, ComponentId)>; DIRECT_SLOTS],
    /// Lookup of runtime-defined components by explicit name.
    dynamic: HashMap<Arc<str>, ComponentId>,
}

impl Registry {
    /// Find a descriptor corresponding to another world's registration without creating one.
    pub(crate) fn matching(&self, info: &ComponentInfo) -> Option<ComponentId> {
        match info.rust_type {
            Some(ty) => self.typed.get(&ty).copied(),
            None => self.dynamic.get(&info.name).copied(),
        }
    }

    /// Get the source descriptor by an internally validated local index.
    pub(crate) fn entry(&self, index: usize) -> &ComponentInfo {
        &self.entries[index]
    }

    /// Reject an incompatible runtime definition before beginning a cross-world move.
    pub(crate) fn compatible(&self, info: &ComponentInfo) -> Result<(), RegistryError> {
        if info.rust_type.is_none()
            && let Some(&id) = self.dynamic.get(&info.name)
            && self.entries[id.index as usize].layout != info.layout
        {
            return Err(RegistryError::LayoutConflict(info.name.to_string()));
        }
        Ok(())
    }

    /// Resolve or register a prevalidated descriptor from another world, carrying its managed
    /// flag onto an existing entry as well as a new one.
    pub(crate) fn import(&mut self, info: &ComponentInfo) -> usize {
        if let Some(ty) = info.rust_type {
            if let Some(&id) = self.typed.get(&ty) {
                let entry = &mut self.entries[id.index as usize];
                entry.managed |= info.managed;
                return id.index as usize;
            }
            let id = self.push(info.clone());
            self.index_type(ty, id);
            id.index as usize
        } else {
            self.register_dynamic(&info.name, info.layout)
                .unwrap()
                .index as usize
        }
    }

    /// Preserve descriptor positions and issue all public IDs in the destination namespace.
    pub(crate) fn snapshot(&self, world: WorldId) -> Self {
        let rekey = |id: &ComponentId| ComponentId {
            world,
            index: id.index,
        };
        Self {
            world,
            entries: self.entries.clone(),
            typed: self.typed.iter().map(|(&t, id)| (t, rekey(id))).collect(),
            direct: self
                .direct
                .map(|entry| entry.map(|(t, id)| (t, rekey(&id)))),
            dynamic: self
                .dynamic
                .iter()
                .map(|(n, id)| (Arc::clone(n), rekey(id)))
                .collect(),
        }
    }

    /// Create an empty registry bound to one world.
    pub(crate) fn new(world: WorldId) -> Self {
        Self {
            world,
            entries: Vec::new(),
            typed: Default::default(),
            direct: [None; DIRECT_SLOTS],
            dynamic: HashMap::new(),
        }
    }

    /// Register a Rust type, or return its existing ID.
    pub(crate) fn register<T: Send + Sync + 'static>(&mut self) -> ComponentId {
        let key = TypeId::of::<T>();
        if let Some(&id) = self.typed.get(&key) {
            return id;
        }
        let id = self.push(ComponentInfo {
            name: type_name::<T>().into(),
            layout: Layout::new::<T>(),
            rust_type: Some(key),
            managed: false,
        });
        self.index_type(key, id);
        id
    }

    /// Record that only the owning world API changes values of the component at `index`.
    pub(crate) fn set_managed(&mut self, index: usize) {
        self.entries[index].managed = true;
    }

    /// Register opaque runtime data. A repeated name must have the same layout.
    pub(crate) fn register_dynamic(
        &mut self,
        name: &str,
        layout: Layout,
    ) -> Result<ComponentId, RegistryError> {
        if name.trim().is_empty() {
            return Err(RegistryError::EmptyName);
        }
        if let Some(&id) = self.dynamic.get(name) {
            return if self.entries[id.index as usize].layout == layout {
                Ok(id)
            } else {
                Err(RegistryError::LayoutConflict(name.into()))
            };
        }
        let name = Arc::<str>::from(name);
        let id = self.push(ComponentInfo {
            name: Arc::clone(&name),
            layout,
            rust_type: None,
            managed: false,
        });
        self.dynamic.insert(name, id);
        Ok(id)
    }

    /// Look up a runtime descriptor by its explicit name.
    pub(crate) fn dynamic(&self, name: &str) -> Option<ComponentId> {
        self.dynamic.get(name).copied()
    }

    /// Look up the ID of a previously registered Rust type.
    #[inline]
    pub fn find<T: 'static>(&self) -> Option<ComponentId> {
        let ty = TypeId::of::<T>();
        for slot in Self::buckets(ty) {
            // Entries never move or disappear, so an empty slot also rules out overflow.
            let (registered, id) = self.direct[slot]?;
            if registered == ty {
                return Some(id);
            }
        }
        self.typed.get(&ty).copied()
    }

    /// Both probe positions fold to constants for a monomorphized type.
    #[inline]
    fn buckets(ty: TypeId) -> [usize; 2] {
        let first = type_bucket(ty);
        [first, (first + 1) % DIRECT_SLOTS]
    }

    /// Preserve the authoritative mapping even when both direct slots are occupied.
    fn index_type(&mut self, ty: TypeId, id: ComponentId) {
        self.typed.insert(ty, id);
        for slot in Self::buckets(ty) {
            if self.direct[slot].is_none() {
                self.direct[slot] = Some((ty, id));
                break;
            }
        }
    }

    /// Installed descriptors in their stable registration order.
    pub(crate) fn entries(&self) -> impl Iterator<Item = (ComponentId, &ComponentInfo)> {
        self.entries.iter().enumerate().map(|(i, info)| {
            (
                ComponentId {
                    world: self.world,
                    index: i as u32,
                },
                info,
            )
        })
    }

    /// Read a descriptor by ID. Foreign registry IDs do not resolve.
    pub fn get(&self, id: ComponentId) -> Option<&ComponentInfo> {
        if id.world != self.world {
            return None;
        }
        self.entries.get(id.index as usize)
    }

    /// Assign the next index once validation completes.
    fn push(&mut self, info: ComponentInfo) -> ComponentId {
        let index = u32::try_from(self.entries.len()).expect("exhausted ECS component types");
        self.entries.push(info);
        ComponentId {
            world: self.world,
            index,
        }
    }
}
