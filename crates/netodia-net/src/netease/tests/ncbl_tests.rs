use super::*;

// Independent Node.js crypto vector with synthetic metadata. The raw frame was also
// decoded with zstdDecompressSync to check the content size and block header.
#[test]
fn desktop_log_matches_the_wire_vector() -> Result<()> {
    let file = encode_file(
        br#"{"os":"pc"}"#.to_vec(),
        "1700000000\x01_pld\x01{\"id\":\"42\",\"time\":12}",
        [0x19; 32],
        [
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x46, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff,
        ],
        12_345,
    )?;
    assert_eq!(
        crate::netease::crypto::hex(&file, false),
        concat!(
            "4e43424c03000000550000112233445546778899aabbccddeeffad0cd96d748d6eb7",
            "f231d61f96fd5d9b72731bb20d62580ef6e7c6681761798939300000393000003700",
            "000043430b005fcf3f675769e03a695b3e31003930000020b1fe8aa573ab79637af3",
            "e3202f4093ae21f06ec31747c270b49e422e9e9d29812f3bdc2ea89335ea2885bc1525d54dea"
        )
    );
    Ok(())
}

#[test]
fn rejects_payloads_that_cannot_fit_in_one_log_file() {
    assert!(encode(vec![0; usize::from(u16::MAX)], "event").is_err());
    assert!(encode(Vec::new(), &"a".repeat(MAX_FRAME)).is_err());
}
