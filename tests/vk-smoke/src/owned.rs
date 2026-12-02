//! Owners: every Vulkan object the program creates is held by one of these from the moment it
//! exists, so every exit path destroys it exactly once, after its work completed. Command buffers
//! are the exception: their pool frees them.
//!
//! Ownership is in the types: an [`OwnedDevice`] borrows its instance (through its [`Gpu`]) and
//! every [`Owned`] child borrows its device, so the borrow checker orders the drops. A struct's
//! owned fields drop in declaration order, and locals in reverse order of declaration.
//!
//! When completion of submitted work cannot be established, the instance is abandoned: every
//! owner of it leaks its handle instead of destroying it, since destroying an object the device
//! may still use is invalid (VUID-vkDestroyBuffer-buffer-00922 and its siblings).

use crate::failure::{Outcome, fail};
use crate::gpu::Gpu;
use crate::validation::Collector;
use core::cell::Cell;
use core::mem::ManuallyDrop;
use core::ops::Deref;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::thread;
use tessera_vk::vk;
use tessera_vk::{Device, Instance};

#[cfg(test)]
#[path = "../tests/ownership/guard.rs"]
mod tests;

/// Abandons the parent if control leaves an operation without proof of completion.
struct Unsettled<'i>(Option<&'i Cell<bool>>);

impl Unsettled<'_> {
    /// The operation completed, or its rejection guarantees it issued no work.
    fn settle(mut self) {
        self.0 = None;
    }
}

impl Drop for Unsettled<'_> {
    fn drop(&mut self) {
        if let Some(abandoned) = self.0 {
            abandoned.set(true);
        }
    }
}

/// A handle created on `device`, destroyed by `destroy` when dropped unless the device is
/// abandoned.
pub struct Owned<'d, H: Copy> {
    /// The device the handle was created on.
    device: &'d OwnedDevice<'d>,
    /// The owned handle.
    handle: H,
    /// Destroys the handle; called once, on drop.
    destroy: unsafe fn(&Device, H),
}

impl<'d, H: Copy> Owned<'d, H> {
    /// Takes ownership of `handle`.
    ///
    /// # Safety
    ///
    /// `handle` is live and was created on `device`, `destroy` destroys it, and nothing else
    /// destroys it.
    pub unsafe fn new(
        device: &'d OwnedDevice<'d>,
        handle: H,
        destroy: unsafe fn(&Device, H),
    ) -> Owned<'d, H> {
        device.gpu.instance().adopt(&device.children);
        Owned {
            device,
            handle,
            destroy,
        }
    }

    /// The handle, still owned.
    pub fn handle(&self) -> H {
        self.handle
    }

    /// The device the handle was created on.
    pub fn device(&self) -> &'d OwnedDevice<'d> {
        self.device
    }
}

impl<H: Copy> Drop for Owned<'_, H> {
    fn drop(&mut self) {
        if self.device.abandoned() {
            return;
        }
        let pending = self.device.gpu.instance().unsettled();
        // SAFETY: `Owned::new`'s caller vouched that `destroy` destroys the live `handle`,
        // created on the device, and that nothing else does; this is the one call. The device
        // is not abandoned, so every submit it made completed (`OwnedDevice::submit_and_wait`).
        let destroy = || unsafe { (self.destroy)(&self.device.device, self.handle) };
        if thread::panicking() {
            // An outer unwind is already cleaning up. Preserve its cause if cleanup also fails.
            if catch_unwind(AssertUnwindSafe(destroy)).is_err() {
                return;
            }
        } else {
            destroy();
        }
        self.device.children.set(self.device.children.get() - 1);
        pending.settle();
    }
}

/// The destroy functions [`Owned::new`] takes, one per handle type.
pub mod destroy {
    use tessera_vk::Device;
    use tessera_vk::vk;

    /// One `unsafe fn(&Device, H)` per entry, calling the device's destroy command.
    macro_rules! destroy {
        ($($name:ident: $handle:ty => $command:ident,)*) => {$(
            #[doc = concat!("`Device::", stringify!($command), "`.")]
            ///
            /// # Safety
            ///
            /// `handle` is live, was created from `device`, is not in use, and is destroyed
            /// only here.
            pub unsafe fn $name(device: &Device, handle: $handle) {
                // SAFETY: the caller upholds the contract above.
                unsafe { device.$command(handle, None) }
            }
        )*};
    }

