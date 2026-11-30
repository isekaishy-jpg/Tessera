//! Creation information that selects callable names for promoted Vulkan commands.
use crate::vk;
use core::ffi::{CStr, c_char};
use std::ffi::CString;

/// Requested Vulkan API version and enabled extension names for a dispatch object.
#[derive(Clone, Debug)]
pub struct Capabilities {
    /// A zero application version requests Vulkan 1.0.
    pub(crate) version: u32,
    /// Includes the parent instance extensions when loading a device.
    extensions: Vec<CString>,
}

impl Capabilities {
    /// Name the API version and extensions used to create an externally supplied object.
    pub fn new(version: u32, extensions: &[&CStr]) -> Self {
        Self {
            version: if version == 0 {
                vk::API_VERSION_1_0
            } else {
                version
            },
            extensions: extensions.iter().map(|name| (*name).to_owned()).collect(),
        }
    }

    /// Whether a named extension was enabled at creation.
    pub(crate) fn enabled(&self, name: &CStr) -> bool {
        self.extensions.iter().any(|e| e.as_c_str() == name)
    }

    /// Add device extensions without changing the instance capability set.
    pub(crate) fn with_device(&self, extensions: &[&CStr]) -> Self {
        let mut result = self.clone();
        result
            .extensions
            .extend(extensions.iter().map(|name| (*name).to_owned()));
        result
    }

    /// Copy a validated Vulkan extension array while the creation structure is borrowed.
    ///
    /// # Safety
    ///
    /// With nonzero count, the array holds that many live pointers to terminated C names.
    pub(crate) unsafe fn include_raw(&mut self, names: *const *const c_char, count: u32) {
        if count != 0 {
            // SAFETY: the creation contract covers the complete pointer array.
            for &name in unsafe { core::slice::from_raw_parts(names, count as usize) } {
                // SAFETY: every entry names a terminated string for the duration of this call.
                self.extensions
                    .push(unsafe { CStr::from_ptr(name) }.to_owned());
            }
        }
    }
}
