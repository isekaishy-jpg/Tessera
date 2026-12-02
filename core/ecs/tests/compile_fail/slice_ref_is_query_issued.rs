//! A plain slice cannot be dressed up as query-issued table rows.

use tessera_ecs::SliceRef;

fn main() {
    let values = [1u32, 2, 3];
    let _forged = SliceRef { values: &values[..] };
}
