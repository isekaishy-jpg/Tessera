//! The derive refuses a range whose minimum is above its maximum.

use tessera_ecs::Reflect;

#[derive(Reflect)]
struct Gauge {
    #[reflect(min = 10, max = 1)]
    level: u32,
}

fn main() {}
