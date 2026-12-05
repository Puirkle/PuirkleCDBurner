//! Burning with IMAPI2, the CD/DVD engine built into Windows.

use std::path::Path;
use windows::core::{BSTR, HSTRING};
use windows::Win32::System::Variant::{VariantClear, VariantToStringAlloc, VARIANT};
use windows::Win32::Foundation::{VARIANT_BOOL, VARIANT_TRUE};
use windows::Win32::Storage::Imapi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Ole::{SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound};
use windows::Win32::UI::Shell::SHCreateStreamOnFileEx;

/// A full 80-minute CD-R, in 1/75-second sectors.
pub const CD_SECTORS: u64 = 80 * 60 * 75;
/// IMAPI puts a 2-second gap before each track.
pub const GAP_SECTORS: u64 = 150;

#[derive(Clone)]
pub struct Drive {
    pub id: String,
    pub name: String,
}

struct ComGuard;
impl ComGuard {
    fn new() -> Self {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        ComGuard
    }
}
impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

fn err(e: windows::core::Error) -> String {
    let msg = e.message().trim().to_string();
    if msg.is_empty() { format!("Burner error 0x{:08X}", e.code().0) } else { msg }
}

/// List CD/DVD writers. Runs on its own thread so COM setup can't clash with the UI.
pub fn list_drives() -> Result<Vec<Drive>, String> {
    std::thread::spawn(|| unsafe {
        let _com = ComGuard::new();
        let master: IDiscMaster2 = CoCreateInstance(&MsftDiscMaster2, None, CLSCTX_ALL).map_err(err)?;
        let mut drives = Vec::new();
        for i in 0..master.Count().map_err(err)? {
            let id = master.get_Item(i).map_err(err)?;
            let rec = open_recorder(&id.to_string())?;
            let letter = drive_letter(&rec).unwrap_or_default();
            let vendor = rec.VendorId().map(|s| s.to_string()).unwrap_or_default();
            let product = rec.ProductId().map(|s| s.to_string()).unwrap_or_default();
            drives.push(Drive {
                id: id.to_string(),
                name: format!("{letter} {} {}", vendor.trim(), product.trim()).trim().to_string(),
            });
        }
        Ok(drives)
    })
    .join()
    .unwrap_or_else(|_| Err("Drive scan crashed".into()))
}

unsafe fn open_recorder(id: &str) -> Result<IDiscRecorder2, String> {
    let rec: IDiscRecorder2 = CoCreateInstance(&MsftDiscRecorder2, None, CLSCTX_ALL).map_err(err)?;
    rec.InitializeDiscRecorder(&BSTR::from(id)).map_err(err)?;
    Ok(rec)
}

unsafe fn drive_letter(rec: &IDiscRecorder2) -> Option<String> {
    let arr = rec.VolumePathNames().ok()?;
    if arr.is_null() {
        return None;
    }
    let lo = SafeArrayGetLBound(arr, 1).ok()?;
    let hi = SafeArrayGetUBound(arr, 1).ok()?;
    if hi < lo {
        return None;
    }
    let mut v = VARIANT::default();
    SafeArrayGetElement(arr, &lo, &mut v as *mut _ as *mut _).ok()?;
    let text = VariantToStringAlloc(&v);
    let _ = VariantClear(&mut v);
    let p = text.ok()?;
    let s = p.to_string().ok()?;
    CoTaskMemFree(Some(p.0 as *const _));
    Some(format!("({})", s.trim_end_matches('\\')))
}

/// What's in the drive right now.
#[derive(Clone, PartialEq)]
pub struct Disc {
    pub kind: &'static str,
    pub is_cd: bool,
    pub blank: bool,
    /// Capacity in 2048-byte data sectors (an audio CD uses the same count in 1/75 s).
    pub sectors: u64,
}

impl Disc {
    pub fn data_bytes(&self) -> u64 {
        self.sectors * 2048
    }
}

/// Look at the disc in the drive. `Ok(None)` = drive is empty or the disc can't be written.
pub fn disc_info(drive_id: &str) -> Result<Option<Disc>, String> {
    unsafe {
        let rec = open_recorder(drive_id)?;
        let data: IDiscFormat2Data = CoCreateInstance(&MsftDiscFormat2Data, None, CLSCTX_ALL).map_err(err)?;
        if data.IsCurrentMediaSupported(&rec).map_err(err)? != VARIANT_TRUE {
            return Ok(None);
        }
        data.SetRecorder(&rec).map_err(err)?;
        let t = data.CurrentPhysicalMediaType().map_err(err)?;
        let (kind, is_cd) = match t {
            IMAPI_MEDIA_TYPE_CDR => ("CD-R", true),
            IMAPI_MEDIA_TYPE_CDRW => ("CD-RW", true),
            IMAPI_MEDIA_TYPE_DVDPLUSR => ("DVD+R", false),
            IMAPI_MEDIA_TYPE_DVDPLUSRW => ("DVD+RW", false),
            IMAPI_MEDIA_TYPE_DVDDASHR => ("DVD-R", false),
            IMAPI_MEDIA_TYPE_DVDDASHRW => ("DVD-RW", false),
            IMAPI_MEDIA_TYPE_DVDPLUSR_DUALLAYER | IMAPI_MEDIA_TYPE_DVDDASHR_DUALLAYER | IMAPI_MEDIA_TYPE_DVDPLUSRW_DUALLAYER => ("DVD DL", false),
            IMAPI_MEDIA_TYPE_DVDRAM => ("DVD-RAM", false),
            IMAPI_MEDIA_TYPE_BDR | IMAPI_MEDIA_TYPE_BDRE => ("Blu-ray", false),
            _ => ("disc", false),
        };
        let blank = data.MediaHeuristicallyBlank().map(|b| b == VARIANT_TRUE).unwrap_or(false);
        let sectors = data.TotalSectorsOnMedia().map_err(err)?.max(0) as u64;
        Ok(Some(Disc { kind, is_cd, blank, sectors }))
    }
}

