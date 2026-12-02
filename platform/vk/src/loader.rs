//! Loading system libraries and looking commands up by any of their names. [`system_library`]
//! accepts bare file names and verifies the loaded Windows module against the requested entry
//! in the system directory. Accepted modules stay loaded for the life of the process.

use crate::result::{LoadError, Result};
use crate::vk;
use core::ffi::{CStr, c_void};
use core::mem;
use core::ptr::NonNull;
#[cfg(windows)]
use windows::load;

#[cfg(windows)]
mod windows;

/// The Vulkan loader's file name, which `Entry::load` loads through [`system_library`].
pub(crate) const VULKAN: &str = "vulkan-1.dll";

/// The first of `names` that `get` resolves.
pub(crate) fn first(
    get: &mut impl FnMut(&CStr) -> Option<vk::PfnVoidFunction>,
    names: &[&CStr],
) -> Option<vk::PfnVoidFunction> {
    names.iter().find_map(|n| get(n))
}

/// `f` as the function pointer type `F` (a table field's type, which infers `F`).
///
/// # Safety
///
/// `F` must be a function pointer type and `f` `None` or a function with `F`'s signature.
#[inline]
pub(crate) unsafe fn cast<F: Copy>(f: Option<vk::PfnVoidFunction>) -> Option<F> {
    const {
        assert!(size_of::<Option<F>>() == size_of::<Option<vk::PfnVoidFunction>>());
    }
    // SAFETY: `F` is a function pointer type with `f`'s signature (the caller's contract), so
    // both `Option`s are one nullable function pointer of the same size (asserted above).
    unsafe { mem::transmute_copy::<Option<vk::PfnVoidFunction>, Option<F>>(&f) }
}

/// A library [`system_library`] loaded. It stays loaded for the life of the process, so no
/// function pointer taken from it can dangle.
#[derive(Clone, Copy, Debug)]
pub struct Library {
    /// The module handle.
    module: NonNull<c_void>,
}

// SAFETY: the module handle names a process-wide mapping that is never freed, and looking a
// symbol up in it is allowed from any thread.
unsafe impl Send for Library {}

// SAFETY: as above; `Library` has no interior mutability.
unsafe impl Sync for Library {}

/// True for a bare file name: non-empty, not `.` or `..`, and without a path separator, a drive
/// colon or a NUL.
fn bare(file: &str) -> bool {
    !matches!(file, "" | "." | "..") && !file.contains(['\\', '/', ':', '\0'])
}

/// Loads a bare library name by its absolute system-directory path. On Windows the returned
/// module's file must resolve to that same entry. The system-directory search flag restricts
/// directory searches for dependencies. Windows also applies its module reuse and redirection
/// rules to dependencies. Accepted libraries stay loaded for the life of the process.
///
/// # Safety
///
/// Loading may run library and dependency initialization code before the handle is verified.
///
/// # Errors
///
/// [`LoadError::Name`] when `file` is not a bare file name (refused before anything is loaded);
/// [`LoadError::Library`] if loading or path verification fails, including error 126 for a
/// missing module and error 13 for a different resolved file. Platforms without a loader
/// return [`LoadError::Unsupported`].
pub unsafe fn system_library(file: &str) -> Result<Library, LoadError> {
    if !bare(file) {
        return Err(LoadError::Name);
    }
    // SAFETY: `file` is a bare file name; the caller accepts its initialization code running.
    unsafe { load(file) }
}

/// No loader for this platform yet.
///
/// # Safety
///
/// Always safe; `unsafe` matches the Windows loader.
#[cfg(not(windows))]
unsafe fn load(_: &str) -> Result<Library, LoadError> {
    Err(LoadError::Unsupported)
}

impl Library {
    /// The function the library exports as `name`, or `None`. Calling it is `unsafe`, with the
    /// signature the library documents.
    pub fn symbol(&self, name: &CStr) -> Option<vk::PfnVoidFunction> {
        #[cfg(windows)]
        {
            // SAFETY: `module` is a loaded library that is never freed, and `name` is
            // NUL-terminated.
            unsafe { windows::get_proc_address(self.module.as_ptr(), name.as_ptr()) }
        }
        #[cfg(not(windows))]
        {
            // No `Library` exists on this platform: `load` never returns one.
            let _ = (self.module, name);
            None
        }
    }
}
