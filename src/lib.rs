//! Arisuviewer: shows a capture card's picture and sound on this PC.

pub mod app;
pub mod audio;
pub mod camera;
pub mod capture;
pub mod clip_file;
pub mod clip_menu;
pub mod clip_view;
pub mod clips;
pub mod clock;
pub mod devices;
pub mod effects;
pub mod encoder;
pub mod gpu;
pub mod hotkeys;
pub mod layout;
pub mod layout_menu;
pub mod library;
pub mod microphone;
pub mod mixer;
pub mod modes;
pub mod mouse;
pub mod pc_sound;
pub mod recorder;
pub mod spout;
pub mod stickers;
pub mod sync_buffer;
pub mod theme;
pub mod track;
pub mod update;
pub mod video;

/// Also the name of the folder Windows keeps the settings in.
pub const NAME: &str = "Arisuviewer";
