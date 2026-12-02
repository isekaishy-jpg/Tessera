//! The persisted schema header limit is the same for the frame writer and the cursor reader.

use super::{Cursor, SCHEMA_LIMIT, checked_header};
use crate::World;
use crate::reflect::{RuntimeField, RuntimeSchema, RuntimeType};

#[test]
fn reader_and_writer_share_the_inclusive_schema_limit() {
    let mut frame = vec![0; 4 + SCHEMA_LIMIT + 1];
    frame[..4].copy_from_slice(&((SCHEMA_LIMIT + 1) as u32).to_le_bytes());
    assert!(checked_header(&frame[5..]).is_ok());
    assert!(checked_header(&frame[4..]).is_err());
    assert_eq!(
        Cursor(&frame).schema::<u32>().unwrap_err().0,
        "schema header too large"
    );
}

#[test]
#[cfg_attr(miri, ignore = "the exact boundary above covers the limit under Miri")]
fn a_runtime_schema_over_the_limit_does_not_save() {
    let mut world = World::new();
    let schema = RuntimeSchema {
        size: 1,
        align: 1,
        root: RuntimeType::Struct(vec![RuntimeField {
            name: "x".repeat(SCHEMA_LIMIT),
            offset: 0,
            kind: RuntimeType::Bool,
        }]),
    };
    world.reflect_dynamic("large", schema).unwrap();
    assert!(world.save().is_err());
}
