//! The returned module must resolve to the requested system entry.

use super::{ERROR_INVALID_DATA, LoadError, read_path, system_file, verify};
use crate::system_library;
use std::path::Path;

#[test]
fn returned_module_must_match_the_requested_system_file() {
    // SAFETY: kernel32 is already loaded in this process.
    let library = unsafe { system_library("KeRnEl32") }.unwrap();
    let own = system_file("kernel32.dll").unwrap();
    let different = system_file("ntdll.dll").unwrap();
    // SAFETY: the library retains its process-wide reference for both path observations.
    unsafe {
        verify(library.module, &own).unwrap();
        assert_eq!(
            verify(library.module, &different),
            Err(LoadError::Library {
                code: ERROR_INVALID_DATA
            })
        );
    }
}

#[test]
fn both_windows_truncation_conventions_return_the_complete_utf16_path() {
    let name = "世界".repeat(310);
    let wide: Vec<_> = name.encode_utf16().collect();
    for reports_required in [false, true] {
        let path = read_path(|output| {
            if wide.len() >= output.len() {
                return if reports_required {
                    wide.len() as u32 + 1
                } else {
                    output.len() as u32
                };
            }
            output[..wide.len()].copy_from_slice(&wide);
            wide.len() as u32
        })
        .unwrap();
        assert_eq!(path, Path::new(&name));
    }
}
