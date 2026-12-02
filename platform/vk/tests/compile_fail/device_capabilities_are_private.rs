//! Only `Instance::device_capabilities` builds `DeviceCapabilities`, from the physical device it
//! reads: its fields are private.

use tessera_vk::{ApiVersion, DeviceCapabilities};

fn main() {
    let _ = DeviceCapabilities {
        version: ApiVersion::V1_3,
        extensions: Vec::new(),
    };
}
