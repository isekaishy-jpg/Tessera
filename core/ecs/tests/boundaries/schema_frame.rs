use super::{Cursor, SCHEMA_LIMIT, checked_header};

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
