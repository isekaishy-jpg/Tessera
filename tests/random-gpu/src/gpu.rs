//! A minimal Vulkan compute harness: an instance with `VK_LAYER_KHRONOS_validation` and a
//! messenger counting its warnings and errors, the first GPU with Vulkan 1.4, `shaderInt64`,
//! `pushDescriptor` and a compute queue, and one compute pipeline that writes a storage buffer
//! through a push descriptor.
//!
//! [`Gpu`] owns every handle it creates from the moment it exists and destroys them in reverse
//! order of creation, after the device is idle. When completion of submitted work cannot be
//! established, it is marked lost and leaks its handles instead: destroying an object the device
//! may still use is invalid.

use crate::{Context, Outcome, fail};
use core::cell::Cell;
use core::ffi::{CStr, c_char, c_void};
use core::ptr;
use core::slice;
use std::io::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use tessera_vk::vk;
use tessera_vk::{ApiVersion, Device, Entry, Instance, fixed_str};

/// The Khronos validation layer.
const LAYER: &CStr = c"VK_LAYER_KHRONOS_validation";
/// Threads per workgroup (`numthreads` in `check.slang`).
const LOCAL_SIZE: u32 = 64;
/// Bytes of push constants (`Push` in `check.slang`): mode, count and a 64-bit root.
const PUSH_BYTES: u32 = 16;

/// The compute harness. [`Gpu::close`], or the drop, destroys its handles in reverse order of
/// creation.
pub struct Gpu {
    /// Validation warnings and errors. Boxed so its address is stable for the callback; leaked
    /// with the instance when the instance cannot be destroyed.
    messages: Option<Box<AtomicU64>>,
    /// The instance, with the validation layer.
    instance: Instance,
    /// The messenger counting into `messages`.
    messenger: vk::DebugUtilsMessengerEXT,
    /// The device, once created.
    device: Option<Device>,
    /// Its memory types.
    memory: vk::PhysicalDeviceMemoryProperties,
    /// Queue 0 of the compute queue family.
    queue: vk::Queue,
    /// The push-descriptor layout of the output buffer (binding 0).
    set_layout: vk::DescriptorSetLayout,
    /// The pipeline layout: `set_layout` and the push constants.
    layout: vk::PipelineLayout,
    /// The check module.
    module: vk::ShaderModule,
    /// The compute pipeline.
    pipeline: vk::Pipeline,
    /// The command pool of the compute queue family.
    pool: vk::CommandPool,
    /// The one command buffer, freed with `pool`.
    commands: vk::CommandBuffer,
    /// Signaled when a run completes; reset after each run.
    fence: vk::Fence,
    /// Set when completion of submitted work could not be established: nothing is destroyed.
    lost: Cell<bool>,
    /// Set once [`Gpu::teardown`] has run, so it runs once.
    closed: bool,
}

/// Counts the message and writes it to stderr. It must not panic: a panic cannot unwind out of
/// an `extern "system"` function, so the write ignores its result.
unsafe extern "system" fn on_message(
    severity: vk::DebugUtilsMessageSeverityFlagBitsEXT,
    types: vk::DebugUtilsMessageTypeFlagsEXT,
    data: *const vk::DebugUtilsMessengerCallbackDataEXT<'_>,
    user_data: *mut c_void,
) -> vk::Bool32 {
    // SAFETY: the layer passes callback data valid for this call, or null.
    let data = unsafe { data.as_ref() };
    let message = data
        .map(|d| d.p_message)
        .filter(|p| !p.is_null())
        // SAFETY: a non-null `pMessage` is a NUL-terminated string valid for this call.
        .map_or("<no message>".into(), |p: *const c_char| unsafe {
            CStr::from_ptr(p).to_string_lossy()
        });
    // SAFETY: both registrations point at the `Gpu`'s boxed counter, which outlives the
    // instance (or is leaked with it).
    let messages = unsafe { &*user_data.cast::<AtomicU64>() };
    messages.fetch_add(1, Ordering::Relaxed);
    let _ = writeln!(
        io::stderr().lock(),
        "validation {severity:?} {types:?}: {message}"
    );
    vk::FALSE
}

