//! API versions and enabled extensions that select callable names for promoted Vulkan commands.

use crate::vk;
use core::ffi::{CStr, c_char};
use core::fmt;
use std::ffi::CString;

/// A Vulkan API version: variant 0, compared by major then minor (the patch is dropped).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ApiVersion(u32);

impl ApiVersion {
    /// Vulkan 1.0.
    pub const V1_0: ApiVersion = ApiVersion(vk::API_VERSION_1_0);

    /// Vulkan 1.1.
    pub const V1_1: ApiVersion = ApiVersion(vk::API_VERSION_1_1);

    /// Vulkan 1.2.
    pub const V1_2: ApiVersion = ApiVersion(vk::API_VERSION_1_2);

    /// Vulkan 1.3.
    pub const V1_3: ApiVersion = ApiVersion(vk::API_VERSION_1_3);

    /// Vulkan 1.4.
    pub const V1_4: ApiVersion = ApiVersion(vk::API_VERSION_1_4);

    /// Checks a packed `VK_MAKE_API_VERSION` value. 0 means Vulkan 1.0, as in
    /// `VkApplicationInfo::apiVersion`.
    ///
    /// # Errors
    ///
    /// [`CapabilityError::InvalidVersion`] for a nonzero variant (another API, such as Vulkan
    /// SC) or a nonzero value below 1.0.
    pub fn new(raw: u32) -> Result<ApiVersion, CapabilityError> {
        if raw == 0 {
            return Ok(ApiVersion::V1_0);
        }
        if vk::api_version_variant(raw) != 0 || vk::api_version_major(raw) == 0 {
            return Err(CapabilityError::InvalidVersion(raw));
        }
        Ok(ApiVersion(vk::make_api_version(
            0,
            vk::api_version_major(raw),
            vk::api_version_minor(raw),
            0,
        )))
    }

    /// The major version.
    pub fn major(self) -> u32 {
        vk::api_version_major(self.0)
    }

    /// The minor version.
    pub fn minor(self) -> u32 {
        vk::api_version_minor(self.0)
    }
}

/// A value that cannot describe a Vulkan dispatch object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapabilityError {
    /// This raw API version has a nonzero variant or is a nonzero value below 1.0.
    InvalidVersion(u32),
}

impl fmt::Display for CapabilityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CapabilityError::InvalidVersion(raw) => write!(
                f,
                "API version {raw:#x} is not Vulkan: it needs variant 0 and at least 1.0"
            ),
        }
    }
}

impl std::error::Error for CapabilityError {}

/// The requested API version and the enabled extensions of an instance.
#[derive(Clone, Debug)]
pub struct InstanceCapabilities {
    /// The application's requested version (`VkApplicationInfo::apiVersion`).
    pub(crate) version: ApiVersion,
    /// The enabled instance extensions.
    extensions: Vec<CString>,
}

impl InstanceCapabilities {
    /// The creation version and extensions of an instance, such as one created elsewhere.
    pub fn new(version: ApiVersion, extensions: &[&CStr]) -> InstanceCapabilities {
        InstanceCapabilities {
            version,
            extensions: extensions.iter().map(|&name| name.to_owned()).collect(),
        }
    }

    /// The requested API version.
    pub fn version(&self) -> ApiVersion {
        self.version
    }

    /// Whether a named instance extension was enabled.
    pub(crate) fn enabled(&self, name: &CStr) -> bool {
        enabled(&self.extensions, name)
    }
}

/// The effective API version and enabled extensions of a device: the lower of the instance's
/// requested version and the physical device's version, and the instance extensions followed by
/// the device extensions. Only [`Instance::device_capabilities`] builds one, from the physical
/// device it reads.
///
/// [`Instance::device_capabilities`]: crate::Instance::device_capabilities
#[derive(Clone, Debug)]
pub struct DeviceCapabilities {
    /// `min(requested, physical device)`.
    pub(crate) version: ApiVersion,
    /// Instance extensions, then device extensions.
    extensions: Vec<CString>,
}

impl DeviceCapabilities {
    /// Combines an instance's capabilities with its physical device's version and the device
    /// extensions.
    pub(crate) fn for_device(
        instance: &InstanceCapabilities,
        device: ApiVersion,
        extensions: &[&CStr],
    ) -> DeviceCapabilities {
        let mut names = instance.extensions.clone();
        names.extend(extensions.iter().map(|&name| name.to_owned()));
        DeviceCapabilities {
            version: instance.version.min(device),
            extensions: names,
        }
    }

    /// The effective API version.
    pub fn version(&self) -> ApiVersion {
        self.version
    }

    /// Whether a named instance or device extension was enabled.
    pub(crate) fn enabled(&self, name: &CStr) -> bool {
        enabled(&self.extensions, name)
    }
}

/// Whether `name` is in `extensions`.
fn enabled(extensions: &[CString], name: &CStr) -> bool {
    extensions.iter().any(|e| e.as_c_str() == name)
}

/// The names of a creation structure's counted name array.
///
/// # Safety
///
/// With nonzero `count`, `names` holds that many live pointers to terminated C strings, which
/// stay valid for `'a`.
pub(crate) unsafe fn raw_names<'a>(names: *const *const c_char, count: u32) -> Vec<&'a CStr> {
    if count == 0 {
        return Vec::new();
    }
    // SAFETY: the creation contract covers the complete pointer array.
    let pointers = unsafe { core::slice::from_raw_parts(names, count as usize) };
    pointers
        .iter()
        // SAFETY: every entry names a terminated string valid for `'a`.
        .map(|&name| unsafe { CStr::from_ptr(name) })
        .collect()
}
