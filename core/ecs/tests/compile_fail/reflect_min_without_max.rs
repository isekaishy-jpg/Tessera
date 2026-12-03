//! The derive refuses one range bound without the other.

use tessera_ecs::Reflect;

#[derive(Reflect)]
struct Gauge {
    #[reflect(min = 0)]
    level: u32,
}

fn main() {}
