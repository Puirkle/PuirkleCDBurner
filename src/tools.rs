//! Built-in yt-dlp and FFmpeg: the app sets them up itself on first launch
//! (into %LOCALAPPDATA%\PuirkleCDBurner\tools) and keeps yt-dlp up to date.
//! If yt-dlp.exe / ffmpeg.exe sit next to the app, those are used instead.

use crate::i18n::{tr, Lang};
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const YTDLP_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";
const FFMPEG_URL: &str = "https://github.com/yt-dlp/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip";

/// A command that never flashes a console window.
pub fn hidden(program: &Path) -> Command {
    let mut c = Command::new(program);
    c.creation_flags(CREATE_NO_WINDOW)
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1");
    c
}

/// Text from a tool's output. Tools should send UTF-8, but on Windows set to a
/// non-English locale (e.g. Thai, code page 874) some send the local code page
/// instead, which would wipe out Thai song titles. Decode that properly.
pub fn decode(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    use windows::Win32::Globalization::{MultiByteToWideChar, CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS};
    unsafe {
        let flags = MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0);
        let n = MultiByteToWideChar(CP_ACP, flags, bytes, None);
        if n > 0 {
            let mut wide = vec![0u16; n as usize];
            let n = MultiByteToWideChar(CP_ACP, flags, bytes, Some(&mut wide));
            if n > 0 {
                return String::from_utf16_lossy(&wide[..n as usize]);
            }
        }
    }
    String::from_utf8_lossy(bytes).into_owned()
}

pub fn tools_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("PuirkleCDBurner").join("tools")
}

fn find(file: &str) -> Option<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(d) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        dirs.push(d.clone());
        dirs.push(d.join("tools"));
    }
    dirs.push(tools_dir());
    dirs.into_iter().map(|d| d.join(file)).find(|p| p.is_file())
}

pub struct Tools {
    pub ytdlp: PathBuf,
    pub ffmpeg: PathBuf,
}

pub fn locate() -> Result<Tools, String> {
    match (find("yt-dlp.exe"), find("ffmpeg.exe")) {
        (Some(ytdlp), Some(ffmpeg)) => Ok(Tools { ytdlp, ffmpeg }),
        _ => Err("Setting up the music downloader…".into()),
    }
}

/// Make sure both tools exist, downloading what's missing. `status` gets
/// human-readable progress. Then updates yt-dlp (YouTube changes often).
pub fn setup(lang: Lang, status: &dyn Fn(String)) -> Result<(), String> {
    let dir = tools_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    if find("yt-dlp.exe").is_none() {
        let tmp = dir.join("yt-dlp.exe.part");
        fetch(YTDLP_URL, &tmp, &|p| status(tr(lang, "First-time setup: downloading yt-dlp… {p}%").replace("{p}", &p.to_string())))?;
        std::fs::rename(&tmp, dir.join("yt-dlp.exe")).map_err(|e| e.to_string())?;
    } else if let Some(y) = find("yt-dlp.exe") {
        status(tr(lang, "Checking for yt-dlp updates…").into());
        let _ = hidden(&y).arg("-U").output();
    }

    if find("ffmpeg.exe").is_none() {
        let zip_path = dir.join("ffmpeg.zip.part");
        fetch(FFMPEG_URL, &zip_path, &|p| status(tr(lang, "First-time setup: downloading FFmpeg… {p}%").replace("{p}", &p.to_string())))?;
        status(tr(lang, "First-time setup: unpacking FFmpeg…").into());
        let r = unzip_bins(&zip_path, &dir, &["ffmpeg.exe", "ffprobe.exe"]);
        let _ = std::fs::remove_file(&zip_path);
        r?;
    }
    locate().map(|_| ())
}

fn fetch(url: &str, dest: &Path, progress: &dyn Fn(u64)) -> Result<(), String> {
    let net = |e: ureq::Error| format!("Couldn't download the music tools. Check your internet connection. ({e})");
    let resp = ureq::get(url).call().map_err(net)?;
    let total = resp.body().content_length().unwrap_or(0);
    let mut reader = resp.into_body().into_reader();
    let mut out = std::fs::File::create(dest).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; 256 * 1024];
    let (mut done, mut last) = (0u64, u64::MAX);
    loop {
        let n = reader.read(&mut buf).map_err(|e| format!("Download interrupted: {e}"))?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        done += n as u64;
        let pct = if total > 0 { done * 100 / total } else { 0 };
        if pct != last {
            last = pct;
            progress(pct);
        }
    }
    Ok(())
}

fn unzip_bins(zip_path: &Path, dir: &Path, names: &[&str]) -> Result<(), String> {
    let f = std::fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(f).map_err(|e| format!("FFmpeg download was damaged: {e}"))?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        let Some(name) = entry.name().rsplit('/').next().map(str::to_string) else { continue };
        if names.contains(&name.as_str()) {
            let mut out = std::fs::File::create(dir.join(&name)).map_err(|e| e.to_string())?;
            std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
        }
    }
    if dir.join("ffmpeg.exe").is_file() { Ok(()) } else { Err("FFmpeg wasn't found in the download".into()) }
}
