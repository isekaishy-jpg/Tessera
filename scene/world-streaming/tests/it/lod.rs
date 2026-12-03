//! Simulation tier selection and cadence at their boundaries.

use tessera_world_streaming::LodPolicy;

#[test]
fn hysteresis_has_explicit_boundaries() {
    let policy = LodPolicy::new(&[1, 4, 16], &[(9., 11.), (29., 31.)]).unwrap();
    assert_eq!(policy.tier(0, 11.), Some(0));
    assert_eq!(policy.tier(1, 9.), Some(1));
    assert_eq!(policy.tier(2, 8.), Some(0));
    assert_eq!(policy.tier(0, 35.), Some(2));
    assert!(!policy.due(2, 4));
    assert!(policy.due(1, 4));
    assert!(policy.due(2, 16));
    assert_eq!(policy.tier(0, f32::NAN), None);
    assert!(LodPolicy::new(&[1, 0], &[(1., 2.)]).is_none());
}
