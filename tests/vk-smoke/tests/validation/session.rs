//! Callback attribution, probe recovery and the registration's ownership lifetime.

use super::*;
use std::panic::{AssertUnwindSafe, catch_unwind};
use tessera_vk::{Instance, InstanceTable};

/// Deliver a synthetic debug message through the same registration as the Vulkan loader.
fn message(session: &Session, id: &CStr) {
    let info = messenger_info(&session.collector);
    let data = vk::DebugUtilsMessengerCallbackDataEXT::default().message_id_name(id);
    // SAFETY: the session and callback strings outlive this synchronous call.
    let accepted = unsafe {
        info.pfn_user_callback.unwrap()(
            vk::DebugUtilsMessageSeverityFlagBitsEXT::WARNING,
            vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION,
            &data,
            info.p_user_data,
        )
    };
    assert_eq!(accepted, vk::FALSE);
}

#[test]
fn failed_recordings_release_the_probe_and_count_provisional_messages() {
    let session = Session::default();
    assert!(session.probe(|| Ok(())).is_err());
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            let _ = session.probe(|| {
                message(&session, HAZARD);
                panic!("recording interrupted")
            });
        }))
        .is_err()
    );
    message(&session, HAZARD);
    assert_eq!(session.messages(), 2);
    assert!(
        session
            .probe(|| {
                message(&session, HAZARD);
                fail("recording error")
            })
            .is_err()
    );
    assert!(
        session
            .probe(|| {
                message(&session, HAZARD);
                message(&session, HAZARD);
                Ok(())
            })
            .is_err()
    );
    assert_eq!(session.messages(), 5);
    session
        .probe(|| {
            message(&session, HAZARD);
            Ok(())
        })
        .unwrap();
    assert_eq!(session.messages(), 5);
}

#[test]
fn concurrent_sessions_and_recording_threads_have_distinct_attribution() {
    let first = Session::default();
    let second = Session::default();
    first
        .probe(|| {
            assert!(first.probe(|| panic!("nested interval")).is_err());
            std::thread::scope(|s| {
                s.spawn(|| {
                    assert!(first.probe(|| panic!("overlapping interval")).is_err());
                    second
                        .probe(|| {
                            message(&second, HAZARD);
                            Ok(())
                        })
                        .unwrap();
                });
            });
            message(&first, HAZARD);
            Ok(())
        })
        .unwrap();
    assert_eq!((first.messages(), second.messages()), (0, 0));
    assert!(
        first
            .probe(|| {
                std::thread::scope(|s| {
                    s.spawn(|| message(&first, HAZARD));
                });
                message(&first, HAZARD);
                Ok(())
            })
            .is_err()
    );
    assert_eq!((first.messages(), second.messages()), (2, 0));
    first.collector.counts().messages = u64::MAX;
    assert!(
        first
            .probe(|| {
                message(&first, HAZARD);
                message(&first, c"OTHER");
                Ok(())
            })
            .is_err()
    );
    assert_eq!(first.messages(), u64::MAX);
}

/// `vkDestroyInstance` reporting one message through the collector its handle points to.
unsafe extern "system" fn destroy(instance: vk::Instance, _: *const vk::AllocationCallbacks<'_>) {
    // SAFETY: this mock's handle is the collector address retained through destruction.
    let collector = unsafe { &*instance.as_raw().cast::<Collector>() };
    collector.classify(None);
}

#[test]
fn callback_reference_lives_through_destruction_and_stays_with_abandoned_handles() {
    for completed in [true, false] {
        let session = Session::default();
        let pointer = Arc::into_raw(session.collector.clone());
        let table = InstanceTable {
            destroy_instance: completed.then_some(destroy),
            ..Default::default()
        };
        let handle = vk::Instance::from_raw(pointer.cast_mut().cast());
        // SAFETY: only this owner uses the mock and its static dispatch. The retained
        // strong reference comes from into_raw above and is transferred to the owner.
        let owned = unsafe {
            OwnedInstance::with_validation(
                Instance::from_parts(handle, table),
                Arc::from_raw(pointer),
            )
        };
        assert_eq!(Arc::strong_count(&session.collector), 2);
        drop(owned);
        if completed {
            assert_eq!(session.messages(), 1);
            assert_eq!(Arc::strong_count(&session.collector), 1);
        } else {
            assert_eq!(Arc::strong_count(&session.collector), 2);
            // SAFETY: the mock has no live driver and will never call back. Release the one
            // retained owner count explicitly; the separate session reference remains live.
            unsafe { Arc::decrement_strong_count(pointer) };
        }
    }
}
