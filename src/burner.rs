//! Burning with IMAPI2, the CD/DVD engine built into Windows.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use windows::core::{BSTR, HSTRING};
use windows::Win32::Foundation::{VARIANT_BOOL, VARIANT_FALSE, VARIANT_TRUE};
use windows::Win32::Storage::Imapi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Ole::{SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound};
use windows::Win32::System::Variant::{VariantClear, VariantToStringAlloc, VARIANT};
use windows::Win32::UI::Shell::SHCreateStreamOnFileEx;

/// A full 80-minute CD-R, in 1/75-second sectors.
pub const CD_SECTORS: u64 = 80 * 60 * 75;
/// IMAPI puts a 2-second gap before each track.
pub const GAP_SECTORS: u64 = 150;
/// Burn speed for car-friendly discs: 16x CD (75 sectors/s = 1x). Slower burns
/// read more reliably in car players. Drives that can't do it pick the closest.
const CD_SPEED: i32 = 16 * 75;
/// DVD 4x (1x DVD = 675 sectors/s).
const DVD_SPEED: i32 = 4 * 675;
const CLIENT: &str = "PuirkleCDBurner";

/// Only one thing talks to the drive at a time: the disc watcher must never
/// poke the drive while a burn is running.
static DRIVE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone)]
pub struct Drive {
    pub id: String,
    pub name: String,
}

struct ComGuard;
impl ComGuard {
    /// Burns run in the multithreaded apartment: IMAPI2 does its work on its own
    /// threads, and an STA thread without a message loop can make it fail.
    fn mta() -> Self {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        ComGuard
    }
}
impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

/// Turn a COM error into "Step: message (0xCODE)" plus a hint for common causes.
fn at(step: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| {
        let code = e.code().0 as u32;
        let msg = e.message().trim().to_string();
        let msg = if msg.is_empty() { "unknown error".to_string() } else { msg };
        let hint = match code {
            0x8000_4005 => "\n\nTips: try a different brand of blank CD-R, close other burning or media apps, \
                            and unplug/replug a USB burner. Then press 🔍 Check burner.",
            0x8007_0005 => "\n\nAnother program has the drive. Close Windows Media Player, File Explorer burn windows and other burning apps.",
            0xC0AA_0202 | 0xC0AA_0203 => "\n\nPut a blank CD-R in the drive and try again.",
            _ => "",
        };
        let text = format!("{step}: {msg} (0x{code:08X}){hint}");
        log(&format!("ERROR {text}"));
        text
    }
}

/// Append a line to %LOCALAPPDATA%\PuirkleCDBurner\burn-log.txt.
pub fn log(line: &str) {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log_path()) {
        let _ = writeln!(f, "{:04}-{:02}-{:02} {:02}:{:02}:{:02}  {line}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    }
}

pub fn log_path() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    let dir = PathBuf::from(base).join("PuirkleCDBurner");
    let _ = std::fs::create_dir_all(&dir);
    dir.join("burn-log.txt")
}

