//! `ApiVersion` admits only Vulkan versions, drops the patch and orders by major then minor;
//! instance capabilities keep the version they are given.

use tessera_vk::vk;
use tessera_vk::{ApiVersion, CapabilityError, InstanceCapabilities};

#[test]
fn api_versions_are_vulkan_major_and_minor() {
    assert_eq!(
        ApiVersion::new(0),
        Ok(ApiVersion::V1_0),
        "0 requests Vulkan 1.0"
    );
    let patched = ApiVersion::new(vk::make_api_version(0, 1, 3, 280)).unwrap();
    assert_eq!(patched, ApiVersion::V1_3, "the patch is dropped");
    assert_eq!((patched.major(), patched.minor()), (1, 3));
    for raw in [
        vk::make_api_version(1, 1, 2, 0),
        vk::make_api_version(7, 1, 0, 0),
        vk::make_api_version(0, 0, 9, 0),
    ] {
        assert_eq!(
            ApiVersion::new(raw),
            Err(CapabilityError::InvalidVersion(raw)),
            "a nonzero variant or a value below 1.0 is not Vulkan"
        );
    }
    let error = CapabilityError::InvalidVersion(vk::make_api_version(1, 1, 2, 0)).to_string();
    assert!(error.contains("0x20402000"), "{error}");
}

#[test]
fn api_versions_order_by_major_then_minor() {
    let ordered = [
        ApiVersion::V1_0,
        ApiVersion::V1_1,
        ApiVersion::V1_2,
        ApiVersion::V1_3,
        ApiVersion::V1_4,
        ApiVersion::new(vk::make_api_version(0, 2, 0, 0)).unwrap(),
    ];
    assert!(ordered.windows(2).all(|pair| pair[0] < pair[1]));
    let later = ApiVersion::new(vk::make_api_version(0, 1, 4, 0)).unwrap();
    let earlier = ApiVersion::new(vk::make_api_version(0, 1, 3, 999)).unwrap();
    assert!(later > earlier);
    assert_eq!(ApiVersion::V1_4.min(ApiVersion::V1_2), ApiVersion::V1_2);
}

#[test]
fn instance_capabilities_keep_their_version() {
    let caps = InstanceCapabilities::new(ApiVersion::V1_2, &[c"VK_EXT_debug_utils"]);
    assert_eq!(caps.version(), ApiVersion::V1_2);
}
