//! YouTube link -> song info -> MP3 file, via yt-dlp + FFmpeg.

use crate::tools::{hidden, Tools};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;

pub struct Info {
    pub id: String,
    pub title: String,
    pub duration: Option<f64>,
}

/// Where finished MP3s are kept: `%USERPROFILE%\Music\PuirkleCDBurner`.
pub fn music_dir() -> PathBuf {
    let home = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into());
    let dir = PathBuf::from(home).join("Music").join("PuirkleCDBurner");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn safe_name(title: &str, max: usize) -> String {
    let s: String = title
        .chars()
        .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c })
        .collect();
    let s: String = s.trim().chars().take(max).collect();
    let s = s.trim_end_matches(['.', ' ']).to_string();
    if s.is_empty() { "song".into() } else { s }
}

/// The MP3 path for a video id (stable, so already-downloaded songs are reused).
pub fn mp3_path(info: &Info) -> PathBuf {
    music_dir().join(format!("{} [{}].mp3", safe_name(&info.title, 80), info.id))
}

/// Find an already-downloaded MP3 for this id, whatever its title.
pub fn existing_mp3(id: &str) -> Option<PathBuf> {
    let tag = format!("[{id}].mp3");
    std::fs::read_dir(music_dir())
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.file_name().map_or(false, |n| n.to_string_lossy().ends_with(&tag)))
}

fn single_video(url: &str) -> bool {
    url.contains("v=") || url.contains("youtu.be/") || url.contains("/shorts/")
}

/// Turn one pasted link into one or more songs (playlists are expanded).
pub fn resolve(tools: &Tools, url: &str) -> Result<Vec<Info>, String> {
    let mut cmd = hidden(&tools.ytdlp);
    cmd.args(["--flat-playlist", "--no-warnings", "--print", "%(id)s\t%(duration)s\t%(title)s"]);
    if single_video(url) {
        cmd.arg("--no-playlist");
    }
    let out = cmd.arg("--").arg(url).output().map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let songs: Vec<Info> = stdout
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            let id = parts.next()?.trim().to_string();
            let duration = parts.next()?.trim().parse::<f64>().ok();
            let title = parts.next().unwrap_or(&id).trim().to_string();
            (!id.is_empty() && id != "NA").then_some(Info { id, title, duration })
        })
        .collect();
    if songs.is_empty() {
        return Err(last_line(&String::from_utf8_lossy(&out.stderr), "Not a valid video link"));
    }
    Ok(songs)
}

/// Download one song as MP3. `progress` gets 0.0..=1.0.
pub fn download(tools: &Tools, info: &Info, mut progress: impl FnMut(f32)) -> Result<PathBuf, String> {
    let target = mp3_path(info);
    let template = target.with_extension("%(ext)s").to_string_lossy().replace('%', "%%").replace("%%(ext)s", "%(ext)s");
    let mut child = hidden(&tools.ytdlp)
        .args(["-f", "bestaudio/best", "-x", "--audio-format", "mp3", "--audio-quality", "0"])
        .args(["--embed-metadata", "--no-playlist", "--no-warnings", "--newline", "--no-part"])
        .arg("--ffmpeg-location")
        .arg(tools.ffmpeg.parent().unwrap_or(Path::new(".")))
        .args([
            "--progress-template",
            "download:PCT\t%(progress.downloaded_bytes)s\t%(progress.total_bytes,progress.total_bytes_estimate)s",
        ])
        .arg("-o")
        .arg(&template)
        .arg("--")
        .arg(format!("https://www.youtube.com/watch?v={}", info.id))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;

    let mut stderr = child.stderr.take().unwrap();
    let err_thread = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });
    for line in BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok) {
        if let Some(rest) = line.strip_prefix("PCT\t") {
            let mut it = rest.split('\t').map(|v| v.trim().parse::<f64>().ok());
            if let (Some(Some(done)), Some(Some(total))) = (it.next(), it.next()) {
                if total > 0.0 {
                    progress((done / total * 0.9) as f32); // last 10% = MP3 conversion
                }
            }
        } else if line.contains("[ExtractAudio]") {
            progress(0.95);
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let err = err_thread.join().unwrap_or_default();
    if status.success() && target.is_file() {
        Ok(target)
    } else {
        Err(last_line(&err, "Download failed"))
    }
}

/// Decode an MP3 to raw CD audio (44.1 kHz, 16-bit, stereo), padded to whole
/// 2352-byte sectors and at least 4 seconds, which is what IMAPI2 wants.
pub fn to_cd_audio(tools: &Tools, mp3: &Path, raw: &Path) -> Result<u64, String> {
    let out = hidden(&tools.ffmpeg)
        .args(["-y", "-v", "error", "-i"])
        .arg(mp3)
        .args(["-vn", "-f", "s16le", "-acodec", "pcm_s16le", "-ar", "44100", "-ac", "2"])
        .arg(raw)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(last_line(&String::from_utf8_lossy(&out.stderr), "FFmpeg could not decode the file"));
    }
    let len = std::fs::metadata(raw).map_err(|e| e.to_string())?.len();
    let sectors = len.div_ceil(2352).max(4 * 75);
    let pad = sectors * 2352 - len;
    if pad > 0 {
        let mut f = std::fs::OpenOptions::new().append(true).open(raw).map_err(|e| e.to_string())?;
        f.write_all(&vec![0u8; pad as usize]).map_err(|e| e.to_string())?;
    }
    Ok(sectors)
}

fn last_line(text: &str, fallback: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .last()
        .map(|l| l.trim_start_matches("ERROR:").trim().to_string())
        .unwrap_or_else(|| fallback.to_string())
}
