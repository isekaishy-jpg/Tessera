//! Exercise creation-time command selection with a loader that exports both promoted names: the
//! effective device version is the lower of the requested and the physical device's.

use super::{
    DEVICE_VERSION, calls, create_device, create_instance, physical_device_properties, see, seen,
    token,
};
use core::cell::Cell;
use core::ffi::{CStr, c_char, c_void};
use tessera_vk::{Device, Entry, Instance, vk};

thread_local! {
    /// Whether [`device_proc`] exports the core `vkCmdPipelineBarrier2` spelling.
    static EXPORT_CORE_BARRIER: Cell<bool> = const { Cell::new(true) };
}

/// `vkCmdPipelineBarrier2` or its KHR alias, recording `ROUTE`: which spelling the table loaded.
unsafe extern "system" fn barrier<const ROUTE: u64>(
    _: vk::CommandBuffer,
    _: *const vk::DependencyInfo<'_>,
) {
    see(ROUTE);
}

/// `vkMapMemory2` or its KHR alias, recording `ROUTE`; it fails, so nothing is mapped.
unsafe extern "system" fn map<const ROUTE: u64>(
    _: vk::Device,
    _: *const vk::MemoryMapInfo<'_>,
    _: *mut *mut c_void,
) -> vk::Result {
    see(ROUTE);
    vk::Result::ERROR_MEMORY_MAP_FAILED
}

/// `vkGetPhysicalDeviceProperties2` or its KHR alias, recording `ROUTE`.
unsafe extern "system" fn properties<const ROUTE: u64>(
    _: vk::PhysicalDevice,
    _: *mut vk::PhysicalDeviceProperties2<'_>,
) {
    see(ROUTE);
}

/// `vkSetDebugUtilsObjectNameEXT`, a device command of the instance extension
/// `VK_EXT_debug_utils`.
unsafe extern "system" fn debug_name(
    _: vk::Device,
    _: *const vk::DebugUtilsObjectNameInfoEXT<'_>,
) -> vk::Result {
    vk::Result::SUCCESS
}

/// `Some($function)` as the `vk::PfnVoidFunction` a proc-address lookup returns.
macro_rules! export {
    ($ty:ty, $function:expr) => {
        // SAFETY: each name below specifies this exact Vulkan signature. The table restores it.
        Some(unsafe { core::mem::transmute::<$ty, vk::PfnVoidFunction>($function) })
    };
}

/// `vkGetDeviceProcAddr` exporting both spellings of each promoted mock command (the core
/// barrier while [`EXPORT_CORE_BARRIER`] is set) and the debug-name command.
unsafe extern "system" fn device_proc(
    _: vk::Device,
    name: *const c_char,
) -> Option<vk::PfnVoidFunction> {
    // SAFETY: dispatch-table lookup supplies a terminated command name.
    match unsafe { CStr::from_ptr(name) }.to_bytes() {
        b"vkCmdPipelineBarrier2" if EXPORT_CORE_BARRIER.with(Cell::get) => {
            export!(vk::PfnCmdPipelineBarrier2, barrier::<1>)
        }
        b"vkCmdPipelineBarrier2KHR" => export!(vk::PfnCmdPipelineBarrier2KHR, barrier::<2>),
        b"vkMapMemory2" => export!(vk::PfnMapMemory2, map::<3>),
        b"vkMapMemory2KHR" => export!(vk::PfnMapMemory2KHR, map::<4>),
        b"vkSetDebugUtilsObjectNameEXT" => export!(vk::PfnSetDebugUtilsObjectNameEXT, debug_name),
        _ => None,
    }
}

/// `vkGetInstanceProcAddr`: with a null instance, `vkCreateInstance` (a lookup of
/// `vkGetInstanceProcAddr` itself records 99); otherwise the device creation commands and both
/// spellings of `vkGetPhysicalDeviceProperties2`.
unsafe extern "system" fn instance_proc(
    instance: vk::Instance,
    name: *const c_char,
) -> Option<vk::PfnVoidFunction> {
    // SAFETY: dispatch-table lookup supplies a terminated command name.
    let name = unsafe { CStr::from_ptr(name) }.to_bytes();
    if instance.is_null() {
        return match name {
            b"vkCreateInstance" => export!(vk::PfnCreateInstance, create_instance),
            b"vkGetInstanceProcAddr" => {
                see(99);
                None
            }
            _ => None,
        };
    }
    match name {
        b"vkCreateDevice" => export!(vk::PfnCreateDevice, create_device),
        b"vkGetDeviceProcAddr" => export!(vk::PfnGetDeviceProcAddr, device_proc),
        b"vkGetPhysicalDeviceProperties" => {
            export!(
                vk::PfnGetPhysicalDeviceProperties,
                physical_device_properties
            )
        }
        b"vkGetPhysicalDeviceProperties2" => {
            export!(vk::PfnGetPhysicalDeviceProperties2, properties::<5>)
        }
        b"vkGetPhysicalDeviceProperties2KHR" => {
            export!(vk::PfnGetPhysicalDeviceProperties2KHR, properties::<6>)
        }
        _ => None,
    }
}

/// C pointers to `names`, alive while the vector is.
fn pointers(names: &[&CStr]) -> Vec<*const c_char> {
    names.iter().map(|name| name.as_ptr()).collect()
}

