//! The validation layer: the instance enables `VK_LAYER_KHRONOS_validation` and requests
//! synchronization validation; every warning or error message it (or the loader) reports is
//! counted against its session. [`Session::probe`] records one known hazard and verifies that
//! synchronization validation reports it exactly once.

use crate::failure::{Context, Outcome, fail};
use crate::owned::OwnedInstance;
use crate::text;
use core::ffi::{CStr, c_char, c_void};
use core::mem;
use core::ptr;
use std::io::{self, Write};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, ThreadId};
use tessera_vk::Entry;
use tessera_vk::vk;

#[cfg(test)]
#[path = "../tests/validation/session.rs"]
mod tests;

/// The Khronos validation layer.
const LAYER: &CStr = c"VK_LAYER_KHRONOS_validation";

/// The expected synchronization hazard for two writes without a dependency.
const HAZARD: &CStr = c"SYNC-HAZARD-WRITE-AFTER-WRITE";

/// Warning and error counts belonging to one validation run.
#[derive(Default)]
pub struct Session {
    /// Stable callback address shared with the instance owner.
    collector: Arc<Collector>,
    /// A second instance must acquire its own session.
    attempted: bool,
}

/// Mutable counts shared by the create-info and persistent debug messengers.
#[derive(Default)]
pub(crate) struct Collector(Mutex<Counts>);

/// Session gate and the currently outstanding verification, if any.
#[derive(Default)]
struct Counts {
    /// Ordinary warnings and messages returned by failed probes.
    messages: u64,
    /// At most one recording can claim provisional messages.
    probe: Option<Active>,
}

/// Only matching messages on the recording thread qualify as probe candidates.
struct Active {
    /// Khronos invokes each callback on the thread that made the originating call.
    thread: ThreadId,
    /// Matching messages provisionally reserved for verification.
    candidates: u64,
    /// Ordinary messages received by this session during the recording.
    others: u64,
}

impl Collector {
    /// Recovers the gate even if a previous host operation unwound.
    fn counts(&self) -> MutexGuard<'_, Counts> {
        self.0.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    /// Attributes one warning or error without holding any lock across Vulkan calls.
    fn classify(&self, id: Option<&CStr>) -> bool {
        let mut counts = self.counts();
        if let Some(active) = &mut counts.probe {
            if id == Some(HAZARD) && active.thread == thread::current().id() {
                active.candidates = active.candidates.saturating_add(1);
                return true;
            }
            active.others = active.others.saturating_add(1);
        }
        counts.messages = counts.messages.saturating_add(1);
        false
    }

    /// Acquires the recording interval before invoking any user code.
    fn begin(&self) -> Outcome<Probe<'_>> {
        let mut counts = self.counts();
        if counts.probe.is_some() {
            return fail("a validation probe is already active on this session");
        }
        counts.probe = Some(Active {
            thread: thread::current().id(),
            candidates: 0,
            others: 0,
        });
        Ok(Probe(Some(self)))
    }
}

/// Reclassifies provisional messages if recording exits before verification.
struct Probe<'a>(Option<&'a Collector>);

impl Probe<'_> {
    /// Closes the interval and settles its candidates before another probe may begin.
    fn finish(mut self) -> Outcome<()> {
        let mut counts = self.0.take().expect("live probe").counts();
        let probe = counts.probe.take().expect("exclusive recording");
        if probe.candidates == 1 && probe.others == 0 {
            return Ok(());
        }
        counts.messages = counts.messages.saturating_add(probe.candidates);
        drop(counts);
        if probe.others != 0 {
            return fail(format!("the probe raised {} other messages", probe.others));
        }
        fail(format!(
            "the probe's hazard was reported {} times, expected once: synchronization \
             validation (validate_sync, syncval_record_time_validation) is not live",
            probe.candidates
        ))
    }
}

impl Drop for Probe<'_> {
    fn drop(&mut self) {
        if let Some(collector) = self.0 {
            let mut counts = collector.counts();
            if let Some(probe) = counts.probe.take() {
                counts.messages = counts.messages.saturating_add(probe.candidates);
            }
        }
    }
}

/// Counts the message and writes it to stderr. It must not panic: a panic cannot unwind out of
/// an `extern "system"` function, so writes ignore their result (`eprintln!` would panic on a
/// failed write).
unsafe extern "system" fn on_message(
    severity: vk::DebugUtilsMessageSeverityFlagBitsEXT,
    types: vk::DebugUtilsMessageTypeFlagsEXT,
    data: *const vk::DebugUtilsMessengerCallbackDataEXT<'_>,
    user_data: *mut c_void,
) -> vk::Bool32 {
    // SAFETY: the layer passes callback data valid for this call, or null.
    let data = unsafe { data.as_ref() };
    let text_of = |p: *const c_char| {
        // SAFETY: a non-null `pMessage` or `pMessageIdName` is a NUL-terminated string valid
        // for this call.
        (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) })
    };
    let id = data.and_then(|d| text_of(d.p_message_id_name));
    let message = data
        .and_then(|d| text_of(d.p_message))
        .map_or("<no message>".into(), CStr::to_string_lossy);
    // SAFETY: both registrations point at the session collector kept alive by the instance.
    let collector = unsafe { &*user_data.cast::<Collector>() };
    let label = if collector.classify(id) {
        "probe (candidate)"
    } else {
        "validation"
    };
    let _ = writeln!(
        io::stderr().lock(),
        "{label} {severity:?} {types:?}: {message}"
    );
    vk::FALSE
}

