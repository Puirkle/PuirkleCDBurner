//! YouTube link -> song info -> MP3 file, via yt-dlp + FFmpeg.

use crate::tools::{decode, hidden, Tools};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;

pub struct Info {
    pub id: String,
    pub title: String,
    pub duration: Option<f64>,
}

/// Where finished MP3s are kept: `%USERPROFILE%\Music\PuirkleCDBurner`.
static MUSIC_FOLDER: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

/// Which folder under Music this app keeps its MP3s in (default PuirkleCDBurner).
#[allow(dead_code)]
pub fn set_music_folder(name: &'static str) {
    let _ = MUSIC_FOLDER.set(name);
}

pub fn music_dir() -> PathBuf {
    let home = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into());
    let dir = PathBuf::from(home).join("Music").join(MUSIC_FOLDER.get().copied().unwrap_or("PuirkleCDBurner"));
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
    cmd.args(["--encoding", "utf-8", "--flat-playlist", "--no-warnings", "--print", "%(id)s\t%(duration)s\t%(title)s"]);
    if single_video(url) {
        cmd.arg("--no-playlist");
    }
    let out = cmd.arg("--").arg(url).output().map_err(|e| e.to_string())?;
    let stdout = decode(&out.stdout);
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
        return Err(last_line(&decode(&out.stderr), "Not a valid video link"));
    }
    Ok(songs)
}

/// Download one song as MP3. `progress` gets 0.0..=1.0.
pub fn download(tools: &Tools, info: &Info, progress: impl FnMut(f32)) -> Result<PathBuf, String> {
    let target = mp3_path(info);
    download_to(tools, &info.id, &target, &["ExtractAudio:-ar 44100 -id3v2_version 3".to_string()], progress)?;
    Ok(target)
}

