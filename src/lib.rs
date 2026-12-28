//! Arisuviewer: shows a capture card's picture and sound on this PC.

pub mod app;
pub mod audio;
pub mod camera;
pub mod devices;
pub mod effects;
pub mod gpu;
pub mod layout;
pub mod layout_menu;
pub mod library;
pub mod modes;
pub mod mouse;
pub mod spout;
pub mod stickers;
pub mod sync_buffer;
pub mod update;
pub mod video;

/// Also the name of the folder Windows keeps the settings in.
pub const NAME: &str = "Arisuviewer";
