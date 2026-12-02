//! A device table is loaded from device capabilities, which carry the physical device's version;
//! instance capabilities alone do not compile.

use tessera_vk::{ApiVersion, DeviceTable, InstanceCapabilities};

fn main() {
    let caps = InstanceCapabilities::new(ApiVersion::V1_3, &[]);
    // SAFETY: never runs; the call does not compile.
    let _ = unsafe { DeviceTable::load_for(&caps, |_| None) };
}
