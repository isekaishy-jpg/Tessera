//! `Entry`: the global commands (`vkCreateInstance`, the instance enumerations).

use crate::capabilities::{ApiVersion, InstanceCapabilities, raw_names};
use crate::generated::tables::EntryTable;
use crate::instance::Instance;
use crate::loader;
use crate::result::{self, LoadError, Result};
use crate::vk;
use core::ffi::CStr;
use core::fmt;
use core::mem;
use core::ptr;

/// The Vulkan entry point: the global commands, loaded from the system's Vulkan library or from
/// a given `vkGetInstanceProcAddr`.
#[derive(Clone)]
pub struct Entry {
    /// The global commands.
    table: EntryTable,
}

impl Entry {
    /// Loads the global commands from the verified system-directory entry for `vulkan-1.dll`
    /// through [`system_library`](crate::system_library). The module stays loaded for the life
    /// of the process.
    ///
    /// # Safety
    ///
    /// Loading the library runs its initialization code.
    ///
    /// # Errors
    ///
    /// The [`LoadError`] of [`system_library`](crate::system_library), or
    /// [`LoadError::Symbol`] when the library does not export `vkGetInstanceProcAddr`.
    pub unsafe fn load() -> Result<Entry, LoadError> {
        // SAFETY: the caller accepts the library's initialization code running.
        let library = unsafe { loader::system_library(loader::VULKAN)? };
        let get = library
            .symbol(c"vkGetInstanceProcAddr")
            .ok_or(LoadError::Symbol)?;
        // SAFETY: the library's `vkGetInstanceProcAddr` has the signature
        // `PfnGetInstanceProcAddr`; both are one function pointer.
        let get_instance_proc_addr =
            unsafe { mem::transmute::<vk::PfnVoidFunction, vk::PfnGetInstanceProcAddr>(get) };
        // SAFETY: the pointer is the library's own `vkGetInstanceProcAddr`, and the library is
        // never freed.
        Ok(unsafe { Entry::from_proc_addr(get_instance_proc_addr) })
    }

    /// Loads the global commands through `get_instance_proc_addr`.
    ///
    /// # Safety
    ///
    /// `get_instance_proc_addr` must be a Vulkan loader's `vkGetInstanceProcAddr`, valid for the
    /// life of the returned `Entry` and everything loaded from it.
    pub unsafe fn from_proc_addr(get_instance_proc_addr: vk::PfnGetInstanceProcAddr) -> Entry {
        let get = |name: &CStr| {
            if name == c"vkGetInstanceProcAddr" {
                return None;
            }
            // SAFETY: the caller guarantees `get_instance_proc_addr`; `name` is NUL-terminated.
            unsafe { get_instance_proc_addr(vk::Instance::null(), name.as_ptr()) }
        };
        // SAFETY: with a null instance, `get` returns a global command or null.
        let mut table = unsafe { EntryTable::load(get) };
        table.get_instance_proc_addr = Some(get_instance_proc_addr);
        Entry { table }
    }

    /// An `Entry` over a table built by the caller (tests, custom loaders).
    pub fn from_parts(table: EntryTable) -> Entry {
        Entry { table }
    }

    /// The function table.
    #[inline]
    pub fn table(&self) -> &EntryTable {
        &self.table
    }

    /// `vkCreateInstance`, returning the loaded [`Instance`].
    ///
    /// # Safety
    ///
    /// The caller upholds every valid-usage rule of `vkCreateInstance`.
    ///
    /// # Panics
    ///
    /// When `vkCreateInstance` or `vkGetInstanceProcAddr` is not loaded, before anything is
    /// created.
    ///
    /// # Errors
    ///
    /// The driver's error, or `ERROR_INCOMPATIBLE_DRIVER` without calling it when
    /// `VkApplicationInfo::apiVersion` is not a Vulkan version ([`ApiVersion::new`]).
    pub unsafe fn create_instance(
        &self,
        create_info: &vk::InstanceCreateInfo<'_>,
        allocator: Option<&vk::AllocationCallbacks<'_>>,
    ) -> Result<Instance> {
        let f = crate::loaded(self.table.create_instance, "vkCreateInstance");
        // Taken before the instance exists: a missing loader must not leave an instance nobody
        // holds.
        let get = crate::loaded(self.table.get_instance_proc_addr, "vkGetInstanceProcAddr");
        // SAFETY: the caller provides a valid instance creation structure and optional app info.
        let raw =
            unsafe { create_info.p_application_info.as_ref() }.map_or(0, |app| app.api_version);
        let version = ApiVersion::new(raw).map_err(|_| vk::Result::ERROR_INCOMPATIBLE_DRIVER)?;
        // SAFETY: valid instance creation supplies the counted extension names.
        let names = unsafe {
            raw_names(
                create_info.pp_enabled_extension_names,
                create_info.enabled_extension_count,
            )
        };
        let caps = InstanceCapabilities::new(version, &names);
        let mut instance = vk::Instance::null();
        // SAFETY: the caller upholds the valid usage; every pointer comes from a live reference
        // or local.
        let code = unsafe {
            f(
                create_info,
                allocator.map_or(ptr::null(), ptr::from_ref),
                &mut instance,
            )
        };
        result::check(code)?;
        // SAFETY: `instance` was just created through this entry's loader, whose
        // `vkGetInstanceProcAddr` is `get`.
        Ok(unsafe { Instance::load_with(get, instance, caps) })
    }
}

impl fmt::Debug for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Entry")
    }
}
