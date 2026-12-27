// SPDX-License-Identifier: MPL-2.0
//! As Microsoft describes it for removable media: the volume to oneself, everything written, let go, out. For cards and
//! sticks; an external hard disk is "fixed" to Windows and leaves through its own "Safely Remove Hardware".

use std::fs::OpenOptions;
use std::os::windows::io::AsRawHandle;
use std::time::Duration;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::GetDriveTypeW;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{FSCTL_DISMOUNT_VOLUME, FSCTL_LOCK_VOLUME, IOCTL_STORAGE_EJECT_MEDIA, IOCTL_STORAGE_MEDIA_REMOVAL};
use windows::core::PCWSTR;

use super::{io_error, wide};
use crate::drives::Drive;
use crate::{Error, Result};

pub fn eject(d: &Drive) -> Result<()> {
    let Some(device) = &d.device else { return Err(Error::NotHere("ejecting a network place")) };
    // SAFETY: a NUL-ended text.
    if unsafe { GetDriveTypeW(PCWSTR(wide(&d.path).as_ptr())) } == super::drives::FIXED {
        return Err(Error::NotHere("ejecting an external hard disk"));
    }
    let f = OpenOptions::new().read(true).write(true).open(device)?;
    let ask = |what: u32, with: Option<&u8>| {
        let size = with.is_some() as u32;
        // SAFETY: an open device, and at most one byte given with its size.
        unsafe { DeviceIoControl(HANDLE(f.as_raw_handle()), what, with.map(|b| (b as *const u8).cast()), size, None, 0, Some(&mut 0), None) }.map_err(io_error)
    };
    // (Explorer or a virus scanner lets go of it a moment later)
    let mut left = 10;
    while let Err(e) = ask(FSCTL_LOCK_VOLUME, None) {
        if left == 0 {
            return Err(e.into());
        }
        left -= 1;
        std::thread::sleep(Duration::from_millis(500));
    }
    ask(FSCTL_DISMOUNT_VOLUME, None)?;
    // written and let go: it can be pulled. A reader that does not take the rest well is no failure
    let _ = ask(IOCTL_STORAGE_MEDIA_REMOVAL, Some(&0));
    let _ = ask(IOCTL_STORAGE_EJECT_MEDIA, None);
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::drives::{Drive, Kind, eject};

    /// Only what can't be ejected is tried: a real card is for a real PC.
    #[test]
    fn what_can_not_be_ejected() {
        let all = crate::drives::disks().unwrap();
        let c = all.into_iter().find(|d| d.path == std::path::Path::new("C:\\")).unwrap();
        assert!(eject(&Drive { device: None, ..c.clone() }).unwrap_err().is_not_here());
        assert!(eject(&c).unwrap_err().is_not_here());
        assert!(eject(&Drive { device: Some(r"\\.\ah-none".into()), path: "ah-none:\\".into(), kind: Kind::Removable, ..c }).is_err());
    }
}
