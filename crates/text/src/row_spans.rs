use std::ops::Range;

use crate::coverage::Window;

pub(crate) struct RowSpans {
    windows: std::iter::Peekable<std::vec::IntoIter<Window>>,
    open: Vec<Window>,
    until: usize,
    spans: Vec<Range<usize>>,
}

impl RowSpans {
    pub(crate) fn of(mut windows: Vec<Window>) -> Self {
        windows.retain(|window| window.area() > 0);
        windows.sort_unstable_by_key(|window| window.top);
        Self {
            windows: windows.into_iter().peekable(),
            open: Vec::new(),
            until: 0,
            spans: Vec::new(),
        }
    }

    pub(crate) fn at_this_or_a_later_row(&mut self, row: usize) -> &[Range<usize>] {
        if row < self.until {
            return &self.spans;
        }
        self.open.retain(|window| window.bottom > row);
        while let Some(window) = self.windows.next_if(|window| window.top <= row) {
            if window.bottom > row {
                self.open.push(window);
            }
        }
        self.open.sort_unstable_by_key(|window| window.left);
        self.until = self
            .open
            .iter()
            .map(|window| window.bottom)
            .chain(self.windows.peek().map(|window| window.top))
            .min()
            .unwrap_or(usize::MAX);
        self.spans.clear();
        for window in &self.open {
            match self.spans.last_mut() {
                Some(last) if window.left <= last.end => last.end = last.end.max(window.right),
                _ => self.spans.push(window.left..window.right),
            }
        }
        &self.spans
    }
}

#[cfg(test)]
mod tests {
    use super::{RowSpans, Window};

    #[test]
    fn spans_hold_every_pixel_of_the_windows_and_no_other() {
        let mut random = 5_u64;
        let mut below = |limit: usize| {
            random = random
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(9);
            usize::try_from(random >> 33).unwrap() % limit
        };
        for round in 0..500 {
            let windows = (0..round % 9)
                .map(|_| {
                    let (left, top) = (below(20), below(20));
                    Window {
                        left,
                        top,
                        right: left + below(8),
                        bottom: top + below(8),
                    }
                })
                .collect::<Vec<_>>();
            let mut rows = RowSpans::of(windows.clone());
            for row in 0..30 {
                let held = rows
                    .at_this_or_a_later_row(row)
                    .iter()
                    .cloned()
                    .flatten()
                    .collect::<Vec<_>>();
                let expected = (0..30)
                    .filter(|column| {
                        windows.iter().any(|window| {
                            (window.left..window.right).contains(column)
                                && (window.top..window.bottom).contains(&row)
                        })
                    })
                    .collect::<Vec<_>>();
                assert_eq!(held, expected, "row {row} of {windows:?}");
            }
        }
    }
}
