//! `Instance`: a `VkInstance` and its instance-level commands.

use crate::device::Device;
use crate::entry::Entry;
use crate::generated::tables::InstanceTable;
use crate::result::{self, Result};
use crate::vk;
use core::ffi::CStr;
use core::{fmt, ptr};

/// A loaded `VkInstance`: its handle and the instance and physical-device commands. It does not
/// destroy the instance when dropped (`destroy_instance` does).
#[derive(Clone)]
pub struct Instance {
    /// The `VkInstance`.
    handle: vk::Instance,
    /// Its instance and physical-device commands.
    table: InstanceTable,
    /// Requested instance version and enabled instance extensions, inherited by devices.
    caps: crate::Capabilities,
}

impl Instance {
    /// Loads the instance commands of `instance` through `entry`'s `vkGetInstanceProcAddr`.
    ///
    /// # Safety
    ///
    /// `instance` must be a live instance created through `entry`'s loader with `caps`.
    ///
    /// # Panics
    ///
    /// When `entry` has no `vkGetInstanceProcAddr`.
    pub unsafe fn load(
        entry: &Entry,
        instance: vk::Instance,
        caps: crate::Capabilities,
    ) -> Instance {
        let get = crate::loaded(
            entry.table().get_instance_proc_addr,
            "vkGetInstanceProcAddr",
        );
        // SAFETY: the caller guarantees `instance` was created through `get`'s loader.
        unsafe { Instance::load_with(get, instance, caps) }
    }

    /// Loads the instance commands of `instance` through `get`.
    ///
    /// # Safety
    ///
    /// `get` is a Vulkan loader's `vkGetInstanceProcAddr`, and `instance` a live instance created
    /// through that loader.
    pub(crate) unsafe fn load_with(
        get: vk::PfnGetInstanceProcAddr,
        instance: vk::Instance,
        caps: crate::Capabilities,
    ) -> Instance {
        let load = |name: &CStr| {
            // SAFETY: `get` is the loader's `vkGetInstanceProcAddr`, `instance` is live and
            // `name` is NUL-terminated.
            unsafe { get(instance, name.as_ptr()) }
        };
        // SAFETY: `load` returns an instance command of `instance` or null.
        let table = unsafe { InstanceTable::load_for(&caps, load) };
        Instance::from_parts_with(instance, table, caps)
    }

    /// Wrap a caller-built table with Vulkan 1.0 and no enabled extensions for child devices.
    pub fn from_parts(handle: vk::Instance, table: InstanceTable) -> Instance {
        Self::from_parts_with(
            handle,
            table,
            crate::Capabilities::new(vk::API_VERSION_1_0, &[]),
        )
    }

    /// Wrap a caller-built table with the creation capabilities used when loading child devices.
    pub fn from_parts_with(
        handle: vk::Instance,
        table: InstanceTable,
        caps: crate::Capabilities,
    ) -> Instance {
        Instance {
            handle,
            table,
            caps,
        }
    }

    /// Capabilities inherited by child device dispatch tables.
    pub(crate) fn capabilities(&self) -> &crate::Capabilities {
        &self.caps
    }

    /// The `VkInstance`.
    #[inline]
    pub fn handle(&self) -> vk::Instance {
        self.handle
    }

    /// The function table.
    #[inline]
    pub fn table(&self) -> &InstanceTable {
        &self.table
    }

    /// `vkDestroyInstance`.
    ///
    /// # Safety
    ///
    /// The caller upholds every valid-usage rule of `vkDestroyInstance`; nothing loaded from
    /// this instance is used afterwards.
    ///
    /// # Panics
    ///
    /// When the command is not loaded.
    pub unsafe fn destroy_instance(&self, allocator: Option<&vk::AllocationCallbacks<'_>>) {
        let f = crate::loaded(self.table.destroy_instance, "vkDestroyInstance");
        // SAFETY: the caller upholds the valid usage; the pointer comes from a live reference.
        unsafe {
            f(self.handle, allocator.map_or(ptr::null(), ptr::from_ref));
        }
    }

    /// `vkCreateDevice`, returning the loaded [`Device`].
    ///
    /// # Safety
    ///
    /// The caller upholds every valid-usage rule of `vkCreateDevice`.
    ///
    /// # Panics
    ///
    /// When `vkCreateDevice` or `vkGetDeviceProcAddr` is not loaded, before anything is created.
    pub unsafe fn create_device(
        &self,
        physical_device: vk::PhysicalDevice,
        create_info: &vk::DeviceCreateInfo<'_>,
        allocator: Option<&vk::AllocationCallbacks<'_>>,
    ) -> Result<Device> {
        let f = crate::loaded(self.table.create_device, "vkCreateDevice");
        // Taken before the device exists: a missing loader must not leave a device nobody holds.
        let get = crate::loaded(self.table.get_device_proc_addr, "vkGetDeviceProcAddr");
        let mut caps = self.caps.clone();
        // SAFETY: valid device creation supplies the counted extension names.
        unsafe {
            caps.include_raw(
                create_info.pp_enabled_extension_names,
                create_info.enabled_extension_count,
            )
        };
        let mut device = vk::Device::null();
        // SAFETY: the caller upholds the valid usage; every pointer comes from a live reference
        // or local.
        let code = unsafe {
            f(
                physical_device,
                create_info,
                allocator.map_or(ptr::null(), ptr::from_ref),
                &mut device,
            )
        };
        result::check(code)?;
        // SAFETY: `device` was just created from this instance, whose `vkGetDeviceProcAddr` is
        // `get`.
        Ok(unsafe { Device::load_with(get, device, &caps) })
    }
}

impl fmt::Debug for Instance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Instance").field(&self.handle).finish()
    }
}
