//! Exercise creation-time command selection with a loader that exports both promoted names.
use super::{create_device, create_instance, see, seen, token};
use core::cell::Cell;
use core::ffi::{CStr, c_char, c_void};
use tessera_vk::{Device, Entry, Instance, vk};

thread_local! {
    static EXPORT_CORE_BARRIER: Cell<bool> = const { Cell::new(true) };
}

unsafe extern "system" fn barrier<const ROUTE: u64>(
    _: vk::CommandBuffer,
    _: *const vk::DependencyInfo<'_>,
) {
    see(ROUTE);
}

unsafe extern "system" fn map<const ROUTE: u64>(
    _: vk::Device,
    _: *const vk::MemoryMapInfo<'_>,
    _: *mut *mut c_void,
) -> vk::Result {
    see(ROUTE);
    vk::Result::ERROR_MEMORY_MAP_FAILED
}

unsafe extern "system" fn properties<const ROUTE: u64>(
    _: vk::PhysicalDevice,
    _: *mut vk::PhysicalDeviceProperties2<'_>,
) {
    see(ROUTE);
}

unsafe extern "system" fn debug_name(
    _: vk::Device,
    _: *const vk::DebugUtilsObjectNameInfoEXT<'_>,
) -> vk::Result {
    vk::Result::SUCCESS
}

macro_rules! export {
    ($ty:ty, $function:expr) => {
        // SAFETY: each name below specifies this exact Vulkan signature. The table restores it.
        Some(unsafe { core::mem::transmute::<$ty, vk::PfnVoidFunction>($function) })
    };
}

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
        b"vkGetPhysicalDeviceProperties2" => {
            export!(vk::PfnGetPhysicalDeviceProperties2, properties::<5>)
        }
        b"vkGetPhysicalDeviceProperties2KHR" => {
            export!(vk::PfnGetPhysicalDeviceProperties2KHR, properties::<6>)
        }
        _ => None,
    }
}

fn objects(version: u32, instance_ext: &[&CStr], device_ext: &[&CStr]) -> (Instance, Device) {
    let app = vk::ApplicationInfo::default().api_version(version);
    let names = |ext: &[&CStr]| ext.iter().map(|e| e.as_ptr()).collect::<Vec<_>>();
    let instance_names = names(instance_ext);
    let device_names = names(device_ext);
    let instance_info = vk::InstanceCreateInfo::default()
        .application_info(&app)
        .enabled_extension_names(&instance_names);
    let device_info = vk::DeviceCreateInfo::default().enabled_extension_names(&device_names);
    // SAFETY: the mock loader and its exports have the registered signatures. The mocks only
    // read live creation info and write the synthetic handles to the supplied output slots.
    unsafe {
        let entry = Entry::from_proc_addr(instance_proc);
        let instance = entry.create_instance(&instance_info, None).unwrap();
        let gpu = vk::PhysicalDevice::from_raw(token(2));
        let device = instance.create_device(gpu, &device_info, None).unwrap();
        (instance, device)
    }
}

#[test]
fn promoted_device_names_follow_the_requested_version_and_enabled_extensions() {
    for (version, extensions, export_core, expected) in [
        (
            vk::API_VERSION_1_2,
            &[c"VK_KHR_synchronization2"][..],
            true,
            Some(2),
        ),
        (vk::API_VERSION_1_3, &[], true, Some(1)),
        (vk::API_VERSION_1_2, &[], true, None),
        (
            vk::API_VERSION_1_2,
            &[c"VK_KHR_synchronization2"],
            false,
            Some(2),
        ),
    ] {
        EXPORT_CORE_BARRIER.set(export_core);
        let (_, device) = objects(version, &[], extensions);
        let mut route = None;
        if let Some(command) = device.table().cmd_pipeline_barrier2 {
            // SAFETY: both mock barrier commands only record their own identifier.
            unsafe { command(vk::CommandBuffer::null(), core::ptr::null()) };
            route = seen().last().copied();
        }
        assert_eq!(route, expected);
    }
    for (version, expected) in [(vk::API_VERSION_1_3, 4), (vk::API_VERSION_1_4, 3)] {
        let (_, device) = objects(version, &[], &[c"VK_KHR_map_memory2"]);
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
fn instance_extensions_qualify_promotions_and_device_debug_commands() {
    for (version, extensions, expected) in [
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
        let (instance, device) = objects(version, extensions, &[]);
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
            version == 0
        );
    }
    let (instance, _) = objects(0, &[], &[]);
    assert!(instance.table().get_physical_device_properties2.is_none());
}
