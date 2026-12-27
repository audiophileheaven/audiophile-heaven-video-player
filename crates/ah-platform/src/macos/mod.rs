// SPDX-License-Identifier: MPL-2.0
//! The macOS half. What every Unix has is here ([`crate::unix`]); every part from `missing` is not written yet.

pub use crate::missing::{dirs, drives, instance, prefs, thread};
#[cfg(feature = "desktop")]
pub use crate::missing::{awake, choose, eject, media, open, theme};
pub use crate::unix::{clock, session};

pub mod files {
    //! Still missing: renaming without replacing (`renamex_np`) and a disk's room (`statfs`: `statvfs` counts blocks in
    //! 32 bits there and is wrong on large disks).
    pub use crate::missing::files::{open_for_pieces, rename_no_replace, space};
    pub use crate::unix::files::{can_write, disk_of, flush_name, real_path, rename_replacing, same_file};
}

pub mod process {
    pub use crate::missing::process::memory;
    pub use crate::unix::process::{clear_last_error, identify, is_alive, random_bytes};
}