/// The messenger: warnings and errors of every message type, counted into `messages`.
fn messenger_info(messages: &AtomicU64) -> vk::DebugUtilsMessengerCreateInfoEXT<'_> {
    vk::DebugUtilsMessengerCreateInfoEXT::default()
        .message_severity(
            vk::DebugUtilsMessageSeverityFlagsEXT::WARNING
                | vk::DebugUtilsMessageSeverityFlagsEXT::ERROR,
        )
        .message_type(
            vk::DebugUtilsMessageTypeFlagsEXT::GENERAL
                | vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION
                | vk::DebugUtilsMessageTypeFlagsEXT::PERFORMANCE,
        )
        .pfn_user_callback(Some(on_message))
        .user_data(ptr::from_ref(messages).cast_mut().cast())
}

/// A physical device that qualifies, with its compute queue family.
struct Picked {
    /// The handle.
    physical: vk::PhysicalDevice,
    /// A queue family with compute.
    queue_family: u32,
}

impl Gpu {
    /// Loads the system's Vulkan library, creates the instance (Vulkan 1.4, validation layer,
    /// messenger), the device and the compute pipeline of `spirv`.
    ///
    /// # Safety
    ///
    /// Loading the library runs its initialization code; the library is never freed, so every
    /// table loaded through it stays valid. `spirv` is a valid SPIR-V compute module whose entry
    /// point `main` uses the layout `check.slang` declares (storage buffer at set 0, binding 0;
    /// [`PUSH_BYTES`] of push constants).
    pub unsafe fn new(spirv: &[u32]) -> Outcome<Gpu> {
        // SAFETY: the caller accepts the library's initialization code running.
        let entry = unsafe { Entry::load() }.ctx("loading the Vulkan library")?;
        // SAFETY: a global enumeration with no preconditions.
        let layers = unsafe { entry.enumerate_instance_layer_properties() }
            .ctx("vkEnumerateInstanceLayerProperties")?;
        let layer = LAYER.to_string_lossy();
        if !layers.iter().any(|l| fixed_str(&l.layer_name) == layer) {
            return fail(format!("{layer} is not installed: install the Vulkan SDK"));
        }
        let messages = Box::new(AtomicU64::new(0));
        let app = vk::ApplicationInfo::default()
            .application_name(c"tessera-random-gpu")
            .api_version(vk::API_VERSION_1_4);
        let layer_names = [LAYER.as_ptr()];
        let extension_names = [vk::EXT_DEBUG_UTILS_EXTENSION_NAME.as_ptr()];
        let mut chained = messenger_info(&messages);
        let info = vk::InstanceCreateInfo::default()
            .application_info(&app)
            .enabled_layer_names(&layer_names)
            .enabled_extension_names(&extension_names)
            .push_next(&mut chained);
        // SAFETY: every pointer in `info` borrows a local that outlives the call; the layer was
        // checked above and `VK_EXT_debug_utils` is a loader extension.
        let instance = unsafe { entry.create_instance(&info, None) }.ctx("vkCreateInstance")?;
        let mut gpu = Gpu {
            messages: Some(messages),
            instance,
            messenger: vk::DebugUtilsMessengerEXT::null(),
            device: None,
            memory: vk::PhysicalDeviceMemoryProperties::default(),
            queue: vk::Queue::null(),
            set_layout: vk::DescriptorSetLayout::null(),
            layout: vk::PipelineLayout::null(),
            module: vk::ShaderModule::null(),
            pipeline: vk::Pipeline::null(),
            pool: vk::CommandPool::null(),
            commands: vk::CommandBuffer::null(),
            fence: vk::Fence::null(),
            lost: Cell::new(false),
            closed: false,
        };
        // From here every handle is stored in `gpu` as soon as it exists, so an early return
        // destroys what was created.
        let counter = gpu.messages.as_deref().expect("set above");
        // SAFETY: the instance is live and enables `VK_EXT_debug_utils`; the counter outlives it.
        gpu.messenger = unsafe {
            gpu.instance
                .create_debug_utils_messenger_ext(&messenger_info(counter), None)
        }
        .ctx("vkCreateDebugUtilsMessengerEXT")?;
        let picked = pick(&gpu.instance)?;
        // SAFETY: `physical` was enumerated from the live instance.
        gpu.memory = unsafe {
            gpu.instance
                .get_physical_device_memory_properties(picked.physical)
        };
        gpu.create_device(&picked)?;
        // SAFETY: the caller vouches for `spirv`.
        unsafe { gpu.create_pipeline(spirv, picked.queue_family) }?;
        Ok(gpu)
    }

