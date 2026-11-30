//! Reference reachability for registered automatic entity traversal.
use super::{Kind, Reflect, Schema};
use crate::Entity;
use rustc_hash::FxHashSet;
use std::any::TypeId;
use std::collections::HashMap;

/// Concrete types that can reach an entity through the root schema.
pub(crate) struct References(FxHashSet<TypeId>);

impl References {
    /// Mark parents of entity nodes to a fixed point, including recursive container cycles.
    pub(super) fn new(nodes: &[Kind], ids: HashMap<TypeId, usize>) -> Self {
        let mut parents = vec![Vec::new(); nodes.len()];
        let mut marked = vec![false; nodes.len()];
        let mut pending = Vec::new();
        for (id, kind) in nodes.iter().enumerate() {
            let mut edge = |child: usize| {
                // Registration separately validates handwritten child indices.
                if let Some(links) = parents.get_mut(child) {
                    links.push(id);
                }
            };
            match kind {
                Kind::Entity => {
                    marked[id] = true;
                    pending.push(id);
                }
                Kind::Struct(fields) => fields.iter().for_each(|f| edge(f.node)),
                Kind::Enum(variants) => {
                    for v in variants {
                        v.fields.iter().for_each(|f| edge(f.node));
                    }
                }
                Kind::List(child) | Kind::Array(child, 1..) => edge(*child),
                Kind::Map(key, value) => {
                    edge(*key);
                    edge(*value);
                }
                _ => {}
            }
        }
        while let Some(child) = pending.pop() {
            for &parent in &parents[child] {
                if !std::mem::replace(&mut marked[parent], true) {
                    pending.push(parent);
                }
            }
        }
        Self(
            ids.into_iter()
                .filter_map(|(ty, id)| marked[id].then_some(ty))
                .collect(),
        )
    }

    /// Whether a value of this type may require automatic traversal.
    pub(crate) fn contains<T: Reflect>(&self) -> bool {
        self.0.contains(&TypeId::of::<T>())
    }

    /// Bind this registered plan to one clone or transfer's entity translation.
    pub(crate) fn bind<'a>(&'a self, map: &'a dyn Fn(Entity) -> Entity) -> EntityMapper<'a> {
        EntityMapper {
            references: self,
            map,
        }
    }
}

/// Entity translation restricted to the types reachable in a reflected value's schema.
pub struct EntityMapper<'a> {
    /// Type membership compiled with this root.
    references: &'a References,
    /// Translation supplied by the owning world operation.
    pub(super) map: &'a dyn Fn(Entity) -> Entity,
}

impl EntityMapper<'_> {
    /// Apply a standalone translation. World registrations reuse their compiled plan.
    pub fn apply<T: Reflect>(value: &mut T, map: &dyn Fn(Entity) -> Entity) {
        let (_, references, _) = Schema::planned::<T>();
        references.bind(map).visit(value);
    }

    /// Visit a nested value only when its type can contain an entity.
    pub fn visit<T: Reflect>(&self, value: &mut T) {
        if self.references.contains::<T>() {
            value.remap_with(self);
        }
    }

    /// Classify the homogeneous element or key type before iterating its collection.
    pub(crate) fn contains<T: Reflect>(&self) -> bool {
        self.references.contains::<T>()
    }
}
