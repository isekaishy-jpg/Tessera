//! Type and runtime component descriptions for a single world.

use crate::entity::WorldId;
use std::alloc::Layout;
use std::any::{TypeId, type_name};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

/// Compact runtime index qualified by its world of registration.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ComponentId {
    /// Owner of the registry.
    world: WorldId,
    /// Index into the descriptor vector.
    index: u32,
}

/// Display name and memory requirements for a component type.
#[derive(Debug)]
pub struct ComponentInfo {
    /// Diagnostic name for Rust types or registered runtime name.
    name: Arc<str>,
    /// Layout of one value.
    layout: Layout,
    /// Rust type, if this descriptor was registered by type.
    rust_type: Option<TypeId>,
}

impl ComponentInfo {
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

/// Maps Rust types and script-defined component names to world-local descriptors.
pub struct Registry {
    /// Origin for all IDs this registry issues.
    world: WorldId,
    /// Existing component descriptors in registration order.
    entries: Vec<ComponentInfo>,
    /// Lookup of typed components by Rust identity.
    typed: HashMap<TypeId, ComponentId>,
    /// Lookup of runtime-defined components by explicit name.
    dynamic: HashMap<Arc<str>, ComponentId>,
}

impl Registry {
    /// Create an empty registry bound to one world.
    pub(crate) fn new(world: WorldId) -> Self {
        Self {
            world,
            entries: Vec::new(),
            typed: HashMap::new(),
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
        });
        self.typed.insert(key, id);
        id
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
        });
        self.dynamic.insert(name, id);
        Ok(id)
    }

    /// Look up the ID of a previously registered Rust type.
    pub fn find<T: 'static>(&self) -> Option<ComponentId> {
        self.typed.get(&TypeId::of::<T>()).copied()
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
