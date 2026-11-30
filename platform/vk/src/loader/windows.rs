//! Load a system entry and verify the module Windows actually selected.
use super::{Library, LoadError};
use core::ffi::{c_char, c_void};
use core::ptr::NonNull;
use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

/// Restrict directory searches for dependencies to the process's system directory.
const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;
/// The returned module's path did not identify the requested file.
const ERROR_INVALID_DATA: u32 = 13;

#[link(name = "kernel32")]
unsafe extern "system" {
    /// Return the process's system directory in UTF-16.
    #[link_name = "GetSystemDirectoryW"]
    fn get_system_directory(path: *mut u16, capacity: u32) -> u32;
    /// Return the path of a loaded module in UTF-16.
    #[link_name = "GetModuleFileNameW"]
    fn get_module_file_name(module: *mut c_void, path: *mut u16, capacity: u32) -> u32;
    /// Acquire a module reference by name.
    #[link_name = "LoadLibraryExW"]
    fn load_library(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    /// Release a reference acquired by LoadLibraryExW.
    #[link_name = "FreeLibrary"]
    fn free_library(module: *mut c_void) -> i32;
    /// Look up an export by name.
    #[link_name = "GetProcAddress"]
    pub(super) fn get_proc_address(
        module: *mut c_void,
        name: *const c_char,
    ) -> Option<crate::vk::PfnVoidFunction>;
}

/// Preserve the Windows error from a filesystem or loader call.
fn library_error(error: io::Error) -> LoadError {
    LoadError::Library {
        code: error
            .raw_os_error()
            .map_or(ERROR_INVALID_DATA, |n| n as u32),
    }
}

/// Both APIs return the length without the terminator on success. On truncation the
/// directory API reports its required capacity and the module API reports the supplied size.
fn read_path(mut read: impl FnMut(&mut [u16]) -> u32) -> Result<PathBuf, LoadError> {
    let mut capacity = 260u32;
    loop {
        let mut path = vec![0u16; capacity as usize];
        let len = read(&mut path);
        if len == 0 {
            return Err(library_error(io::Error::last_os_error()));
        }
        if len < capacity {
            return Ok(OsString::from_wide(&path[..len as usize]).into());
        }
        capacity = if len > capacity {
            len
        } else {
            capacity
                .checked_mul(2)
                .ok_or(LoadError::Library { code: 122 })?
        };
    }
}

/// Resolve a validated bare name and preserve Windows' implicit .dll extension.
fn system_file(file: &str) -> Result<PathBuf, LoadError> {
    let directory = read_path(|path| {
        // SAFETY: read_path sized the writable slice with a u32 capacity.
        unsafe { get_system_directory(path.as_mut_ptr(), path.len() as u32) }
    })?;
    if file.contains('.') {
        Ok(directory.join(file))
    } else {
        Ok(directory.join(format!("{file}.dll")))
    }
}

/// Check two canonical file paths, accounting for the spelling Windows kept at load time.
///
/// # Safety
///
/// The caller must hold a live reference to `module` throughout this call.
unsafe fn verify(module: NonNull<c_void>, expected: &Path) -> Result<(), LoadError> {
    let actual = read_path(|path| {
        // SAFETY: the module is live and read_path sized the writable slice with a u32 capacity.
        unsafe { get_module_file_name(module.as_ptr(), path.as_mut_ptr(), path.len() as u32) }
    })?;
    if actual.canonicalize().map_err(library_error)?
        == expected.canonicalize().map_err(library_error)?
    {
        Ok(())
    } else {
        Err(LoadError::Library {
            code: ERROR_INVALID_DATA,
        })
    }
}

/// Acquire and verify a system module before publishing its permanent process reference.
///
/// # Safety
///
/// The name must be bare. The caller accepts module and dependency initialisation.
pub(super) unsafe fn load(file: &str) -> Result<Library, LoadError> {
    let expected = system_file(file)?;
    let name: Vec<_> = expected.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: the absolute path is NUL terminated, the reserved handle is null and the caller
    // accepts initialisation. The flag restricts the dependency directory search.
    let module = unsafe {
        load_library(
            name.as_ptr(),
            core::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    };
    let module = NonNull::new(module).ok_or_else(|| library_error(io::Error::last_os_error()))?;
    // SAFETY: the successful load holds a reference to this module.
    if let Err(error) = unsafe { verify(module, &expected) } {
        // SAFETY: release exactly the reference acquired above before returning the saved error.
        unsafe { free_library(module.as_ptr()) };
        return Err(error);
    }
    Ok(Library { module })
}

#[cfg(test)]
#[path = "../../tests/loader/origin.rs"]
mod origin;
