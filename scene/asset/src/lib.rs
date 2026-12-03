//! Typed asset ownership shared between worlds. World files store the asset's path.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock, Weak};
use tessera_ecs::Component;
use tessera_reflect::{
    Decoder, Encoder, Kind, Reflect, ReflectError, Result, SchemaBuilder, Value,
};

/// Paths owned by live asset slots in one registry.
type Directory<A> = Mutex<HashMap<Arc<str>, Weak<Slot<A>>>>;

/// A shared catalog. Insert a clone as a resource in each world that decodes these handles.
pub struct Assets<A>(Arc<Directory<A>>);

impl<A> Default for Assets<A> {
    fn default() -> Self {
        Self(Arc::default())
    }
}

impl<A> Clone for Assets<A> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<A> Assets<A> {
    /// Find the existing strong slot or create an unloaded slot for this exact path.
    pub fn get(&self, path: &str) -> Handle<A> {
        let mut entries = self.0.lock().unwrap();
        if let Some(slot) = entries.get(path).and_then(Weak::upgrade) {
            return Handle(slot);
        }
        let path: Arc<str> = path.into();
        let slot = Arc::new(Slot {
            path: path.clone(),
            owner: Arc::downgrade(&self.0),
            value: RwLock::default(),
        });
        entries.insert(path, Arc::downgrade(&slot));
        Handle(slot)
    }

    /// Remember a path without creating or retaining a loaded slot.
    pub fn weak(&self, path: &str) -> WeakHandle<A> {
        let entries = self.0.lock().unwrap();
        match entries.get_key_value(path) {
            Some((name, slot)) => WeakHandle {
                path: name.clone(),
                owner: Arc::downgrade(&self.0),
                slot: slot.clone(),
            },
            None => WeakHandle {
                path: path.into(),
                owner: Arc::downgrade(&self.0),
                slot: Weak::new(),
            },
        }
    }
}

/// Owns the payload independently of the worlds referring to it.
struct Slot<A> {
    /// Stable persistence identity within the registry.
    path: Arc<str>,
    /// Weak link permits the registry itself to be dropped while handles remain.
    owner: Weak<Directory<A>>,
    /// Readers may hold an earlier loaded revision across replacement.
    value: RwLock<Option<Arc<A>>>,
}

impl<A> Drop for Slot<A> {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.upgrade() {
            let mut entries = owner.lock().unwrap();
            if entries
                .get(&self.path)
                .is_some_and(|w| std::ptr::eq(w.as_ptr(), self))
            {
                entries.remove(&self.path);
            }
        }
    }
}

/// Strong reference to one typed asset slot. Clones keep its payload alive.
pub struct Handle<A>(Arc<Slot<A>>);

impl<A> Clone for Handle<A> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<A> Handle<A> {
    /// Stable path saved for this reference.
    pub fn path(&self) -> &str {
        &self.0.path
    }

    /// Borrow the current payload through an independently owned revision.
    pub fn value(&self) -> Option<Arc<A>> {
        self.0.value.read().unwrap().clone()
    }

    /// Publish a loaded revision and return the previous payload, if any.
    pub fn replace(&self, value: A) -> Option<Arc<A>> {
        self.0.value.write().unwrap().replace(Arc::new(value))
    }

    /// Retain the path without retaining the payload.
    pub fn downgrade(&self) -> WeakHandle<A> {
        WeakHandle {
            path: self.0.path.clone(),
            owner: self.0.owner.clone(),
            slot: Arc::downgrade(&self.0),
        }
    }
}

/// A path that can recover a live slot from its registry, including after a reload.
pub struct WeakHandle<A> {
    /// Remains available after the asset unloads.
    path: Arc<str>,
    /// Registry to consult when the original slot has expired.
    owner: Weak<Directory<A>>,
    /// Direct access while the original slot is live.
    slot: Weak<Slot<A>>,
}

impl<A> Clone for WeakHandle<A> {
    fn clone(&self) -> Self {
        Self {
            path: self.path.clone(),
            owner: self.owner.clone(),
            slot: self.slot.clone(),
        }
    }
}

impl<A> WeakHandle<A> {
    /// Stable path saved even while the asset is unloaded.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Acquire a strong handle only if the slot is already live.
    pub fn upgrade(&self) -> Option<Handle<A>> {
        self.slot
            .upgrade()
            .or_else(|| {
                self.owner
                    .upgrade()?
                    .lock()
                    .unwrap()
                    .get(&self.path)?
                    .upgrade()
            })
            .map(Handle)
    }
}

/// Apply the common path encoding with each handle's ownership-specific lookup.
macro_rules! asset_component {
    ($handle:ident, $lookup:ident) => {
        impl<A: Send + Sync + 'static> Component for $handle<A> {}

        impl<A: Send + Sync + 'static> Reflect for $handle<A> {
            fn describe(_: &mut SchemaBuilder) -> Kind {
                Kind::String
            }

            fn encode(&self, out: &mut Encoder<'_>) -> Result<()> {
                out.count(self.path().len())?;
                out.raw(self.path().as_bytes());
                Ok(())
            }

            fn decode(input: &mut Decoder<'_, '_>, _: usize) -> Result<Self> {
                let path = input.string()?;
                let assets = input.resource::<Assets<A>>().ok_or_else(|| {
                    ReflectError(format!(
                        "missing asset registry for {}",
                        std::any::type_name::<A>()
                    ))
                })?;
                Ok(assets.$lookup(path))
            }

            fn leaf(&self) -> Option<Value<'_>> {
                Some(Value::String(self.path()))
            }
        }
    };
}

asset_component!(Handle, get);
asset_component!(WeakHandle, weak);
