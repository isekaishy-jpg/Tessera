//! The derive refuses a flag given twice on one field, across its reflect attributes.

use tessera_ecs::Reflect;

#[derive(Reflect)]
struct Gauge {
    #[reflect(hidden)]
    #[reflect(hidden)]
    level: u32,
}

fn main() {}
