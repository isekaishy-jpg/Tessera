//! Scoped field projections used by the module's prepared update callbacks.

use crate::Scene;
use crate::scene::FieldGrant;
use crate::values;
use std::cell::RefCell;
use tessera_ecs::World;
use tessera_luau::mlua::{Function, Scope, Value, Vector};
use tessera_luau::{Error, Result};
use tessera_reflect::{Kind, Value as Leaf};

/// Bind the field type once. Vector operations can cross the VM boundary directly.
pub(super) fn pair<'s, 'env: 's>(
    scope: &'s Scope<'s, 'env>,
    context: &'s RefCell<(&mut Scene, &mut World)>,
    grant: FieldGrant,
) -> Result<(Function, Function)> {
    let reader = grant.clone();
    if matches!(grant.handle.kind(), Kind::Vec3) {
        let get = scope.create_function(move |_, row: f64| {
            let ctx = context.try_borrow().map_err(Error::external)?;
            match ctx.1.read(ctx.0.entity(row)?, &reader.handle) {
                Some(Leaf::Vec3([x, y, z])) => Ok(Vector::new(x, y, z)),
                _ => Err(values::unavailable()),
            }
        })?;
        let set = scope.create_function(move |_, (row, v): (f64, Vector)| {
            let mut ctx = context.try_borrow_mut().map_err(Error::external)?;
            let e = ctx.0.entity(row)?;
            ctx.1
                .write(e, &grant.handle, Leaf::Vec3([v.x(), v.y(), v.z()]))
                .map_err(Error::external)
        })?;
        Ok((get, set))
    } else {
        let get = scope.create_function(move |lua, row: f64| {
            let ctx = context.try_borrow().map_err(Error::external)?;
            let v = ctx
                .1
                .read(ctx.0.entity(row)?, &reader.handle)
                .ok_or_else(values::unavailable)?;
            values::encode(lua, ctx.0, &reader, v)
        })?;
        let set = scope.create_function(move |_, (row, v): (f64, Value)| {
            let mut ctx = context.try_borrow_mut().map_err(Error::external)?;
            let (scene, world) = &mut *ctx;
            values::assign(world, scene, scene.entity(row)?, &grant, v)
        })?;
        Ok((get, set))
    }
}
