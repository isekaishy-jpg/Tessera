//! Component storage policies and errors from structural changes.

use crate::reflect::{self, DynError, RegisterComponent};
use crate::{ComponentId, Entity, ReflectError, RegistryError, Uid};
use smallvec::SmallVec;
use std::fmt;

/// Contiguous per-entity list with inline capacity N and automatic heap spill.
pub type Buffer<T, const N: usize> = SmallVec<[T; N]>;

impl<T: Clone + Send + Sync + 'static, const N: usize> Component for Buffer<T, N> {}

/// Per-type storage policy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Storage {
    /// Contiguous values grouped into matching archetypes.
    #[default]
    Dense,
    /// A separate dense set for frequently added and removed data.
    Sparse,
    /// Packed membership bits for zero-sized tags without destructors.
    Toggle,
}

/// Rebind nested local handles when their targets move or the world is cloned.
///
/// The value is a private copy. An error aborts the clone, move or merge before anything is
/// published.
pub type EntityRemapper<T> = fn(&mut T, &dyn Fn(Entity) -> Entity) -> reflect::Result<()>;

/// A Rust value that can be stored, moved and cloned by a world.
///
/// The derive diagnoses unknown storage policies.
///
/// ```compile_fail
/// #[derive(Clone, tessera_ecs::Component)]
/// #[component(storage = "unknown")]
/// struct Score(u32);
/// ```
pub trait Component: Clone + Send + Sync + 'static {
    /// Dense by default. Sparse and toggle membership changes preserve archetype membership.
    const STORAGE: Storage = Storage::Dense;

    /// Managed values are exposed for reading and can only be changed by their owning world API.
    const MANAGED: bool = false;

    /// Supply a visitor for nested entity handles. The mapper preserves external handles.
    const REMAP: Option<EntityRemapper<Self>> = None;

    /// Optional field-schema installer for reflective Rust components.
    const REFLECT: Option<RegisterComponent<Self>> = None;
}

/// Errors detected before applying a structural change.
#[derive(Debug, PartialEq, Eq)]
pub enum StorageError {
    /// A reflection registration conflicts with another stable schema, or a transfer's
    /// entity remap failed.
    Reflection(ReflectError),
    /// A hierarchy or prefab definition would become its own ancestor.
    RelationCycle,
    /// Traversal requires a directed, single-parent relation.
    ExpectedHierarchy,
    /// Local inputs and propagated outputs must be distinct component types.
    AliasedPropagation,
    /// A path segment is empty or contains a separator.
    InvalidName,
    /// Two siblings would have the same indexed name.
    DuplicateName(String),
    /// Only a prefab definition can be instantiated or selected as an explicit base.
    ExpectedPrefab(Entity),
    /// A generic write would bypass the consistency rules of a world-managed component.
    ManagedComponent(&'static str),
    /// The bundle builder belongs to another world.
    ForeignBundle,
    /// The entity is absent, stale, pending or belongs to another world.
    MissingEntity(Entity),
    /// The input list asked to move an entity more than once.
    DuplicateEntity(Entity),
    /// The destination already owns this UID.
    DuplicateUid(Uid),
    /// Runtime name already registered with an incompatible layout.
    Registry(RegistryError),
    /// Only a zero-sized value without drop glue can use packed toggle membership.
    InvalidToggle(&'static str),
    /// A bundle contains the same component twice.
    DuplicateComponent(ComponentId),
    /// The component ID is foreign, or its storage or registration does not support the
    /// requested operation.
    InvalidComponent(ComponentId),
    /// Runtime data must exactly fill the registered byte layout.
    InvalidSize {
        /// Expected size in bytes.
        expected: usize,
        /// Supplied size in bytes.
        actual: usize,
    },
    /// The live entity does not hold the component an update needs.
    MissingComponent(Entity, ComponentId),
    /// A value does not build for its component, or a selected part of it is absent.
    Value(DynError),
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Reflection(err) => err.fmt(f),
            Self::RelationCycle => f.write_str("relationship would create an ancestry cycle"),
            Self::ExpectedHierarchy => f.write_str("expected a directed exclusive relationship"),
            Self::AliasedPropagation => f.write_str("propagation input aliases its output"),
            Self::InvalidName => f.write_str("expected a nonempty name without the path separator"),
            Self::DuplicateName(name) => write!(f, "sibling already named {name}"),
            Self::ExpectedPrefab(e) => write!(f, "entity {e:?} is not a prefab"),
            Self::ManagedComponent(name) => write!(f, "{name} is maintained by its world API"),
            Self::ForeignBundle => f.write_str("bundle belongs to a different world"),
            Self::MissingEntity(e) => write!(f, "entity {e:?} is not live in this world"),
            Self::DuplicateEntity(e) => write!(f, "duplicate input entity {e:?}"),
            Self::DuplicateUid(uid) => write!(f, "destination already owns {uid:?}"),
            Self::Registry(err) => err.fmt(f),
            Self::InvalidToggle(name) => {
                write!(f, "toggle {name} must be zero-sized without drop glue")
            }
            Self::DuplicateComponent(id) => write!(f, "duplicate component {id:?}"),
            Self::InvalidComponent(id) => {
                write!(
                    f,
                    "component {id:?} is foreign or does not support this operation"
                )
            }
            Self::InvalidSize { expected, actual } => {
                write!(f, "component expects {expected} bytes, received {actual}")
            }
            Self::MissingComponent(e, id) => write!(f, "entity {e:?} has no component {id:?}"),
            Self::Value(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for StorageError {}