    /// Validation warnings and errors counted so far.
    pub fn messages(&self) -> u64 {
        self.messages
            .as_deref()
            .map_or(0, |m| m.load(Ordering::Relaxed))
    }

    /// Destroys every handle, instance last, and returns the validation warnings and errors
    /// counted over the harness's whole life, destruction included. Fails when completion was
    /// not established and the handles were leaked instead.
    pub fn close(mut self) -> Outcome<u64> {
        if !self.teardown() {
            return fail("completion not established: the handles were leaked, not destroyed");
        }
        Ok(self.messages())
    }

    /// The device: one queue of the picked family, with `shaderInt64`, `synchronization2` and
    /// `pushDescriptor` enabled.
    fn create_device(&mut self, picked: &Picked) -> Outcome<()> {
        let priorities = [1.0];
        let queues = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(picked.queue_family)
            .queue_priorities(&priorities)];
        let mut features = vk::PhysicalDeviceFeatures2::default()
            .features(vk::PhysicalDeviceFeatures::default().shader_int64(true));
        let mut v13 = vk::PhysicalDeviceVulkan13Features::default().synchronization2(true);
        let mut v14 = vk::PhysicalDeviceVulkan14Features::default().push_descriptor(true);
        let info = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queues)
            .push_next(&mut features)
            .push_next(&mut v13)
            .push_next(&mut v14);
        // SAFETY: `physical` belongs to the instance and supports everything enabled (checked
        // by `pick`; `synchronization2` is required by Vulkan 1.3); every pointer in `info`
        // borrows a local that outlives the call.
        let device = unsafe { self.instance.create_device(picked.physical, &info, None) }
            .ctx("vkCreateDevice")?;
        let device = self.device.insert(device);
        // SAFETY: the device was created with one queue in this family.
        self.queue = unsafe { device.get_device_queue(picked.queue_family, 0) };
        Ok(())
    }

    /// The descriptor and pipeline layouts, the module, the pipeline, the command pool and its
    /// buffer, and the fence.
    ///
    /// # Safety
    ///
    /// As [`Gpu::new`] for `spirv`; the device exists.
    unsafe fn create_pipeline(&mut self, spirv: &[u32], queue_family: u32) -> Outcome<()> {
        let device = self.device.as_ref().expect("the device is created first");
        let bindings = [vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::COMPUTE)];
        let set_info = vk::DescriptorSetLayoutCreateInfo::default()
            .flags(vk::DescriptorSetLayoutCreateFlags::PUSH_DESCRIPTOR)
            .bindings(&bindings);
        // SAFETY: the device is live and enables `pushDescriptor`.
        self.set_layout = unsafe { device.create_descriptor_set_layout(&set_info, None) }
            .ctx("vkCreateDescriptorSetLayout")?;
        let set_layouts = [self.set_layout];
        let ranges = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .offset(0)
            .size(PUSH_BYTES)];
        let layout_info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(&set_layouts)
            .push_constant_ranges(&ranges);
        // SAFETY: the set layout is live on the device.
        self.layout = unsafe { device.create_pipeline_layout(&layout_info, None) }
            .ctx("vkCreatePipelineLayout")?;
        let module_info = vk::ShaderModuleCreateInfo::default().code(spirv);
        // SAFETY: the caller vouches that `spirv` is a valid module.
        self.module = unsafe { device.create_shader_module(&module_info, None) }
            .ctx("vkCreateShaderModule")?;
        let stage = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::COMPUTE)
            .module(self.module)
            .name(c"main");
        let infos = [vk::ComputePipelineCreateInfo::default()
            .stage(stage)
            .layout(self.layout)];
        let mut pipelines = [vk::Pipeline::null()];
        // SAFETY: the module and layout are live on the device and match (the caller's
        // contract); every pointer borrows a local that outlives the call.
        let result = unsafe {
            device.create_compute_pipelines(vk::PipelineCache::null(), &infos, None, &mut pipelines)
        };
        self.pipeline = pipelines[0];
        let code = result.ctx("vkCreateComputePipelines")?;
        if code != vk::Result::SUCCESS || self.pipeline.is_null() {
            return fail(format!("vkCreateComputePipelines returned {code}"));
        }
        let pool_info = vk::CommandPoolCreateInfo::default().queue_family_index(queue_family);
        // SAFETY: the device has a queue in `queue_family`.
        self.pool =
            unsafe { device.create_command_pool(&pool_info, None) }.ctx("vkCreateCommandPool")?;
        let alloc_info = vk::CommandBufferAllocateInfo::default()
            .command_pool(self.pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(1);
        let mut commands = [vk::CommandBuffer::null()];
        // SAFETY: the pool is live; `commands` holds `command_buffer_count` handles.
        unsafe { device.allocate_command_buffers(&alloc_info, &mut commands) }
            .ctx("vkAllocateCommandBuffers")?;
        self.commands = commands[0];
        // SAFETY: the device is live; the fence starts unsignaled.
        self.fence = unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None) }
            .ctx("vkCreateFence")?;
        Ok(())
    }

    /// Dispatches `threads` threads with push constants `push` (mode, count, root low, root
    /// high) into a fresh buffer of `words` words, waits, and returns the buffer's words.
    pub fn run(&self, push: [u32; 4], threads: u32, words: usize) -> Outcome<Vec<u32>> {
        if self.lost.get() {
            return fail("the GPU was lost by an earlier run");
        }
        let device = self.device.as_ref().expect("`new` created the device");
        let bytes = (words * 4) as vk::DeviceSize;
        let output = Output::create(self, device, bytes)?;
        let infos = [vk::DescriptorBufferInfo::default()
            .buffer(output.buffer)
            .offset(0)
            .range(vk::WHOLE_SIZE)];
        let writes = [vk::WriteDescriptorSet::default()
            .dst_binding(0)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .buffer_info(&infos)];
        let to_host = [vk::BufferMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
            .src_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::HOST)
            .dst_access_mask(vk::AccessFlags2::HOST_READ)
            .buffer(output.buffer)
            .size(vk::WHOLE_SIZE)];
        let before_read = vk::DependencyInfo::default().buffer_memory_barriers(&to_host);
        let cmd = self.commands;
        // SAFETY: every object is this harness's own; the command buffer is not pending (the
        // previous run waited for its fence), so the pool reset is valid; the push constants
        // fit the layout's range; every pointer borrows a local that outlives its call.
        unsafe {
            device
                .reset_command_pool(self.pool, vk::CommandPoolResetFlags::empty())
                .ctx("vkResetCommandPool")?;
            let begin = vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            device
                .begin_command_buffer(cmd, &begin)
                .ctx("vkBeginCommandBuffer")?;
            device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.pipeline);
            device.cmd_push_descriptor_set(
                cmd,
                vk::PipelineBindPoint::COMPUTE,
                self.layout,
                0,
                &writes,
            );
            device.cmd_push_constants(
                cmd,
                self.layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                &push[..],
            );
            device.cmd_dispatch(cmd, threads.div_ceil(LOCAL_SIZE), 1, 1);
            device.cmd_pipeline_barrier2(cmd, &before_read);
            device.end_command_buffer(cmd).ctx("vkEndCommandBuffer")?;
        }
        self.submit_and_wait(device, cmd)?;
        // SAFETY: the run completed (fence waited), and its last barrier made the writes
        // visible to the host.
        unsafe { output.read(device, words) }
    }

    /// Submits `cmd` with the fence, waits for it and resets it. When completion cannot be
    /// established, the harness is marked lost.
    fn submit_and_wait(&self, device: &Device, cmd: vk::CommandBuffer) -> Outcome<()> {
        let command_infos = [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)];
        let submits = [vk::SubmitInfo2::default().command_buffer_infos(&command_infos)];
        // SAFETY: `cmd` was recorded on this device; the queue and fence are its own, and the
        // fence is unsignaled (created so, and reset after every wait).
        let failure = match unsafe { device.queue_submit2(self.queue, &submits, self.fence) } {
            Err(code) => format!("vkQueueSubmit2: {code}"),
            // SAFETY: the fence is this device's.
            Ok(()) => match unsafe { device.wait_for_fences(&[self.fence], true, u64::MAX) } {
                Ok(vk::Result::SUCCESS) => {
                    // SAFETY: the fence is signaled and no submit uses it.
                    return unsafe { device.reset_fences(&[self.fence]) }.ctx("vkResetFences");
                }
                Ok(code) => format!("vkWaitForFences returned {code}"),
                Err(code) => format!("vkWaitForFences: {code}"),
            },
        };
        // SAFETY: the queue is this device's.
        let idle = unsafe { device.queue_wait_idle(self.queue) }.is_ok();
        // SAFETY: the fence is this device's, and once the queue is idle no submit uses it, so
        // it can be reset for the next run.
        let settled = idle && unsafe { device.reset_fences(&[self.fence]) }.is_ok();
        if !settled {
            self.lost.set(true);
        }
        fail(failure)
    }

    /// Waits for the device, then destroys every handle in reverse order of creation, once.
    /// Returns false, leaking every handle and the counter, when the harness is lost or the wait
    /// fails. Destroying a null handle is a no-op.
    fn teardown(&mut self) -> bool {
        if self.closed {
            return true;
        }
        self.closed = true;
        if self.lost.get() {
            core::mem::forget(self.messages.take());
            return false;
        }
        if let Some(device) = &self.device {
            // SAFETY: the device is live and only this owner destroys it.
            match unsafe { device.device_wait_idle() } {
                Ok(()) | Err(vk::Result::ERROR_DEVICE_LOST) => {}
                Err(_) => {
                    core::mem::forget(self.messages.take());
                    return false;
                }
            }
            // SAFETY: the device is idle, so no handle is in use; each was created on it and is
            // destroyed once, here (null ones are no-ops); the pool frees its command buffer.
            unsafe {
                device.destroy_fence(self.fence, None);
                device.destroy_command_pool(self.pool, None);
                device.destroy_pipeline(self.pipeline, None);
                device.destroy_shader_module(self.module, None);
                device.destroy_pipeline_layout(self.layout, None);
                device.destroy_descriptor_set_layout(self.set_layout, None);
                device.destroy_device(None);
            }
        }
        // SAFETY: the device is destroyed; the messenger and instance are live and only this
        // owner destroys them.
        unsafe {
            if !self.messenger.is_null() {
                self.instance
                    .destroy_debug_utils_messenger_ext(self.messenger, None);
            }
            self.instance.destroy_instance(None);
        }
        true
    }
}