    destroy! {
        buffer: vk::Buffer => destroy_buffer,
        memory: vk::DeviceMemory => free_memory,
        image: vk::Image => destroy_image,
        image_view: vk::ImageView => destroy_image_view,
        command_pool: vk::CommandPool => destroy_command_pool,
        fence: vk::Fence => destroy_fence,
        shader_module: vk::ShaderModule => destroy_shader_module,
        pipeline_layout: vk::PipelineLayout => destroy_pipeline_layout,
        pipeline: vk::Pipeline => destroy_pipeline,
        pipeline_binary: vk::PipelineBinaryKHR => destroy_pipeline_binary_khr,
    }
}

/// A device created on its [`Gpu`]. [`OwnedDevice::close`] waits for the device's work, then
/// destroys it, or abandons the instance and fails when the wait cannot establish completion.
/// Its drop closes it too, but a drop cannot report the failure, so owners call `close`.
pub struct OwnedDevice<'i> {
    /// The GPU the device was created on; it borrows the instance.
    gpu: Gpu<'i>,
    /// The owned device.
    device: Device,
    /// Set once the device is closed, so it is closed once.
    closed: bool,
    /// Adopted handles whose destroy call has not returned, including forgotten owners.
    children: Cell<usize>,
}

impl<'i> OwnedDevice<'i> {
    /// Takes ownership of `device`.
    ///
    /// # Safety
    ///
    /// `device` is live and nothing else destroys it. It was created on `gpu`'s physical device
    /// through `gpu.instance()` (as their tables answer for it), with one queue in
    /// `gpu.queue_family()`, `VK_KHR_pipeline_binary` and the features [`Gpu::create_device`]
    /// enables. Every function pointer in its table stays valid while it lives. Every command
    /// this crate's safe items call through it is valid on it or not loaded: a `tessera-vk`
    /// wrapper panics on an unloaded command, which makes no Vulkan call.
    pub unsafe fn new(gpu: Gpu<'i>, device: Device) -> OwnedDevice<'i> {
        let instance = gpu.instance();
        instance.adopt(&instance.devices);
        OwnedDevice {
            gpu,
            device,
            closed: false,
            children: Cell::new(0),
        }
    }

    /// Waits for the device's work, then destroys the device. When the wait fails, other than
    /// with `ERROR_DEVICE_LOST`, completion is not established: the instance is abandoned, so
    /// neither the device nor the instance is destroyed, and the failure says so. The same
    /// policy applies to a still-owned child or a missing teardown command. When the
    /// instance is already abandoned, nothing is done: the call that abandoned it failed.
    pub fn close(mut self) -> Outcome<()> {
        self.teardown()
    }

    /// The GPU the device was created on.
    pub fn gpu(&self) -> &Gpu<'i> {
        &self.gpu
    }

    /// True once the instance is abandoned: no owner destroys anything.
    pub fn abandoned(&self) -> bool {
        self.gpu.instance().abandoned()
    }

