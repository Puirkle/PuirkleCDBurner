//! USB flash drives: find them, read their space and format, eject them.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use windows::core::HSTRING;
use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};

const DRIVE_REMOVABLE: u32 = 2;

#[derive(Clone, PartialEq, Debug)]
pub struct UsbDrive {
    /// "E:"
    pub letter: String,
    pub label: String,
    /// FAT32, exFAT, NTFS…
    pub fs: String,
    pub free: u64,
    pub total: u64,
}

impl UsbDrive {
    pub fn root(&self) -> PathBuf {
        PathBuf::from(format!("{}\\", self.letter))
    }

    /// Most car stereos read only FAT32; some newer ones also read exFAT.
    pub fn car_safe(&self) -> bool {
        self.fs.eq_ignore_ascii_case("FAT32") || self.fs.eq_ignore_ascii_case("FAT")
    }
}

/// Removable drives with media in them. Fixed disks are never listed, so the app
/// can't write to the PC's own drives by mistake.
pub fn list() -> Vec<UsbDrive> {
    let mut out = Vec::new();
    let mask = unsafe { GetLogicalDrives() };
    for i in 0..26u8 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = format!("{}:", (b'A' + i) as char);
        let root = HSTRING::from(format!("{letter}\\"));
        if unsafe { GetDriveTypeW(&root) } != DRIVE_REMOVABLE {
            continue;
        }
        let mut label = [0u16; 261];
        let mut fs = [0u16; 261];
        if unsafe { GetVolumeInformationW(&root, Some(&mut label), None, None, None, Some(&mut fs)) }.is_err() {
            continue; // card reader slot without a card
        }
        let (mut free, mut total) = (0u64, 0u64);
        if unsafe { GetDiskFreeSpaceExW(&root, Some(&mut free), Some(&mut total), None) }.is_err() {
            continue;
        }
        let s = |b: &[u16]| String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]);
        out.push(UsbDrive { letter, label: s(&label), fs: s(&fs), free, total });
    }
    out
}

/// Ask Windows to eject the drive ("Safely remove"). Returns true when it's gone.
pub fn eject(letter: &str) -> bool {
    let ps = format!("(New-Object -ComObject Shell.Application).Namespace(17).ParseName('{letter}').InvokeVerb('Eject')");
    let _ = std::process::Command::new("powershell")
        .creation_flags(0x0800_0000)
        .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
        .output();
    for _ in 0..20 {
        if !list().iter().any(|d| d.letter == letter) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    false
}