impl Drop for Gpu {
    /// Tears down unless [`Gpu::close`] did; a drop cannot report a leak, so the test closes.
    fn drop(&mut self) {
        self.teardown();
    }
}

/// The first physical device with Vulkan 1.4, `shaderInt64`, `pushDescriptor` and a compute
/// queue, or a failure listing why each was rejected.
fn pick(instance: &Instance) -> Outcome<Picked> {
    // SAFETY: the instance is live.
    let physicals =
        unsafe { instance.enumerate_physical_devices() }.ctx("vkEnumeratePhysicalDevices")?;
    let mut rejected = Vec::new();
    for physical in physicals {
        // SAFETY: `physical` was enumerated from the live instance.
        let properties = unsafe { instance.get_physical_device_properties(physical) };
        let name = fixed_str(&properties.device_name);
        if !ApiVersion::new(properties.api_version).is_ok_and(|v| v >= ApiVersion::V1_4) {
            rejected.push(format!("{name}: Vulkan below 1.4"));
            continue;
        }
        let mut v14 = vk::PhysicalDeviceVulkan14Features::default();
        let mut features = vk::PhysicalDeviceFeatures2::default().push_next(&mut v14);
        // SAFETY: as above; the device has Vulkan 1.4, so it knows the chained struct.
        unsafe { instance.get_physical_device_features2(physical, &mut features) };
        if features.features.shader_int64 != vk::TRUE {
            rejected.push(format!("{name}: no shaderInt64"));
            continue;
        }
        if v14.push_descriptor != vk::TRUE {
            rejected.push(format!("{name}: no pushDescriptor"));
            continue;
        }
        // SAFETY: as above.
        let families = unsafe { instance.get_physical_device_queue_family_properties(physical) };
        match (0u32..)
            .zip(&families)
            .find(|(_, f)| f.queue_flags.contains(vk::QueueFlags::COMPUTE))
        {
            Some((queue_family, _)) => {
                return Ok(Picked {
                    physical,
                    queue_family,
                });
            }
            None => rejected.push(format!("{name}: no compute queue")),
        }
    }
    fail(format!(
        "no GPU has Vulkan 1.4, shaderInt64, pushDescriptor and a compute queue: [{}]",
        rejected.join("; ")
    ))
}