    /// Submits `submits` to `queue` with `fence` and waits for the fence.
    ///
    /// Refuses an abandoned instance or unavailable submit/wait dispatch before issuing work.
    /// Unwinding with completion still outstanding abandons the instance.
    ///
    /// It returns with no work of the submit pending, or with the instance abandoned:
    /// - a submit that fails with `ERROR_OUT_OF_HOST_MEMORY` or `ERROR_OUT_OF_DEVICE_MEMORY`
    ///   left nothing pending (the `vkQueueSubmit2` reference page);
    /// - a fence wait that returns `SUCCESS` or fails with `ERROR_DEVICE_LOST` ended the work
    ///   (a lost device completes every command);
    /// - any other submit or wait failure is settled with `vkQueueWaitIdle`; when that wait
    ///   also fails, other than with `ERROR_DEVICE_LOST`, the instance is abandoned.
    ///
    /// # Safety
    ///
    /// The caller upholds `vkQueueSubmit2`'s valid usage: `queue` and `fence` belong to this
    /// device, the fence is unsignaled, and every command buffer in `submits` was recorded on
    /// this device.
    pub unsafe fn submit_and_wait(
        &self,
        queue: vk::Queue,
        submits: &[vk::SubmitInfo2<'_>],
        fence: vk::Fence,
    ) -> Outcome<()> {
        if self.abandoned() {
            return fail("cannot submit on an abandoned instance");
        }
        let table = self.device.table();
        for (loaded, name) in [
            (table.queue_submit2.is_some(), "vkQueueSubmit2"),
            (table.wait_for_fences.is_some(), "vkWaitForFences"),
            (table.queue_wait_idle.is_some(), "vkQueueWaitIdle"),
        ] {
            if !loaded {
                return fail(format!("{name} is unavailable; no work submitted"));
            }
        }
        let pending = self.gpu.instance().unsettled();
        // SAFETY: the caller upholds the command's valid usage.
        let submitted = unsafe { self.device.queue_submit2(queue, submits, fence) };
        let unsettled = match submitted {
            Err(
                code @ (vk::Result::ERROR_OUT_OF_HOST_MEMORY
                | vk::Result::ERROR_OUT_OF_DEVICE_MEMORY),
            ) => {
                pending.settle();
                return fail(format!("vkQueueSubmit2: {code}"));
            }
            Err(code) => format!("vkQueueSubmit2: {code}"),
            Ok(()) => {
                // SAFETY: the fence belongs to this device (the caller's contract).
                match unsafe { self.device.wait_for_fences(&[fence], true, u64::MAX) } {
                    Ok(vk::Result::SUCCESS) => {
                        pending.settle();
                        return Ok(());
                    }
                    Err(code @ vk::Result::ERROR_DEVICE_LOST) => {
                        pending.settle();
                        return fail(format!("vkWaitForFences after the submit: {code}"));
                    }
                    Ok(code) => format!("vkWaitForFences after the submit returned {code}"),
                    Err(code) => format!("vkWaitForFences after the submit: {code}"),
                }
            }
        };
        // SAFETY: the queue belongs to this device (the caller's contract).
        match unsafe { self.device.queue_wait_idle(queue) } {
            Ok(()) | Err(vk::Result::ERROR_DEVICE_LOST) => {
                pending.settle();
                fail(unsettled)
            }
            Err(code) => fail(format!(
                "{unsettled}; vkQueueWaitIdle: {code}; completion not established: nothing \
                     is destroyed"
            )),
        }
    }

    /// [`OwnedDevice::close`]'s work; it runs once, from `close` or from the drop.
    fn teardown(&mut self) -> Outcome<()> {
        if self.closed || self.abandoned() {
            return Ok(());
        }
        let parent = self.gpu.instance();
        let pending = parent.unsettled();
        if self.children.get() != 0 {
            return fail("device still owns live child handles; instance abandoned");
        }
        let table = self.device.table();
        for (loaded, name) in [
            (table.device_wait_idle.is_some(), "vkDeviceWaitIdle"),
            (table.destroy_device.is_some(), "vkDestroyDevice"),
        ] {
            if !loaded {
                return fail(format!("{name} is unavailable; instance abandoned"));
            }
        }
        // SAFETY: the device is live (`OwnedDevice::new`) and not yet destroyed (`closed`); its
        // adopted children have all confirmed destruction.
        match unsafe { self.device.device_wait_idle() } {
            Ok(()) | Err(vk::Result::ERROR_DEVICE_LOST) => {
                // SAFETY: as above; the wait ended every command on the device (a lost device
                // completes them), and only this owner destroys it, once.
                unsafe { self.device.destroy_device(None) };
                self.closed = true;
                parent.devices.set(parent.devices.get() - 1);
                pending.settle();
                Ok(())
            }
            Err(code) => fail(format!(
                "vkDeviceWaitIdle: {code}; completion not established: the device and the \
                     instance are not destroyed"
            )),
        }
    }
}

impl Deref for OwnedDevice<'_> {
    type Target = Device;

    fn deref(&self) -> &Self::Target {
        &self.device
    }
}

impl Drop for OwnedDevice<'_> {
    /// Closes the device unless [`OwnedDevice::close`] did; a failure leaves the instance
    /// abandoned, which its owner reads from [`OwnedInstance::abandoned`].
    fn drop(&mut self) {
        let _ = self.teardown();
    }
}