/// An instance requesting `target` with the given instance extensions, through the mock loader.
fn instance_for(target: u32, extensions: &[&CStr]) -> tessera_vk::Result<Instance> {
    let app = vk::ApplicationInfo::default().api_version(target);
    let names = pointers(extensions);
    let info = vk::InstanceCreateInfo::default()
        .application_info(&app)
        .enabled_extension_names(&names);
    // SAFETY: the mock loader and its exports have the registered signatures. The mocks only
    // read live creation info and write the synthetic handle to the supplied output slot.
    unsafe { Entry::from_proc_addr(instance_proc).create_instance(&info, None) }
}

/// A device on a physical device reporting `version`, with the given device extensions.
fn device_on(
    instance: &Instance,
    version: u32,
    extensions: &[&CStr],
) -> tessera_vk::Result<Device> {
    DEVICE_VERSION.set(version);
    let names = pointers(extensions);
    let info = vk::DeviceCreateInfo::default().enabled_extension_names(&names);
    // SAFETY: as in `instance_for`; the properties mock writes only its output.
    unsafe { instance.create_device(vk::PhysicalDevice::from_raw(token(2)), &info, None) }
}

/// An instance requesting `target` and a device on a physical device reporting `device`.
fn objects(
    target: u32,
    device: u32,
    instance_ext: &[&CStr],
    device_ext: &[&CStr],
) -> (Instance, Device) {
    let instance = instance_for(target, instance_ext).unwrap();
    let device = device_on(&instance, device, device_ext).unwrap();
    (instance, device)
}

#[test]
fn promoted_device_names_follow_the_effective_version_and_enabled_extensions() {
    let sync2 = &[c"VK_KHR_synchronization2"][..];
    for (target, physical, extensions, export_core, expected) in [
        (
            vk::API_VERSION_1_2,
            vk::API_VERSION_1_4,
            sync2,
            true,
            Some(2),
        ),
        (vk::API_VERSION_1_2, vk::API_VERSION_1_4, &[], true, None),
        (
            vk::API_VERSION_1_2,
            vk::API_VERSION_1_4,
            sync2,
            false,
            Some(2),
        ),
        (vk::API_VERSION_1_3, vk::API_VERSION_1_3, &[], true, Some(1)),
        (
            vk::API_VERSION_1_3,
            vk::API_VERSION_1_2,
            sync2,
            true,
            Some(2),
        ),
        (vk::API_VERSION_1_3, vk::API_VERSION_1_2, &[], true, None),
    ] {
        EXPORT_CORE_BARRIER.set(export_core);
        let (_, device) = objects(target, physical, &[], extensions);
        let mut route = None;
        if let Some(command) = device.table().cmd_pipeline_barrier2 {
            // SAFETY: both mock barrier commands only record their own identifier.
            unsafe { command(vk::CommandBuffer::null(), core::ptr::null()) };
            route = seen().last().copied();
        }
        assert_eq!(route, expected, "target {target:#x}, device {physical:#x}");
    }
    for (target, physical, expected) in [
        (vk::API_VERSION_1_3, vk::API_VERSION_1_4, 4),
        (vk::API_VERSION_1_4, vk::API_VERSION_1_4, 3),
        (vk::API_VERSION_1_4, vk::API_VERSION_1_3, 4),
    ] {
        let (_, device) = objects(target, physical, &[], &[c"VK_KHR_map_memory2"]);
        // SAFETY: both mock map commands only record their own identifier.
        assert!(unsafe { device.map_memory2(&Default::default()) }.is_err());
        assert_eq!(seen().last(), Some(&expected));
    }
    assert!(
        !seen().contains(&99),
        "the supplied entry point already exists"
    );
}

#[test]
fn versions_outside_vulkan_fail_before_the_driver_creates_anything() {
    let variant = vk::make_api_version(1, 1, 3, 0);
    assert_eq!(
        instance_for(variant, &[]).err(),
        Some(vk::Result::ERROR_INCOMPATIBLE_DRIVER)
    );
    assert_eq!(calls(), 0, "vkCreateInstance was not called");
    let instance = instance_for(vk::API_VERSION_1_3, &[]).unwrap();
    assert_eq!(
        device_on(&instance, variant, &[]).err(),
        Some(vk::Result::ERROR_INCOMPATIBLE_DRIVER)
    );
    assert_eq!(calls(), 1, "only vkCreateInstance was called");
}

#[test]
fn instance_extensions_qualify_promotions_and_device_debug_commands() {
    for (target, extensions, expected) in [
        (
            0,
            &[
                c"VK_KHR_get_physical_device_properties2",
                c"VK_EXT_debug_utils",
            ][..],
            6,
        ),
        (vk::API_VERSION_1_1, &[][..], 5),
    ] {
        let (instance, device) = objects(target, vk::API_VERSION_1_4, extensions, &[]);
        // SAFETY: both mock property queries only record their own identifier.
        unsafe {
            instance.get_physical_device_properties2(
                vk::PhysicalDevice::null(),
                &mut Default::default(),
            )
        };
        assert_eq!(seen().last(), Some(&expected));
        assert_eq!(
            device.table().set_debug_utils_object_name_ext.is_some(),
            target == 0
        );
    }
    let (instance, _) = objects(0, vk::API_VERSION_1_4, &[], &[]);
    assert!(instance.table().get_physical_device_properties2.is_none());
}