/// List CD/DVD writers. Runs on its own thread so COM setup can't clash with the UI.
pub fn list_drives() -> Result<Vec<Drive>, String> {
    std::thread::spawn(|| unsafe {
        let _com = ComGuard::mta();
        let master: IDiscMaster2 = CoCreateInstance(&MsftDiscMaster2, None, CLSCTX_ALL).map_err(at("Looking for burners"))?;
        let mut drives = Vec::new();
        for i in 0..master.Count().map_err(at("Looking for burners"))? {
            let id = master.get_Item(i).map_err(at("Looking for burners"))?;
            let Ok(rec) = open_recorder(&id.to_string()) else { continue };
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
    let rec: IDiscRecorder2 = CoCreateInstance(&MsftDiscRecorder2, None, CLSCTX_ALL).map_err(at("Opening the burner"))?;
    rec.InitializeDiscRecorder(&BSTR::from(id)).map_err(at("Opening the burner"))?;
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

fn media_kind(t: IMAPI_MEDIA_PHYSICAL_TYPE) -> (&'static str, bool) {
    match t {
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
    }
}

unsafe fn disc_info_locked(drive_id: &str) -> Result<Option<Disc>, String> {
    let rec = open_recorder(drive_id)?;
    let data: IDiscFormat2Data = CoCreateInstance(&MsftDiscFormat2Data, None, CLSCTX_ALL).map_err(at("Reading the disc"))?;
    if data.IsCurrentMediaSupported(&rec).map_err(at("Reading the disc"))? != VARIANT_TRUE {
        return Ok(None);
    }
    data.SetRecorder(&rec).map_err(at("Reading the disc"))?;
    let (kind, is_cd) = media_kind(data.CurrentPhysicalMediaType().map_err(at("Reading the disc"))?);
    let blank = data.MediaHeuristicallyBlank().map(|b| b == VARIANT_TRUE).unwrap_or(false);
    let sectors = data.TotalSectorsOnMedia().map_err(at("Reading the disc"))?.max(0) as u64;
    Ok(Some(Disc { kind, is_cd, blank, sectors }))
}

/// Keep watching the disc in `drive` (polls every few seconds, never during a burn).
pub fn watch_disc(drive: std::sync::Arc<Mutex<Option<String>>>, mut on_change: impl FnMut(Option<Disc>)) {
    let _com = ComGuard::mta();
    let mut last: Option<Option<Disc>> = None;
    loop {
        // try_lock: if a burn holds the drive, skip this round instead of waiting.
        if let Ok(_g) = DRIVE_LOCK.try_lock() {
            let id = drive.lock().unwrap().clone();
            let now = id.and_then(|id| unsafe { disc_info_locked(&id) }.ok().flatten());
            if last.as_ref() != Some(&now) {
                on_change(now.clone());
                last = Some(now);
            }
        }
        std::thread::sleep(std::time::Duration::from_secs(3));
    }
}

/// A safe check of the burner that writes nothing: drive, disc, exclusive access.
pub fn diagnose(drive_id: &str) -> String {
    let _lock = DRIVE_LOCK.lock().unwrap();
    let _com = ComGuard::mta();
    let mut out = Vec::new();
    let mut line = |s: String| {
        log(&format!("CHECK {s}"));
        out.push(s);
    };
    unsafe {
        let rec = match open_recorder(drive_id) {
            Ok(r) => r,
            Err(e) => {
                line(format!("✖ {e}"));
                return out.join("\n");
            }
        };
        let get = |r: windows::core::Result<BSTR>| r.map(|s| s.to_string().trim().to_string()).unwrap_or_default();
        line(format!(
            "✔ Burner: {} {} (firmware {}) {}",
            get(rec.VendorId()),
            get(rec.ProductId()),
            get(rec.ProductRevision()),
            drive_letter(&rec).unwrap_or_default()
        ));
        match rec.AcquireExclusiveAccess(VARIANT_FALSE, &BSTR::from(CLIENT)) {
            Ok(()) => {
                let _ = rec.ReleaseExclusiveAccess();
                line("✔ No other program is using the drive".into());
            }
            Err(e) => line(format!("✖ {}", at("Another program is using the drive")(e))),
        }
        match disc_info_locked(drive_id) {
            Ok(Some(d)) => line(format!(
                "{} Disc: {} {}, {} / {:.0} MB",
                if d.blank { "✔" } else { "⚠" },
                d.kind,
                if d.blank { "blank" } else { "NOT blank (needs a new disc)" },
                fmt_sectors(d.sectors),
                d.data_bytes() as f64 / 1048576.0
            )),
            Ok(None) => line("✖ No writable disc in the drive (insert a blank CD-R)".into()),
            Err(e) => line(format!("✖ {e}")),
        }
        if unfinished(&rec) {
            line(format!("⚠ {UNFINISHED}"));
        }
        if let Ok(tao) = CoCreateInstance::<_, IDiscFormat2TrackAtOnce>(&MsftDiscFormat2TrackAtOnce, None, CLSCTX_ALL) {
            match tao.IsCurrentMediaSupported(&rec) {
                Ok(v) if v == VARIANT_TRUE => line("✔ Audio CD burning is supported with this disc".into()),
                Ok(_) => line("⚠ This disc can't be used for an Audio CD (needs a blank CD-R)".into()),
                Err(e) => line(format!("✖ {}", at("Checking Audio CD support")(e))),
            }
        }
    }
    line(format!("Log file: {}", log_path().display()));
    out.join("\n")
}

/// Burn raw 44.1 kHz PCM files (sector-padded) as an Audio CD, one track each.
/// `on_track(n)` is called as track n (1-based) starts.
pub fn burn_audio(drive_id: &str, tracks: &[PathBuf], eject: bool, mut on_track: impl FnMut(usize)) -> Result<(), String> {
    let _lock = DRIVE_LOCK.lock().unwrap();
    let _com = ComGuard::mta();
    log(&format!("Audio CD burn: {} tracks on {drive_id}", tracks.len()));
    unsafe {
        let rec = open_recorder(drive_id)?;
        let tao: IDiscFormat2TrackAtOnce = CoCreateInstance(&MsftDiscFormat2TrackAtOnce, None, CLSCTX_ALL).map_err(at("Starting the Audio CD burner"))?;
        if tao.IsCurrentMediaSupported(&rec).map_err(at("Checking the disc"))? != VARIANT_TRUE {
            return Err("No blank CD-R found in the drive.\n\nAudio CDs need a blank CD-R (not a DVD or a used disc).".into());
        }
        tao.SetRecorder(&rec).map_err(at("Selecting the burner"))?;
        tao.SetClientName(&BSTR::from(CLIENT)).map_err(at("Selecting the burner"))?;
        // Close the disc so every CD player (car stereos too) can read it.
        let _ = tao.SetDoNotFinalizeMedia(VARIANT_FALSE);

        // Preparing can fail right after a disc is inserted while the drive spins up; retry once.
        if let Err(e) = tao.PrepareMedia() {
            log(&format!("PrepareMedia failed once (0x{:08X}), retrying", e.code().0 as u32));
            std::thread::sleep(std::time::Duration::from_secs(3));
            tao.PrepareMedia().map_err(at("Preparing the disc"))?;
        }
        if let Err(e) = tao.SetWriteSpeed(CD_SPEED, VARIANT_FALSE) {
            log(&format!("SetWriteSpeed ignored (0x{:08X})", e.code().0 as u32));
        }

        let result = (|| {
            let free = tao.FreeSectorsOnMedia().map_err(at("Checking free space"))? as u64;
            let need: u64 = tracks.iter().map(|t| std::fs::metadata(t).map(|m| m.len() / 2352).unwrap_or(0) + GAP_SECTORS).sum();
            log(&format!("Need {need} sectors, disc has {free}"));
            if need > free {
                return Err(format!("These songs are {} long but the disc only fits {}. Remove some songs.", fmt_sectors(need), fmt_sectors(free)));
            }
            for (i, t) in tracks.iter().enumerate() {
                on_track(i + 1);
                let stream = SHCreateStreamOnFileEx(&HSTRING::from(t.as_os_str()), (STGM_READ | STGM_SHARE_DENY_WRITE).0, 0, false, None)
                    .map_err(at("Opening a song for burning"))?;
                tao.AddAudioTrack(&stream).map_err(|e| at("Writing a track")(e).replacen("Writing a track", &format!("Writing track {}", i + 1), 1))?;
                log(&format!("Track {} written", i + 1));
            }
            Ok(())
        })();
        // Always finish the session, even on error, so the drive is released.
        let release = tao.ReleaseMedia().map_err(at("Finishing the disc"));
        result?;
        if let Err(e) = release {
            // Some drives write every track but refuse IMAPI's closing step.
            // Close the session ourselves so the disc gets its table of contents.
            drop(tao);
            log("ReleaseMedia failed; closing the session directly");
            if let Err(e2) = close_session(&rec) {
                return Err(format!("{e}\n\nClosing it directly also failed: {e2}"));
            }
        }
        log("Audio CD done");
        if eject {
            let _ = rec.EjectMedia();
        }
        Ok(())
    }
}

pub const UNFINISHED: &str = "This CD has songs on it but was never finished, so players can't read it. Press Finish disc.";

/// True when the disc's last session is open: tracks written, no table of contents yet.
unsafe fn unfinished(rec: &IDiscRecorder2) -> bool {
    use windows::core::Interface;
    let Ok(ex) = rec.cast::<IDiscRecorder2Ex>() else { return false };
    let (mut p, mut n) = (std::ptr::null_mut(), 0u32);
    if ex.GetDiscInformation(&mut p, &mut n).is_err() || p.is_null() {
        return false;
    }
    let info = std::slice::from_raw_parts(p, n as usize).to_vec();
    CoTaskMemFree(Some(p as *const _));
    // Disc Information byte 2: bits 0-1 disc status, bits 2-3 last session state.
    // Disc incomplete (1) with an incomplete or damaged last session (1/2), and at least one track.
    let Some(&b) = info.get(2) else { return false };
    let first_track_last_session = info.get(5).copied().unwrap_or(0);
    let last_track_last_session = info.get(6).copied().unwrap_or(0);
    b & 3 == 1 && matches!((b >> 2) & 3, 1 | 2) && last_track_last_session >= first_track_last_session && last_track_last_session > 0 && n > 6
}

/// CLOSE TRACK/SESSION straight to the drive: writes the lead-in and lead-out.
unsafe fn close_session(rec: &IDiscRecorder2) -> Result<(), String> {
    use windows::core::Interface;
    let ex: IDiscRecorder2Ex = rec.cast().map_err(at("Closing the disc"))?;
    let have_access = rec.AcquireExclusiveAccess(VARIANT_TRUE, &BSTR::from(CLIENT)).is_ok();
    let mut sense = [0u8; 18];
    no_next_session(&ex);
    // SYNCHRONIZE CACHE first, so everything the drive still holds is on the disc.
    let _ = ex.SendCommandNoData(&[0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0], &mut sense, 300);
    // Close function 010b: close the session (finalizes a CD-R that isn't multisession).
    let r = ex.SendCommandNoData(&[0x5B, 0, 0x02, 0, 0, 0, 0, 0, 0, 0], &mut sense, 900);
    if have_access {
        let _ = rec.ReleaseExclusiveAccess();
    }
    match r {
        Ok(()) => {
            log("Session closed directly");
            Ok(())
        }
        Err(e) => {
            log(&format!("Close session sense: {:02X?}", sense));
            Err(at("Closing the disc")(e))
        }
    }
}

/// Set the drive's write parameters to "no next session", so closing the session
/// finalizes the disc for good. Car players often can't read a disc left open
/// for more sessions.
unsafe fn no_next_session(ex: &IDiscRecorder2Ex) {
    let mut sense = [0u8; 18];
    let mut buf = [0u8; 255];
    let mut got = 0u32;
    // MODE SENSE(10), page 05h (Write Parameters).
    if ex.SendCommandGetDataFromDevice(&[0x5A, 0, 0x05, 0, 0, 0, 0, 0, 255, 0], &mut sense, 30, &mut buf, &mut got).is_err() {
        log("Write parameters: can't read");
        return;
    }
    let block_desc = u16::from_be_bytes([buf[6], buf[7]]) as usize;
    let p = 8 + block_desc;
    if (got as usize) < p + 4 || buf[p] & 0x3F != 0x05 {
        log("Write parameters: unexpected reply");
        return;
    }
    let page_len = buf[p + 1] as usize + 2;
    if buf[p + 3] >> 6 == 0 {
        return; // already "no next session"
    }
    buf[p + 3] &= 0x3F;
    buf[p] &= 0x3F; // clear PS bit
    buf[0] = 0; // mode data length is reserved for MODE SELECT
    buf[1] = 0;
    let len = (p + page_len).min(got as usize);
    let cdb = [0x55, 0x10, 0, 0, 0, 0, 0, (len >> 8) as u8, len as u8, 0];
    match ex.SendCommandSendDataToDevice(&cdb, &mut sense, 30, &buf[..len]) {
        Ok(()) => log("Write parameters: set to close the disc for good"),
        Err(e) => log(&format!("Write parameters: can't set (0x{:08X})", e.code().0 as u32)),
    }
}

/// Read what is really on a disc: whether it is finished, and its tracks.
pub fn check_cd(drive_id: &str) -> String {
    let _lock = DRIVE_LOCK.lock().unwrap();
    let _com = ComGuard::mta();
    let mut out: Vec<String> = Vec::new();
    unsafe {
        let rec = match open_recorder(drive_id) {
            Ok(r) => r,
            Err(e) => return format!("✖ {e}"),
        };
        use windows::core::Interface;
        let Ok(ex) = rec.cast::<IDiscRecorder2Ex>() else { return "✖ This burner can't be asked about the disc".into() };
        let (mut p, mut n) = (std::ptr::null_mut(), 0u32);
        if ex.GetDiscInformation(&mut p, &mut n).is_err() || p.is_null() {
            return "✖ No disc in the drive (or the drive can't read it)".into();
        }
        let info = std::slice::from_raw_parts(p, n as usize).to_vec();
        CoTaskMemFree(Some(p as *const _));
        let status = info.get(2).copied().unwrap_or(0);
        let finished = status & 3 == 2;
        match (status & 3, (status >> 2) & 3) {
            (0, _) => {
                out.push("⚠ The disc is blank: nothing was burned on it.".into());
                return out.join("\n");
            }
            (2, _) => out.push("✔ Disc is finished (closed). Every CD player can read it.".into()),
            (1, 1) | (1, 2) => out.push(format!("✖ {UNFINISHED}")),
            _ => out.push("⚠ Disc is closed but still open for more sessions. Older car players may not read it. Burn a new disc with this version.".into()),
        }

        // READ TOC, format 0: one 8-byte entry per track, then the lead-out (AAh).
        let mut sense = [0u8; 18];
        let mut toc = vec![0u8; 804];
        let mut got = 0u32;
        let cdb = [0x43, 0, 0, 0, 0, 0, 1, 0x03, 0x24, 0];
        if let Err(e) = ex.SendCommandGetDataFromDevice(&cdb, &mut sense, 30, &mut toc, &mut got) {
            out.push(format!("✖ Can't read the track list (0x{:08X}). The disc may be unfinished or unreadable.", e.code().0 as u32));
            return out.join("\n");
        }
        let entries: Vec<(u8, bool, u32)> = toc[4..(got as usize).min(804)]
            .chunks_exact(8)
            .map(|d| (d[2], d[1] & 0x04 == 0, u32::from_be_bytes([d[4], d[5], d[6], d[7]])))
            .collect();
        let tracks: Vec<_> = entries.iter().filter(|e| e.0 != 0xAA).collect();
        let audio = tracks.iter().filter(|t| t.1).count();
        let data = tracks.len() - audio;
        let lead_out = entries.iter().find(|e| e.0 == 0xAA).map(|e| e.2).unwrap_or(0);
        let total = lead_out.saturating_sub(tracks.first().map(|t| t.2).unwrap_or(0)) as u64;
        if audio > 0 && data == 0 {
            out.push(format!("✔ Audio CD: {audio} songs, {} long", fmt_sectors(total)));
        } else if data > 0 && audio == 0 {
            out.push("✔ Data disc (MP3 disc): plays only in car stereos that support MP3".into());
        } else if tracks.is_empty() {
            out.push("✖ No tracks found on the disc".into());
        } else {
            out.push(format!("⚠ Mixed disc: {audio} audio + {data} data tracks"));
        }
        if audio > 0 {
            let mut lens = Vec::new();
            for (i, t) in tracks.iter().enumerate() {
                let end = tracks.get(i + 1).map(|n| n.2).unwrap_or(lead_out);
                lens.push(format!("{}. {}", t.0, fmt_sectors(end.saturating_sub(t.2) as u64)));
            }
            for row in lens.chunks(5) {
                out.push(format!("   {}", row.join("   ")));
            }
        }
        if finished && audio > 0 {
            out.push("If the car still won't play it: car players are picky about blank discs. Try another CD-R brand \
                      (Verbatim, TDK or Maxell), keep the disc clean, and check the car plays a store-bought CD."
                .into());
        }
        log(&format!("CD check: {}", out.join(" | ")));
    }
    out.join("\n")
}

/// Finish a CD whose songs were written but whose burn stopped before the end.
pub fn finish_disc(drive_id: &str, eject: bool) -> String {
    let _lock = DRIVE_LOCK.lock().unwrap();
    let _com = ComGuard::mta();
    log(&format!("Finish disc on {drive_id}"));
    unsafe {
        let rec = match open_recorder(drive_id) {
            Ok(r) => r,
            Err(e) => return format!("✖ {e}"),
        };
        if !unfinished(&rec) {
            return "✔ This disc doesn't need finishing.".into();
        }
        match close_session(&rec) {
            Ok(()) => {
                if eject {
                    let _ = rec.EjectMedia();
                }
                "✔ Disc finished. Try it in a CD player.".into()
            }
            Err(e) => format!("✖ {e}"),
        }
    }
}

/// Burn every file in `folder` as a data disc (MP3 CD).
pub fn burn_data(drive_id: &str, folder: &Path, label: &str, eject: bool) -> Result<(), String> {
    let _lock = DRIVE_LOCK.lock().unwrap();
    let _com = ComGuard::mta();
    log(&format!("MP3 disc burn from {} on {drive_id}", folder.display()));
    unsafe {
        let rec = open_recorder(drive_id)?;
        let data: IDiscFormat2Data = CoCreateInstance(&MsftDiscFormat2Data, None, CLSCTX_ALL).map_err(at("Starting the data burner"))?;
        if data.IsCurrentMediaSupported(&rec).map_err(at("Checking the disc"))? != VARIANT_TRUE {
            return Err("No writable disc found in the drive.\n\nPut in a blank CD-R and try again.".into());
        }
        data.SetRecorder(&rec).map_err(at("Selecting the burner"))?;
        data.SetClientName(&BSTR::from(CLIENT)).map_err(at("Selecting the burner"))?;
        if data.MediaHeuristicallyBlank().map_err(at("Checking the disc"))? != VARIANT_TRUE {
            return Err("The disc in the drive is not blank. Insert a blank CD-R.".into());
        }
        // Closed disc = readable by car stereos.
        data.SetForceMediaToBeClosed(VARIANT_BOOL::from(true)).map_err(at("Setting up the disc"))?;
        let (_, is_cd) = media_kind(data.CurrentPhysicalMediaType().unwrap_or(IMAPI_MEDIA_TYPE_UNKNOWN));
        if let Err(e) = data.SetWriteSpeed(if is_cd { CD_SPEED } else { DVD_SPEED }, VARIANT_FALSE) {
            log(&format!("SetWriteSpeed ignored (0x{:08X})", e.code().0 as u32));
        }

        let fsi: IFileSystemImage = CoCreateInstance(&MsftFileSystemImage, None, CLSCTX_ALL).map_err(at("Building the disc layout"))?;
        fsi.ChooseImageDefaults(&rec).map_err(at("Building the disc layout"))?;
        fsi.SetFileSystemsToCreate(FsiFileSystems(FsiFileSystemISO9660.0 | FsiFileSystemJoliet.0)).map_err(at("Building the disc layout"))?;
        fsi.SetVolumeName(&BSTR::from(label)).map_err(at("Building the disc layout"))?;
        fsi.Root()
            .map_err(at("Building the disc layout"))?
            .AddTree(&BSTR::from(folder.to_string_lossy().as_ref()), VARIANT_BOOL::from(false))
            .map_err(|e| format!("{}\n\nThe songs probably don't fit on this disc. Remove some.", at("Adding songs to the disc")(e)))?;
        let image = fsi.CreateResultImage().map_err(at("Building the disc image"))?;
        let stream = image.ImageStream().map_err(at("Building the disc image"))?;
        data.Write(&stream).map_err(at("Writing the disc"))?;
        log("MP3 disc done");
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
