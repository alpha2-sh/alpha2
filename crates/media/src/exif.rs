//! The orientation in a picture's Exif metadata.

/// JPEG segments put this before the TIFF structure. Writers of PNG and WebP files do too.
pub(crate) const EXIF_PREFIX: &[u8] = b"Exif\0\0";

/// The `Orientation` (1 to 8) in IFD0 of Exif metadata, as an `APP1` segment, an `eXIf` chunk or
/// an `EXIF` chunk holds it; `None` when it names none.
#[must_use]
pub fn exif_orientation(exif: &[u8]) -> Option<u16> {
    let tiff = exif.strip_prefix(EXIF_PREFIX).unwrap_or(exif);
    let big_endian = match tiff.get(..4)? {
        b"II*\0" => false,
        b"MM\0*" => true,
        _ => return None,
    };
    let u16_at = |at: usize| {
        let bytes = tiff.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if big_endian {
            u16::from_be_bytes(bytes)
        } else {
            u16::from_le_bytes(bytes)
        })
    };
    let u32_at = |at: usize| {
        let bytes = tiff.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if big_endian {
            u32::from_be_bytes(bytes)
        } else {
            u32::from_le_bytes(bytes)
        })
    };
    let ifd = usize::try_from(u32_at(4)?).ok()?;
    let entries = usize::from(u16_at(ifd)?);
    (0..entries)
        .find_map(|index| {
            let entry = ifd.checked_add(2 + index * 12)?;
            if u16_at(entry)? != 0x0112 || u32_at(entry + 4)? != 1 {
                return None;
            }
            match u16_at(entry + 2)? {
                // SHORT, the type the standard gives the tag.
                3 => u16_at(entry + 8),
                // LONG, which some writers use.
                4 => u16::try_from(u32_at(entry + 8)?).ok(),
                _ => None,
            }
        })
        .filter(|value| (1..=8).contains(value))
}

#[cfg(test)]
#[path = "exif_tests.rs"]
pub mod tests;