/// A run's output: a host-visible storage buffer and its memory, destroyed on drop unless the
/// harness is lost.
struct Output<'g> {
    /// The harness, whose lost flag the drop reads.
    gpu: &'g Gpu,
    /// The device both belong to.
    device: &'g Device,
    /// The storage buffer.
    buffer: vk::Buffer,
    /// Its memory, bound at offset 0.
    memory: vk::DeviceMemory,
}

impl<'g> Output<'g> {
    /// A storage buffer of `bytes` bytes in host-visible, coherent memory. Each handle is owned
    /// by the returned value (or the partial one an error drops) as soon as it exists.
    fn create(gpu: &'g Gpu, device: &'g Device, bytes: vk::DeviceSize) -> Outcome<Output<'g>> {
        let mut output = Output {
            gpu,
            device,
            buffer: vk::Buffer::null(),
            memory: vk::DeviceMemory::null(),
        };
        let info = vk::BufferCreateInfo::default()
            .size(bytes)
            .usage(vk::BufferUsageFlags::STORAGE_BUFFER);
        // SAFETY: the device is live; `info` describes an exclusive buffer.
        output.buffer = unsafe { device.create_buffer(&info, None) }.ctx("vkCreateBuffer")?;
        // SAFETY: the buffer is live on the device.
        let requirements = unsafe { device.get_buffer_memory_requirements(output.buffer) };
        let flags = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        let count = gpu.memory.memory_type_count as usize;
        let Some((index, _)) = (0u32..)
            .zip(gpu.memory.memory_types.iter().take(count))
            .find(|(i, t)| {
                requirements.memory_type_bits & (1 << i) != 0 && t.property_flags.contains(flags)
            })
        else {
            return fail(format!("no memory type with {flags:?}"));
        };
        let alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(requirements.size)
            .memory_type_index(index);
        // SAFETY: `index` is one of the device's memory types.
        output.memory = unsafe { device.allocate_memory(&alloc, None) }.ctx("vkAllocateMemory")?;
        // SAFETY: the memory was allocated for the buffer's requirements; neither is bound.
        unsafe { device.bind_buffer_memory(output.buffer, output.memory, 0) }
            .ctx("vkBindBufferMemory")?;
        Ok(output)
    }

    /// The first `words` words of the buffer.
    ///
    /// # Safety
    ///
    /// The GPU's writes to the buffer completed and are visible to the host.
    unsafe fn read(&self, device: &Device, words: usize) -> Outcome<Vec<u32>> {
        let bytes = (words * 4) as vk::DeviceSize;
        let map = vk::MemoryMapInfo::default().memory(self.memory).size(bytes);
        // SAFETY: the memory is host visible, this output's own and not mapped.
        let data = unsafe { device.map_memory2(&map) }.ctx("vkMapMemory2")?;
        // SAFETY: `data` maps `bytes` bytes of coherent memory, aligned to at least
        // `minMemoryMapAlignment` (64), that the completed run wrote.
        let out = unsafe { slice::from_raw_parts(data.cast::<u32>(), words) }.to_vec();
        let unmap = vk::MemoryUnmapInfo::default().memory(self.memory);
        // SAFETY: the memory is mapped and `data` is not used again.
        unsafe { device.unmap_memory2(&unmap) }.ctx("vkUnmapMemory2")?;
        Ok(out)
    }
}

impl Drop for Output<'_> {
    fn drop(&mut self) {
        if self.gpu.lost.get() {
            return;
        }
        // SAFETY: the harness is not lost, so every run using the buffer completed; both were
        // created on the device and are destroyed once, here (null ones are no-ops).
        unsafe {
            self.device.destroy_buffer(self.buffer, None);
            self.device.free_memory(self.memory, None);
        }
    }
}