/// An instance and its debug messenger, destroyed (messenger first) when dropped unless
/// abandoned. It owns the messenger too: a separate owner would borrow the instance it is stored
/// beside. It holds the abandonment flag every owner of the instance reads.
pub struct OwnedInstance {
    /// The owned instance.
    instance: Instance,
    /// The owned debug messenger, once [`OwnedInstance::set_messenger`] gives it.
    messenger: Option<vk::DebugUtilsMessengerEXT>,
    /// One retained reference for callbacks while Vulkan may still use its user pointer.
    validation: Option<ManuallyDrop<Arc<Collector>>>,
    /// Set when completion of submitted work cannot be established.
    abandoned: Cell<bool>,
    /// Adopted devices that have not completed destruction.
    devices: Cell<usize>,
}

impl OwnedInstance {
    /// Takes ownership of `instance`, with no messenger yet.
    ///
    /// # Safety
    ///
    /// `instance` is live and nothing else destroys it. Every function pointer in its table
    /// stays valid while it lives. Every command this crate's safe items call through it
    /// ([`crate::gpu::pick`], [`Gpu::create_device`], its drop) is valid on it or not loaded: a
    /// `tessera-vk` wrapper panics on an unloaded command, which makes no Vulkan call.
    pub unsafe fn new(instance: Instance) -> OwnedInstance {
        OwnedInstance {
            instance,
            messenger: None,
            validation: None,
            abandoned: Cell::new(false),
            devices: Cell::new(0),
        }
    }

    /// Keeps the callback allocation alive until instance destruction has returned.
    ///
    /// # Safety
    ///
    /// The instance must satisfy [`OwnedInstance::new`] and use this collector for its callback
    /// data.
    pub(crate) unsafe fn with_validation(instance: Instance, collector: Arc<Collector>) -> Self {
        // SAFETY: the caller supplies the same ownership and dispatch guarantees as `new`.
        let mut owner = unsafe { Self::new(instance) };
        owner.validation = Some(ManuallyDrop::new(collector));
        owner
    }

    /// Takes ownership of `messenger`.
    ///
    /// # Safety
    ///
    /// `messenger` is live, was created from this instance, and nothing else destroys it.
    ///
    /// # Panics
    ///
    /// When a messenger is already owned. The instance is abandoned because a second live
    /// messenger cannot be accounted for by this owner.
    pub unsafe fn set_messenger(&mut self, messenger: vk::DebugUtilsMessengerEXT) {
        if self.messenger.is_some() {
            self.abandoned.set(true);
            panic!("the instance already owns a messenger");
        }
        self.messenger = Some(messenger);
    }

    /// True once the instance is abandoned: no owner destroys anything.
    pub fn abandoned(&self) -> bool {
        self.abandoned.get()
    }

    /// Protects every owner until this operation's outcome is known.
    fn unsettled(&self) -> Unsettled<'_> {
        Unsettled(Some(&self.abandoned))
    }

    /// Tracks a child while its handle is live. Loss of an exact count protects the parent.
    fn adopt(&self, children: &Cell<usize>) {
        if let Some(count) = children.get().checked_add(1) {
            children.set(count);
        } else {
            self.abandoned.set(true);
        }
    }
}

impl Deref for OwnedInstance {
    type Target = Instance;

    fn deref(&self) -> &Self::Target {
        &self.instance
    }
}

impl Drop for OwnedInstance {
    fn drop(&mut self) {
        let table = self.instance.table();
        if self.abandoned()
            || self.devices.get() != 0
            || table.destroy_instance.is_none()
            || (self.messenger.is_some() && table.destroy_debug_utils_messenger_ext.is_none())
        {
            return;
        }
        // SAFETY: the instance and its messenger are live (`new`, `set_messenger`), and the
        // adopted devices have all confirmed destruction and both required commands are loaded.
        unsafe {
            if let Some(messenger) = self.messenger {
                self.instance
                    .destroy_debug_utils_messenger_ext(messenger, None);
            }
            self.instance.destroy_instance(None);
        }
        // Every early return (including unwind) keeps the reference with the live handles.
        drop(self.validation.take().map(ManuallyDrop::into_inner));
    }
}
