#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Placed {
    pub(crate) from: (u32, u32),
    pub(crate) to: (u32, u32),
    pub(crate) size: (u32, u32),
}

pub(crate) fn centered(picture: (u32, u32), canvas: (u32, u32)) -> Option<Placed> {
    let (from_x, to_x, width) = overlap(picture.0, canvas.0)?;
    let (from_y, to_y, height) = overlap(picture.1, canvas.1)?;
    Some(Placed {
        from: (from_x, from_y),
        to: (to_x, to_y),
        size: (width, height),
    })
}

fn overlap(picture: u32, canvas: u32) -> Option<(u32, u32, u32)> {
    let offset = (i64::from(canvas) - i64::from(picture) + 1).div_euclid(2);
    let from = u32::try_from((-offset).max(0)).ok()?;
    let to = u32::try_from(offset.max(0)).ok()?;
    let length = picture.saturating_sub(from).min(canvas.saturating_sub(to));
    (length > 0).then_some((from, to, length))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_lies_in_the_middle_and_an_odd_gap_rounds_right_and_down() {
        let placed = |picture, canvas| {
            centered((picture, 1), (canvas, 1))
                .map(|placed| (placed.from.0, placed.to.0, placed.size.0))
        };
        assert_eq!(placed(4, 10), Some((0, 3, 4)));
        assert_eq!(placed(5, 10), Some((0, 3, 5)));
        assert_eq!(placed(4, 9), Some((0, 3, 4)));
        assert_eq!(placed(10, 10), Some((0, 0, 10)));
    }

    #[test]
    fn a_picture_larger_than_the_canvas_shows_its_middle() {
        let placed = |picture, canvas| {
            centered((picture, 1), (canvas, 1))
                .map(|placed| (placed.from.0, placed.to.0, placed.size.0))
        };
        assert_eq!(placed(10, 4), Some((3, 0, 4)));
        assert_eq!(placed(9, 4), Some((2, 0, 4)));
        assert_eq!(placed(11, 10), Some((0, 0, 10)));
        assert_eq!(placed(u32::MAX, 1), Some((u32::MAX / 2, 0, 1)));
    }

    #[test]
    fn an_empty_picture_shows_nothing() {
        assert_eq!(centered((0, 4), (8, 8)), None);
        assert_eq!(centered((4, 4), (0, 8)), None);
    }
}
