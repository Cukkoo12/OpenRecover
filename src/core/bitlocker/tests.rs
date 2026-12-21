use super::*;

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn aes_matches_fips_197() {
    let pt: [u8; 16] = hex("00112233445566778899aabbccddeeff").try_into().unwrap();
    for (key, ct) in [
        (
            (0..16).collect::<Vec<u8>>(),
            "69c4e0d86a7b0430d8cdb78070b4c55a",
        ),
        (
            (0..32).collect::<Vec<u8>>(),
            "8ea2b7ca516745bfeafc49904b496089",
        ),
    ] {
        let aes = Aes::new(&key).unwrap();
        let mut b = pt;
        aes.encrypt(&mut b);
        assert_eq!(b.to_vec(), hex(ct));
        aes.decrypt(&mut b);
        assert_eq!(b, pt);
    }
}

#[test]
fn xts_and_ccm_match_a_reference() {
    // Vectors from Python's cryptography package.
    let key: Vec<u8> = (0..32).collect();
    let plain: Vec<u8> = (0..512u32).map(|i| ((i * 7 + 3) & 0xFF) as u8).collect();
    let (k1, k2) = (Aes::new(&key[..16]).unwrap(), Aes::new(&key[16..]).unwrap());
    // Encrypt by the reference, decrypt here.
    let first = hex("0c96e3065803deb837e629b83afe1c9c0fd502f6b756de988f78391842c0df6a");
    let last = hex("100aa15973a4cf6b029319f91cb7505a");
    // Only the first 32 and last 16 bytes of the reference are kept. Each
    // block of a 512-byte unit decrypts on its own, so the ends must match.
    let mut unit = vec![0u8; 512];
    unit[..32].copy_from_slice(&first);
    unit[496..].copy_from_slice(&last);
    aes::xts_decrypt(&k1, &k2, 5, &mut unit);
    assert_eq!(&unit[..32], &plain[..32]);
    assert_eq!(&unit[496..], &plain[496..]);

    let aes = Aes::new(&key).unwrap();
    let nonce: [u8; 12] = (100..112).collect::<Vec<u8>>().try_into().unwrap();
    let ct = hex(
        "31e1aa7872a8def41ab8943b9d6c832ab3e3d7ab8ff3b90e0e9dd04fddf951964d9f0ae9acb22d7ad9fae361",
    );
    let tag: [u8; 16] = hex("2659b1668082cff9915fdbdfafd95127").try_into().unwrap();
    assert_eq!(
        aes::ccm_decrypt(&aes, &nonce, &tag, &ct),
        Some((0..44).collect())
    );
    let mut bad = tag;
    bad[0] ^= 1;
    assert_eq!(aes::ccm_decrypt(&aes, &nonce, &bad, &ct), None);
}

#[test]
fn recovery_keys_are_read() {
    let k = recovery_key("000011-000022-000033-000044-000055-000066-000077-720885").unwrap();
    assert_eq!(&k[..4], &[1, 0, 2, 0]);
    assert_eq!(&k[14..], &(720885u32 / 11).to_le_bytes()[..2]);
    assert!(recovery_key("000012-000022-000033-000044-000055-000066-000077-000088").is_none());
    assert!(recovery_key("bde-TEST").is_none());
}

#[test]
fn boot_sectors_are_told_apart() {
    let mut b = vec![0u8; 512];
    b[3..11].copy_from_slice(b"-FVE-FS-");
    assert!(is_bitlocker(&b));
    assert!(metadata_offsets(&b).is_none()); // Vista: no GUID
    b[0xA0..0xB0].copy_from_slice(&FVE_GUID);
    b[0xB0..0xB8].copy_from_slice(&0x10000u64.to_le_bytes());
    assert_eq!(metadata_offsets(&b).unwrap()[0], 0x10000);
    let mut fat = vec![0u8; 512];
    fat[3..11].copy_from_slice(b"MSWIN4.1");
    assert!(!is_bitlocker(&fat));
}

/// The dfVFS BitLocker To Go test image (test_data/bdetogo.raw), password
/// "bde-TEST", when it is in place.
#[test]
fn bitlocker_to_go_image_unlocks() {
    let Ok(path) = std::env::var("BDE_TOGO_IMG") else {
        return;
    };
    let dev: Arc<dyn BlockDevice> =
        Arc::new(crate::core::device::ImageFileDevice::open(std::path::Path::new(&path)).unwrap());
    assert!(unlock(dev.as_ref(), &Secret::Text("wrong")).is_err());
    let keys = Arc::new(unlock(dev.as_ref(), &Secret::Text("bde-TEST")).unwrap());
    let plain = BitLockerDevice::new(dev, keys);
    let boot = plain.read_at(0, 512).unwrap();
    assert_eq!(&boot[510..512], &[0x55, 0xAA]);
    assert_eq!(&boot[3..10], b"mkdosfs");
}