/// Download a YouTube video's audio as a 192 kbps MP3 at exactly `target`.
/// `pp_args` are extra `--postprocessor-args` values (FFmpeg options per step).
pub fn download_to(tools: &Tools, id: &str, target: &Path, pp_args: &[String], mut progress: impl FnMut(f32)) -> Result<(), String> {
    let template = target.with_extension("%(ext)s").to_string_lossy().replace('%', "%%").replace("%%(ext)s", "%(ext)s");
    let mut cmd = hidden(&tools.ytdlp);
    // Constant 192 kbps: car stereos handle CBR best (VBR can skip or show wrong times).
    cmd.args(["-f", "bestaudio/best", "-x", "--audio-format", "mp3", "--audio-quality", "192K"]);
    for a in pp_args {
        cmd.arg("--postprocessor-args").arg(a);
    }
    let mut child = cmd
        .args(["--encoding", "utf-8", "--embed-metadata", "--no-playlist", "--no-warnings", "--newline", "--no-part"])
        .arg("--ffmpeg-location")
        .arg(tools.ffmpeg.parent().unwrap_or(Path::new(".")))
        .args([
            "--progress-template",
            "download:PCT\t%(progress.downloaded_bytes)s\t%(progress.total_bytes,progress.total_bytes_estimate)s",
        ])
        .arg("-o")
        .arg(&template)
        .arg("--")
        .arg(format!("https://www.youtube.com/watch?v={id}"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;

    let mut stderr = child.stderr.take().unwrap();
    let err_thread = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = stderr.read_to_end(&mut b);
        decode(&b)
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
        Ok(())
    } else {
        Err(last_line(&err, "Download failed"))
    }
}

/// Loudness normalisation so every song plays at the same volume in the car.
pub const EVEN_VOLUME: &str = "loudnorm=I=-14:TP=-1.5:LRA=11";

/// Decode an MP3 to raw CD audio (44.1 kHz, 16-bit, stereo), padded to whole
/// 2352-byte sectors and at least 4 seconds, which is what IMAPI2 wants.
pub fn to_cd_audio(tools: &Tools, mp3: &Path, raw: &Path, even_volume: bool) -> Result<u64, String> {
    let mut cmd = hidden(&tools.ffmpeg);
    cmd.args(["-y", "-v", "error", "-i"]).arg(mp3).arg("-vn");
    if even_volume {
        cmd.args(["-af", EVEN_VOLUME]);
    }
    let out = cmd
        .args(["-f", "s16le", "-acodec", "pcm_s16le", "-ar", "44100", "-ac", "2"])
        .arg(raw)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(last_line(&decode(&out.stderr), "FFmpeg could not decode the file"));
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

/// Write a car-stereo-friendly copy of an MP3: constant 192 kbps, 44.1 kHz,
/// ID3v2.3 + ID3v1 tags (what car units read), track number set, no cover art.
/// With `even_volume` the song is re-encoded at a common loudness; otherwise
/// the audio is copied as-is (fast) and only the tags are rewritten.
pub fn car_mp3(tools: &Tools, src: &Path, dst: &Path, track: usize, title: &str, even_volume: bool) -> Result<(), String> {
    let mut cmd = hidden(&tools.ffmpeg);
    cmd.args(["-y", "-v", "error", "-i"]).arg(src).args(["-map", "0:a:0", "-map_metadata", "0"]);
    let is_mp3 = src.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp3"));
    if even_volume || !is_mp3 {
        if even_volume {
            cmd.args(["-af", EVEN_VOLUME]);
        }
        cmd.args(["-c:a", "libmp3lame", "-b:a", "192k", "-ar", "44100", "-ac", "2"]);
    } else {
        cmd.args(["-c:a", "copy"]);
    }
    let out = cmd
        .args(["-id3v2_version", "3", "-write_id3v1", "1"])
        .arg("-metadata")
        .arg(format!("track={track}"))
        .arg("-metadata")
        .arg(format!("title={title}"))
        .arg(dst)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(last_line(&decode(&out.stderr), "FFmpeg could not prepare the MP3"))
    }
}

/// Delete leftovers from burns that were interrupted (app closed, crash).
pub fn clean_leftovers() {
    if let Ok(rd) = std::fs::read_dir(std::env::temp_dir()) {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().starts_with("puirkle-cd-") {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
    if let Ok(rd) = std::fs::read_dir(music_dir()) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n.starts_with(".burn-") || n.ends_with(".part") || n.ends_with(".webm") || n.ends_with(".m4a") {
                let _ = if e.path().is_dir() { std::fs::remove_dir_all(e.path()) } else { std::fs::remove_file(e.path()) };
            }
        }
    }
}

/// Total size of the saved MP3 folder, in bytes.
pub fn music_dir_size() -> u64 {
    std::fs::read_dir(music_dir())
        .map(|rd| rd.flatten().filter_map(|e| e.metadata().ok()).filter(|m| m.is_file()).map(|m| m.len()).sum())
        .unwrap_or(0)
}

/// Delete all saved MP3s.
pub fn clear_music_dir() -> usize {
    let mut n = 0;
    if let Ok(rd) = std::fs::read_dir(music_dir()) {
        for e in rd.flatten() {
            if e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("mp3")) && std::fs::remove_file(e.path()).is_ok() {
                n += 1;
            }
        }
    }
    n
}

fn last_line(text: &str, fallback: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .last()
        .map(|l| l.trim_start_matches("ERROR:").trim().to_string())
        .unwrap_or_else(|| fallback.to_string())
}

/// File types that can be added from the user's computer.
pub const AUDIO_EXTS: &[&str] = &["mp3", "m4a", "wav", "flac", "ogg", "aac", "wma"];

pub fn is_audio_file(p: &Path) -> bool {
    p.is_file() && p.extension().is_some_and(|e| AUDIO_EXTS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// Length of an audio file in seconds, measured by FFprobe.
pub fn duration(tools: &Tools, file: &Path) -> Option<f64> {
    let probe = tools.ffmpeg.with_file_name("ffprobe.exe");
    let out = hidden(&probe)
        .args(["-v", "error", "-show_entries", "format=duration", "-of", "default=noprint_wrappers=1:nokey=1"])
        .arg(file)
        .output()
        .ok()?;
    decode(&out.stdout).trim().parse::<f64>().ok().filter(|d| *d > 0.0)
}
