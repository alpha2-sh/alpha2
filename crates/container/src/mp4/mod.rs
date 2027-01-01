//! MP4, MOV and M4A (ISO base media and `QuickTime` files).

mod boxes;
pub(crate) mod describe;
mod fragment;
pub(crate) mod index;
pub(crate) mod movie;
pub(crate) mod nal;
mod pictures;
mod read;
mod sound;
pub(crate) mod write;

pub use pictures::{EditedPicture, PictureEdits, picture_edits};
pub use read::Mp4Reader;
pub use sound::{SoundTrack, sound_settings_change, sound_tracks};
pub use write::{Mp4Flavor, Mp4Writer};

#[cfg(test)]
pub(crate) mod tests;
