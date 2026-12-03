//! The derive refuses a reflect flag it does not know.

use tessera_ecs::Reflect;

#[derive(Reflect)]
struct Gauge {
    #[reflect(readonly)]
    level: u32,
}

fn main() {}
