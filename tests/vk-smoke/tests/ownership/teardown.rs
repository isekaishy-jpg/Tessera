//! Teardown of the device and the instance: the device is destroyed only after its wait
//! established completion, and the instance (messenger first) only when not abandoned.

use super::mock::{
    MissingCommand, instance, owned_device, owned_device_with, unowned_instance, with_device,
};
use super::{EVENTS, Script, TEARDOWN, events, reset, script};
use tessera_vk::Instance;
use tessera_vk::vk;
use tessera_vk_smoke::frame::Frame;
use tessera_vk_smoke::owned::OwnedInstance;

/// The device-wait results that establish completion.
const SETTLED: [vk::Result; 2] = [vk::Result::SUCCESS, vk::Result::ERROR_DEVICE_LOST];

/// The device-wait results that do not.
const FAILED: [vk::Result; 2] = [
    vk::Result::ERROR_OUT_OF_HOST_MEMORY,
    vk::Result::ERROR_OUT_OF_DEVICE_MEMORY,
];

/// Scripts `idle` for the device's wait.
fn script_idle(idle: vk::Result) {
    script(Script {
        idle,
        ..Script::SUCCESS
    });
}

/// Closes a mock device with `idle` scripted for its wait, then drops its instance; returns
/// the close's failure, if any, and the events (one device wait: the drop after `close` does
/// not close again).
fn close(idle: vk::Result) -> (Option<String>, Vec<&'static str>) {
    reset();
    let failure = {
        let instance = instance();
        let device = owned_device(&instance);
        script_idle(idle);
        device.close().err().map(|f| f.to_string())
    };
    (failure, events())
}

/// The events of dropping a mock device, unclosed, and its instance with `idle` scripted for
/// the device's wait.
fn drop_unclosed(idle: vk::Result) -> Vec<&'static str> {
    with_device(|_| script_idle(idle));
    events()
}

#[test]
fn a_settled_device_wait_destroys_everything() {
    for idle in SETTLED {
        assert_eq!(close(idle), (None, TEARDOWN.to_vec()), "{idle:?}");
    }
}

#[test]
fn a_failed_device_wait_fails_and_destroys_neither_device_nor_instance() {
    for idle in FAILED {
        let (failure, log) = close(idle);
        let failure = failure.unwrap_or_default();
        assert!(
            failure.ends_with(
                "completion not established: the device and the instance are not destroyed"
            ),
            "{idle:?}: {failure}"
        );
        assert_eq!(log, ["wait idle"], "{idle:?}");
    }
}

#[test]
fn a_dropped_device_is_closed() {
    for idle in SETTLED {
        assert_eq!(drop_unclosed(idle), TEARDOWN, "{idle:?}");
    }
    for idle in FAILED {
        assert_eq!(drop_unclosed(idle), ["wait idle"], "{idle:?}");
    }
}

#[test]
fn close_reports_missing_teardown_dispatch_and_protects_parents() {
    let commands: [MissingCommand; 2] = [
        ("vkDeviceWaitIdle", |t| t.device_wait_idle = None),
        ("vkDestroyDevice", |t| t.destroy_device = None),
    ];
    for (command, omit) in commands {
        reset();
        {
            let instance = instance();
            let device = owned_device_with(&instance, omit);
            let error = device.close().unwrap_err().to_string();
            assert!(error.contains(command), "{error}");
            assert!(instance.abandoned());
        }
        assert!(events().is_empty());
    }
}

#[test]
fn live_children_protect_their_parent() {
    reset();
    {
        let instance = instance();
        let device = owned_device(&instance);
        std::mem::forget(Frame::create(&device).unwrap());
        assert!(device.close().is_err());
        assert!(instance.abandoned());
    }
    assert!(events().is_empty());
    reset();
    {
        let instance = instance();
        std::mem::forget(owned_device(&instance));
    }
    assert!(events().is_empty());
}

#[test]
fn owned_instance_destroys_messenger_then_instance() {
    reset();
    // SAFETY: the mock instance and messenger are owned only here.
    unsafe {
        let mut owned = OwnedInstance::new(unowned_instance());
        owned.set_messenger(vk::DebugUtilsMessengerEXT::from_raw(5));
    }
    assert_eq!(events(), ["destroy messenger", "destroy instance"]);
    EVENTS.with(|e| e.borrow_mut().clear());
    // SAFETY: as above, with no messenger.
    drop(unsafe { OwnedInstance::new(unowned_instance()) });
    assert_eq!(
        events(),
        ["destroy instance"],
        "no messenger, none destroyed"
    );
}

#[test]
fn instance_teardown_requires_dispatch_for_its_owned_handles() {
    for (messenger, destroy_instance, destroy_messenger, expected) in [
        (false, true, false, &["destroy instance"][..]),
        (true, true, false, &[][..]),
        (true, false, true, &[][..]),
    ] {
        reset();
        let mock = unowned_instance();
        let mut table = mock.table().clone();
        if !destroy_instance {
            table.destroy_instance = None;
        }
        if !destroy_messenger {
            table.destroy_debug_utils_messenger_ext = None;
        }
        let instance = Instance::from_parts(mock.handle(), table);
        // SAFETY: this is the sole owner of the mock handles and their static dispatch.
        let mut owner = unsafe { OwnedInstance::new(instance) };
        if messenger {
            // SAFETY: handle 5 is this mock instance's messenger and has no other owner.
            unsafe { owner.set_messenger(vk::DebugUtilsMessengerEXT::from_raw(5)) };
        }
        drop(owner);
        assert_eq!(events(), expected);
    }
}

#[test]
fn a_second_messenger_panics_and_protects_its_parent() {
    reset();
    let failure = std::panic::catch_unwind(|| {
        // SAFETY: the mock instance and both messengers are owned only here.
        unsafe {
            let mut owned = OwnedInstance::new(unowned_instance());
            owned.set_messenger(vk::DebugUtilsMessengerEXT::from_raw(5));
            owned.set_messenger(vk::DebugUtilsMessengerEXT::from_raw(6));
        }
    })
    .unwrap_err();
    assert_eq!(
        failure.downcast_ref::<&str>(),
        Some(&"the instance already owns a messenger")
    );
    assert!(events().is_empty());
}