/// The messenger: warnings and errors of every message type, to [`on_message`].
fn messenger_info(collector: &Collector) -> vk::DebugUtilsMessengerCreateInfoEXT<'_> {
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
        .user_data(ptr::from_ref(collector).cast_mut().cast())
}

impl Session {
    /// Unexpected warnings and errors, including any messages from failed probes.
    pub fn messages(&self) -> u64 {
        self.collector.counts().messages
    }

    /// Requires exactly one expected hazard on this recording thread and no other messages.
    pub fn probe(&self, record: impl FnOnce() -> Outcome<()>) -> Outcome<()> {
        let probe = self.collector.begin()?;
        record()?;
        probe.finish()
    }

    /// Loads the system's Vulkan library and creates the instance (Vulkan 1.4) with the validation
    /// layer and a messenger, requesting synchronization validation (`validate_sync` through
    /// `VK_EXT_layer_settings`, verified by [`Session::probe`]). A messenger is also chained into
    /// the create info, so instance creation and destruction are counted too.
    ///
    /// # Safety
    ///
    /// Loading the library runs its initialization code. The library is never freed, so every table
    /// loaded through it stays valid.
    pub unsafe fn create_instance(&mut self) -> Outcome<OwnedInstance> {
        if mem::replace(&mut self.attempted, true) {
            return fail("this validation session already attempted instance creation");
        }
        // SAFETY: the caller accepts the library's initialization code running.
        let entry = unsafe { Entry::load() }.ctx("loading the Vulkan library")?;
        // SAFETY: global enumerations with no preconditions.
        let layers = unsafe { entry.enumerate_instance_layer_properties() }
            .ctx("vkEnumerateInstanceLayerProperties")?;
        let layer = LAYER.to_string_lossy();
        if !text::has_layer(&layers, LAYER) {
            return fail(format!("{layer} is not installed: install the Vulkan SDK"));
        }
        // SAFETY: as above; `LAYER` is a listed layer.
        let layer_extensions =
            unsafe { entry.enumerate_instance_extension_properties(Some(LAYER)) }
                .ctx("vkEnumerateInstanceExtensionProperties")?;
        if !text::has_extension(&layer_extensions, vk::EXT_LAYER_SETTINGS_EXTENSION_NAME) {
            return fail(format!("{layer} does not offer VK_EXT_layer_settings"));
        }

        let app = vk::ApplicationInfo::default()
            .application_name(c"tessera-vk-smoke")
            .api_version(vk::API_VERSION_1_4);
        let layer_names = [LAYER.as_ptr()];
        let extension_names = [
            vk::EXT_DEBUG_UTILS_EXTENSION_NAME.as_ptr(),
            vk::EXT_LAYER_SETTINGS_EXTENSION_NAME.as_ptr(),
        ];
        let validate_sync: [vk::Bool32; 1] = [vk::TRUE];
        let settings = [vk::LayerSettingEXT::default()
            .layer_name(LAYER)
            .setting_name(c"validate_sync")
            .r#type(vk::LayerSettingTypeEXT::BOOL32)
            .values(&validate_sync)];
        let mut layer_settings = vk::LayerSettingsCreateInfoEXT::default().settings(&settings);
        let mut chained = messenger_info(&self.collector);
        let info = vk::InstanceCreateInfo::default()
            .application_info(&app)
            .enabled_layer_names(&layer_names)
            .enabled_extension_names(&extension_names)
            .push_next(&mut layer_settings)
            .push_next(&mut chained);
        // SAFETY: every pointer in `info` borrows a local that outlives the call; the layer and its
        // extension were checked above, and `VK_EXT_debug_utils` is a loader extension.
        let instance = unsafe { entry.create_instance(&info, None) }.ctx("vkCreateInstance")?;
        // SAFETY: `instance` was just created for Vulkan 1.4, so every command `pick`,
        // `Gpu::create_device` and drop is valid. Its library stays loaded for the process.
        // Only this owner destroys the instance, and it retains the callback collector.
        let mut instance =
            unsafe { OwnedInstance::with_validation(instance, self.collector.clone()) };
        // SAFETY: `instance` is live and enables `VK_EXT_debug_utils`.
        let messenger = unsafe {
            instance.create_debug_utils_messenger_ext(&messenger_info(&self.collector), None)
        }
        .ctx("vkCreateDebugUtilsMessengerEXT")?;
        // SAFETY: `messenger` was just created from `instance`, and only it destroys it.
        unsafe { instance.set_messenger(messenger) };
        Ok(instance)
    }
}
