//! joEdit: a media studio for AI agents. The `joedit` program (joedit.rs) is the single entry point;
//! the areas are the CLI groups (picture, video, sound ...) and core/shared.rs holds the plumbing they share.
//! Layout follows who calls whom: joedit.rs → areas/*.rs (movie.rs combines the others) → core/shared.rs.

// joedit.rs is the program, and also this library's `cli` module (movie uses its quality check).
// It names everything as `joedit::...`, which works in both places thanks to this line.
extern crate self as joedit;

pub mod core {
    pub mod gpu;
    pub mod shared;
}

pub mod areas {
    pub mod film;
    pub mod fx;
    pub mod graphics;
    pub mod listen;
    pub mod look;
    pub mod movie;
    pub mod music;
    pub mod picture;
    pub mod sound;
    #[path = "3d.rs"]
    pub mod three_d;
    pub mod video;
    pub mod voice;
}

#[path = "joedit.rs"]
pub mod cli;
