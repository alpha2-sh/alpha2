//! The rules for the entries of a still request, shared by every host.

use std::path::Path;

use alpha2_host_media::partial::{TakenNames, claimed_names};

/// The most stills one request draws.
pub const MAX_STILLS: usize = 256;

/// Checks stills given as their time in ticks and their output file, `None` for a still returned
/// in memory.
///
/// # Errors
/// The refusal, for no stills or more than [`MAX_STILLS`], a negative time, an empty output, or
/// two stills to one file.
pub fn check_still_entries<'a>(
    entries: impl IntoIterator<Item = (i64, Option<&'a Path>)>,
) -> Result<(), String> {
    let entries = entries.into_iter().collect::<Vec<_>>();
    if entries.is_empty() || entries.len() > MAX_STILLS {
        return Err(format!(
            "stills has {} entries; a still request renders 1 to {MAX_STILLS}",
            entries.len()
        ));
    }
    let mut outputs = TakenNames::default();
    for (time, output) in entries {
        if time < 0 {
            return Err(format!(
                "a still's time is a timeline time from 0, not {time}"
            ));
        }
        let Some(output) = output else {
            continue;
        };
        if output.as_os_str().is_empty() {
            return Err("a still's output must not be empty".to_owned());
        }
        outputs
            .take(&claimed_names(output))
            .map_err(|shared| format!("two stills write one file: {shared}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{MAX_STILLS, check_still_entries};

    #[test]
    fn still_entries_take_one_to_the_most_stills_each_to_its_own_file() {
        let one = Path::new("one.png");
        let two = Path::new("two.png");
        assert_eq!(
            check_still_entries([(0, Some(one)), (30_000, Some(two)), (0, None)]),
            Ok(())
        );
        assert_eq!(
            check_still_entries([]),
            Err(format!(
                "stills has 0 entries; a still request renders 1 to {MAX_STILLS}"
            ))
        );
        assert!(check_still_entries((0..=MAX_STILLS).map(|_| (0, None))).is_err());
        assert_eq!(
            check_still_entries([(-1, Some(one))]),
            Err("a still's time is a timeline time from 0, not -1".to_owned())
        );
        assert_eq!(
            check_still_entries([(0, Some(Path::new("")))]),
            Err("a still's output must not be empty".to_owned())
        );
        assert_eq!(
            check_still_entries([(0, Some(one)), (1, Some(one))]),
            Err("two stills write one file: one.png and one.png".to_owned())
        );
        let partial = Path::new("one.a2partial.png");
        assert_eq!(
            check_still_entries([(0, Some(one)), (0, Some(partial))]),
            Err(
                "two stills write one file: one.png and one.a2partial.png (one.a2partial.png is a name an output uses for itself)"
                    .to_owned()
            )
        );
    }
}
