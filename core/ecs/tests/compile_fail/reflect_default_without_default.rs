//! The derive refuses `default` on a field whose type does not implement `Default`.

use tessera_ecs::Reflect;

/// A member type without `Default`.
#[derive(Reflect)]
struct Handle(u32);

#[derive(Reflect)]
struct Holder {
    #[reflect(default)]
    handle: Handle,
}

fn main() {}