/// Keep `slot` up to date with the disc in `drive` (polls every few seconds).
pub fn watch_disc(
    drive: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    paused: std::sync::Arc<std::sync::atomic::AtomicBool>,
    mut on_change: impl FnMut(Option<Disc>),
) {
    let _com = ComGuard::new();
    let mut last: Option<Option<Disc>> = None;
    loop {
        if !paused.load(std::sync::atomic::Ordering::Relaxed) {
            let id = drive.lock().unwrap().clone();
            let now = id.and_then(|id| disc_info(&id).ok().flatten());
            if last.as_ref() != Some(&now) {
                on_change(now.clone());
                last = Some(now);
            }
        }
        std::thread::sleep(std::time::Duration::from_secs(3));
    }
}

fn no_disc_hint(e: String) -> String {
    format!("{e}\n\nPut a blank CD-R in the drive and try again.")
}

/// Burn raw 44.1 kHz PCM files (sector-padded) as an Audio CD, one track each.
/// `on_track(n)` is called as track n (1-based) starts.
pub fn burn_audio(drive_id: &str, tracks: &[std::path::PathBuf], eject: bool, mut on_track: impl FnMut(usize)) -> Result<(), String> {
    unsafe {
        let _com = ComGuard::new();
        let rec = open_recorder(drive_id)?;
        let tao: IDiscFormat2TrackAtOnce = CoCreateInstance(&MsftDiscFormat2TrackAtOnce, None, CLSCTX_ALL).map_err(err)?;
        if tao.IsCurrentMediaSupported(&rec).map_err(err)? != VARIANT_TRUE {
            return Err("No blank CD-R found in the drive.\n\nAudio CDs need a blank CD-R (not a DVD or a used disc).".into());
        }
        tao.SetRecorder(&rec).map_err(err)?;
        tao.SetClientName(&BSTR::from("PuirkleCDBurner")).map_err(err)?;
        tao.PrepareMedia().map_err(|e| no_disc_hint(err(e)))?;

        let result = (|| {
            let free = tao.FreeSectorsOnMedia().map_err(err)? as u64;
            let mut need = 0u64;
            for t in tracks {
                need += std::fs::metadata(t).map(|m| m.len() / 2352).unwrap_or(0) + GAP_SECTORS;
            }
            if need > free {
                return Err(format!(
                    "These songs are {} long but the disc only fits {}. Remove some songs.",
                    fmt_sectors(need),
                    fmt_sectors(free)
                ));
            }
            for (i, t) in tracks.iter().enumerate() {
                on_track(i + 1);
                let stream = SHCreateStreamOnFileEx(&HSTRING::from(t.as_os_str()), (STGM_READ | STGM_SHARE_DENY_WRITE).0, 0, false, None)
                    .map_err(err)?;
                tao.AddAudioTrack(&stream).map_err(err)?;
            }
            Ok(())
        })();
        // Always finish the session, even on error, so the drive is released.
        let release = tao.ReleaseMedia().map_err(err);
        result?;
        release?;
        if eject {
            let _ = rec.EjectMedia();
        }
        Ok(())
    }
}

/// Burn every file in `folder` as a data disc (MP3 CD).
pub fn burn_data(drive_id: &str, folder: &Path, label: &str, eject: bool) -> Result<(), String> {
    unsafe {
        let _com = ComGuard::new();
        let rec = open_recorder(drive_id)?;
        let data: IDiscFormat2Data = CoCreateInstance(&MsftDiscFormat2Data, None, CLSCTX_ALL).map_err(err)?;
        if data.IsCurrentMediaSupported(&rec).map_err(err)? != VARIANT_TRUE {
            return Err("No writable disc found in the drive.\n\nPut in a blank CD-R (or DVD-R) and try again.".into());
        }
        data.SetRecorder(&rec).map_err(err)?;
        data.SetClientName(&BSTR::from("PuirkleCDBurner")).map_err(err)?;
        if data.MediaHeuristicallyBlank().map_err(err)? != VARIANT_TRUE {
            return Err("The disc in the drive is not blank. Insert a blank CD-R.".into());
        }
        data.SetForceMediaToBeClosed(VARIANT_BOOL::from(true)).map_err(err)?;

        let fsi: IFileSystemImage = CoCreateInstance(&MsftFileSystemImage, None, CLSCTX_ALL).map_err(err)?;
        fsi.ChooseImageDefaults(&rec).map_err(err)?;
        fsi.SetFileSystemsToCreate(FsiFileSystems(FsiFileSystemISO9660.0 | FsiFileSystemJoliet.0)).map_err(err)?;
        fsi.SetVolumeName(&BSTR::from(label)).map_err(err)?;
        fsi.Root()
            .map_err(err)?
            .AddTree(&BSTR::from(folder.to_string_lossy().as_ref()), VARIANT_BOOL::from(false))
            .map_err(|e| format!("{}\n\nThe songs probably don't fit on this disc. Remove some.", err(e)))?;
        let image = fsi.CreateResultImage().map_err(err)?;
        let stream = image.ImageStream().map_err(err)?;
        data.Write(&stream).map_err(err)?;
        if eject {
            let _ = rec.EjectMedia();
        }
        Ok(())
    }
}

pub fn fmt_sectors(s: u64) -> String {
    let secs = s / 75;
    format!("{}:{:02}", secs / 60, secs % 60)
}
