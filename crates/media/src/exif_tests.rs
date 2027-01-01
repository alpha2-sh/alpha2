use super::*;

/// A TIFF structure whose IFD0 holds one entry: `tag` of `kind` with `value`.
pub fn tiff(big_endian: bool, tag: u16, kind: u16, value: u32) -> Vec<u8> {
    let u16_bytes = |value: u16| {
        if big_endian {
            value.to_be_bytes()
        } else {
            value.to_le_bytes()
        }
    };
    let u32_bytes = |value: u32| {
        if big_endian {
            value.to_be_bytes()
        } else {
            value.to_le_bytes()
        }
    };
    let mut out = if big_endian {
        b"MM\0*".to_vec()
    } else {
        b"II*\0".to_vec()
    };
    out.extend_from_slice(&u32_bytes(8));
    out.extend_from_slice(&u16_bytes(1));
    out.extend_from_slice(&u16_bytes(tag));
    out.extend_from_slice(&u16_bytes(kind));
    out.extend_from_slice(&u32_bytes(1));
    if kind == 3 {
        out.extend_from_slice(&u16_bytes(u16::try_from(value).expect("short")));
        out.extend_from_slice(&[0, 0]);
    } else {
        out.extend_from_slice(&u32_bytes(value));
    }
    out.extend_from_slice(&u32_bytes(0));
    out
}

#[test]
fn an_exif_orientation_is_read_in_either_byte_order_and_type() {
    assert_eq!(exif_orientation(&tiff(false, 0x0112, 3, 6)), Some(6));
    assert_eq!(exif_orientation(&tiff(true, 0x0112, 3, 8)), Some(8));
    assert_eq!(exif_orientation(&tiff(true, 0x0112, 4, 3)), Some(3));
    let mut prefixed = b"Exif\0\0".to_vec();
    prefixed.extend_from_slice(&tiff(false, 0x0112, 3, 5));
    assert_eq!(exif_orientation(&prefixed), Some(5));
    assert_eq!(exif_orientation(&tiff(false, 0x0110, 3, 6)), None);
    assert_eq!(exif_orientation(&tiff(false, 0x0112, 2, 6)), None);
    assert_eq!(exif_orientation(&tiff(false, 0x0112, 3, 0)), None);
    assert_eq!(exif_orientation(&tiff(false, 0x0112, 3, 9)), None);
    let whole = tiff(false, 0x0112, 3, 6);
    for length in 0..whole.len() - 6 {
        assert_eq!(exif_orientation(&whole[..length]), None, "{length} bytes");
    }
    assert_eq!(exif_orientation(b"XX*\0\x08\0\0\0"), None);
}
