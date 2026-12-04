//! World-bound capabilities and temporary VM callbacks for a selection.

use crate::records::Declared;
use crate::{VmState, access, values};
use rustc_hash::FxHashMap;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use tessera_ecs::{FieldHandle, World};
use tessera_ids::{Entity, WorldId};
use tessera_luau::mlua::{Function, Table, Value};
use tessera_luau::{Error, MAX_EXACT_INTEGER, Result, Script};

/// Maximum number of distinct component and field grants of each kind per selection.
const GRANTS: u64 = 1024;

/// Largest row, field or record token. Tokens are Luau numbers, so each must stay exact.
const MAX_TOKEN: u64 = MAX_EXACT_INTEGER;

/// Longest component name a field grant may name, in bytes.
const MAX_COMPONENT_NAME: usize = 1024;

/// Longest field path a field grant may bind, in bytes.
const MAX_FIELD_PATH: usize = 4096;

/// A field grant: the bound handle and whether its value crosses as an opaque value.
#[derive(Clone)]
pub(super) struct FieldGrant {
    /// The checked path in the scene's world.
    pub(super) handle: FieldHandle,
    /// The field's annotations mark it opaque.
    pub(super) opaque: bool,
}

/// Reusable ordered selection in one VM and world. Rows retain their original generations.
pub struct Scene {
    /// Originating VM.
    identity: Rc<()>,
    /// Originating world.
    pub(super) world: WorldId,
    /// Host owners in script order.
    pub(super) entities: Vec<Entity>,
    /// First numeric row capability. Field and component ranges follow the row range.
    base: u64,
    /// Read-only array of numeric row capabilities.
    list: Table,
    /// Reverse mapping for reflected entity references.
    reverse: FxHashMap<Entity, u64>,
    /// Compiled world handles in grant order.
    fields: Vec<FieldGrant>,
    /// Previously granted names and paths.
    paths: HashMap<(String, String), usize>,
    /// Script-defined records available for attachment.
    records: Vec<Declared>,
}

/// Bounds-check a Luau number before lossless conversion to a selection-relative index.
#[inline]
fn index(token: f64, base: u64, len: usize) -> Result<usize> {
    // All issued bases fit in 53 bits. A negative relative index fails the unsigned bound.
    let relative = token - (base as i64) as f64;
    let slot = relative as i64;
    if (slot as u64) < len as u64 && slot as f64 == relative {
        Ok(slot as usize)
    } else {
        Err(Error::runtime("invalid scene capability"))
    }
}

impl Scene {
    /// Validate the complete grant before reserving its private range.
    pub(super) fn new(script: &Script, world: &World, entities: &[Entity]) -> Result<Self> {
        let state = VmState::of(script.vm());
        let base = state.next.get();
        let end = base
            .checked_add(entities.len() as u64)
            .and_then(|v| v.checked_add(2 * GRANTS))
            .filter(|&v| v <= MAX_TOKEN + 1)
            .ok_or_else(|| Error::runtime("scene IDs exhausted"))?;
        let mut reverse = FxHashMap::with_capacity_and_hasher(entities.len(), Default::default());
        for (i, &e) in entities.iter().enumerate() {
            if !world.contains(e) || reverse.insert(e, base + i as u64).is_some() {
                return Err(Error::runtime("scene requires distinct live owners"));
            }
        }
        let list = script
            .vm()
            .create_sequence_from((0..entities.len()).map(|i| (base + i as u64) as f64))?;
        list.set_readonly(true);
        state.next.set(end);
        Ok(Self {
            identity: state.identity.clone(),
            world: world.id(),
            entities: entities.to_vec(),
            base,
            list,
            reverse,
            fields: Vec::new(),
            paths: HashMap::new(),
            records: Vec::new(),
        })
    }

    /// Confirm both parts of the grant before touching either world or VM.
    pub(super) fn check(&self, script: &Script, world: &World) -> Result<()> {
        let own =
            VmState::get(script.vm()).is_some_and(|s| Rc::ptr_eq(&self.identity, &s.identity));
        if self.world == world.id() && own {
            Ok(())
        } else {
            Err(Error::runtime("foreign scene"))
        }
    }

    /// Grant associated with a row token, including its original generation.
    pub(super) fn entity(&self, row: f64) -> Result<Entity> {
        Ok(self.entities[index(row, self.base, self.entities.len())?])
    }

    /// Only entity references inside the granted selection can cross into the VM.
    pub(super) fn token(&self, e: Entity) -> Result<f64> {
        self.reverse
            .get(&e)
            .map(|v| *v as f64)
            .ok_or_else(|| Error::runtime("ungranted entity"))
    }

    /// First field grant, immediately after the final row grant.
    fn field_base(&self) -> u64 {
        self.base + self.entities.len() as u64
    }

