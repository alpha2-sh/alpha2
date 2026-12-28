//! E-AC-3 packets.

/// Samples an E-AC-3 packet decodes to: 256 per audio block of its syncframes of independent
/// substream 0. The other substreams play over the same time.
#[must_use]
pub fn eac3_packet_frames(packet: &[u8]) -> Option<usize> {
    let mut blocks = 0;
    let mut rest = packet;
    while let Some((size, counted)) = eac3_syncframe(rest) {
        if size > rest.len() && blocks > 0 {
            break;
        }
        blocks += counted;
        rest = rest.get(size..).unwrap_or_default();
    }
    (blocks > 0).then_some(blocks * 256)
}

/// The size of the syncframe `bytes` start with and the audio blocks it adds to the presentation
/// (ETSI TS 102 366 annex E 1.2.2 and 1.3.1).
fn eac3_syncframe(bytes: &[u8]) -> Option<(usize, usize)> {
    let header = bytes.first_chunk::<5>()?;
    if header[..2] != [0x0b, 0x77] {
        return None;
    }
    let dependent = header[2] >> 6 == 1;
    let substream = header[2] >> 3 & 7;
    let size = (usize::from(header[2] & 7) << 8 | usize::from(header[3])) * 2 + 2;
    let blocks = if header[4] >> 6 == 3 {
        6
    } else {
        [1, 2, 3, 6][usize::from(header[4] >> 4 & 3)]
    };
    let counted = if dependent || substream != 0 {
        0
    } else {
        blocks
    };
    Some((size, counted))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_eac3_packet_lasts_as_long_as_its_independent_frames() {
        const INDEPENDENT: u8 = 0;
        const DEPENDENT: u8 = 1 << 6;
        const THREE_BLOCKS: u8 = 2 << 4;
        const SIX_BLOCKS: u8 = 3 << 4;
        let frame = |kind: u8, blocks: u8| {
            let mut frame = vec![0; 64];
            frame[..5].copy_from_slice(&[0x0b, 0x77, kind, 31, blocks]);
            frame
        };
        assert_eq!(eac3_packet_frames(&[0x0b, 0x77, 0, 0, 0x3f]), Some(1_536));
        assert_eq!(eac3_packet_frames(&[0x0b, 0x77, 0, 0, 0x0f]), Some(256));
        assert_eq!(eac3_packet_frames(&[0; 8]), None);
        let three = frame(INDEPENDENT, THREE_BLOCKS);
        let two = [three.clone(), three.clone()].concat();
        assert_eq!(eac3_packet_frames(&two), Some(1_536));
        assert_eq!(eac3_packet_frames(&two[..100]), Some(768));
        let extended = [frame(INDEPENDENT, SIX_BLOCKS), frame(DEPENDENT, SIX_BLOCKS)].concat();
        assert_eq!(eac3_packet_frames(&extended), Some(1_536));
        let second_program = [
            frame(INDEPENDENT, SIX_BLOCKS),
            frame(INDEPENDENT | 1 << 3, SIX_BLOCKS),
        ]
        .concat();
        assert_eq!(eac3_packet_frames(&second_program), Some(1_536));
    }
}