    /// Look up an existing checked path or bind it for the first time.
    fn bind(&mut self, world: &World, component: String, path: String) -> Result<f64> {
        if component.len() > MAX_COMPONENT_NAME || path.len() > MAX_FIELD_PATH {
            return Err(Error::runtime("field name or path too long"));
        }
        let key = (component, path);
        let slot = if let Some(&i) = self.paths.get(&key) {
            i
        } else {
            let i = self.fields.len();
            if i == GRANTS as usize {
                return Err(Error::runtime("field grant limit"));
            }
            let id = world
                .reflected_component(&key.0)
                .ok_or_else(|| Error::runtime("unknown component"))?;
            let handle = world.path_handle(id, &key.1).map_err(Error::external)?;
            let opaque = world.field_info(&handle).is_some_and(|info| info.opaque);
            self.fields.push(FieldGrant { handle, opaque });
            self.paths.insert(key, i);
            i
        };
        Ok((self.field_base() + slot as u64) as f64)
    }

    /// Dereference only a field grant issued by this scene.
    fn field(&self, token: f64) -> Result<&FieldGrant> {
        Ok(&self.fields[index(token, self.field_base(), self.fields.len())?])
    }

    /// Rebind each field grant whose runtime record the world redeclared or revived since it was
    /// bound, keeping its token. A path the current declaration lacks keeps its stale handle,
    /// which every read and write refuses.
    fn refresh(&mut self, world: &World) {
        for grant in &mut self.fields {
            let current = world
                .schema(grant.handle.component())
                .is_some_and(|schema| Arc::ptr_eq(schema, grant.handle.path().schema()));
            if !current && let Ok(handle) = world.rebind(&grant.handle) {
                grant.opaque = world.field_info(&handle).is_some_and(|info| info.opaque);
                grant.handle = handle;
            }
        }
    }

    /// Install revocable world callbacks for the duration of one invocation.
    pub(super) fn invoke(
        &mut self,
        script: &Script,
        name: &str,
        world: &mut World,
        each: bool,
    ) -> Result<()> {
        self.check(script, world)?;
        self.refresh(world);
        let factory = script.entry(name)?;
        let context = RefCell::new((self, world));
        let cache = RefCell::new(HashMap::<usize, (Function, Function)>::new());
        let cache = &cache;
        let context = &context;
        script.vm().scope(|scope| {
            let api = script.vm().create_table()?;
            api.raw_set(
                "access",
                scope.create_function(move |_, token: f64| {
                    let ctx = context.try_borrow().map_err(Error::external)?;
                    let slot = index(token, ctx.0.field_base(), ctx.0.fields.len())?;
                    if let Some(pair) = cache.borrow().get(&slot) {
                        return Ok(pair.clone());
                    }
                    let pair = access::pair(scope, context, ctx.0.fields[slot].clone())?;
                    cache.borrow_mut().insert(slot, pair.clone());
                    Ok(pair)
                })?,
            )?;
            api.raw_set(
                "field",
                scope.create_function(|_, (name, path): (String, String)| {
                    let mut ctx = context.try_borrow_mut().map_err(Error::external)?;
                    let (scene, world) = &mut *ctx;
                    scene.bind(world, name, path)
                })?,
            )?;
            api.raw_set(
                "get",
                scope.create_function(|lua, (row, field): (f64, f64)| {
                    let ctx = context.try_borrow().map_err(Error::external)?;
                    let (scene, world) = &*ctx;
                    let grant = scene.field(field)?;
                    let value = world
                        .read(scene.entity(row)?, &grant.handle)
                        .ok_or_else(values::unavailable)?;
                    values::encode(lua, scene, grant, value)
                })?,
            )?;
            api.raw_set(
                "set",
                scope.create_function(|_, (row, field, value): (f64, f64, Value)| {
                    let mut ctx = context.try_borrow_mut().map_err(Error::external)?;
                    let (scene, world) = &mut *ctx;
                    values::assign(world, scene, scene.entity(row)?, scene.field(field)?, value)
                })?,
            )?;
            api.raw_set(
                "component",
                scope.create_function(|_, (name, members, policy): (String, Table, String)| {
                    let mut ctx = context.try_borrow_mut().map_err(Error::external)?;
                    let (scene, world) = &mut *ctx;
                    let existing = world
                        .reflected_component(&name)
                        .and_then(|id| scene.records.iter().position(|r| r.id == id));
                    if existing.is_none() && scene.records.len() == GRANTS as usize {
                        return Err(Error::runtime("record grant limit"));
                    }
                    let record = Declared::declare(world, &name, members, &policy)?;
                    let slot = existing.unwrap_or_else(|| {
                        scene.records.push(record);
                        scene.records.len() - 1
                    });
                    Ok((scene.field_base() + GRANTS + slot as u64) as f64)
                })?,
            )?;
            api.raw_set(
                "add",
                scope.create_function(|_, (row, token, initial): (f64, f64, Option<Table>)| {
                    let mut ctx = context.try_borrow_mut().map_err(Error::external)?;
                    let (scene, world) = &mut *ctx;
                    let slot = index(token, scene.field_base() + GRANTS, scene.records.len())?;
                    let record = &scene.records[slot];
                    let value = record.initial(world, scene, initial)?;
                    world
                        .insert_value(scene.entity(row)?, record.id, &value)
                        .map_err(Error::external)
                })?,
            )?;
            api.set_readonly(true);
            let callback: Function = factory.call(api)?;
            let base = context.borrow().0.base;
            let len = context.borrow().0.entities.len();
            if each {
                script.call_range(&callback, base, len as u64)
            } else {
                let list = context.borrow().0.list.clone();
                callback.call(list)
            }
        })
    }
}
