//! What's on the flash drive: read its music folders, and change them
//! (download or save a song, reorder, rename, delete). Only this module writes to the drive.

use crate::download;
use crate::tools::Tools;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct UsbSong {
    pub path: PathBuf,
    pub title: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct UsbFolder {
    /// Folder name on the drive; "" = songs lying in the drive's main folder.
    pub name: String,
    pub songs: Vec<UsbSong>,
}

/// Folders Windows keeps on drives, never music.
fn is_system(name: &str) -> bool {
    let n = name.to_lowercase();
    n == "system volume information" || n.starts_with('$') || n.starts_with('.') || n == "found.000"
}

fn is_audio(p: &Path) -> bool {
    p.extension().is_some_and(|e| download::AUDIO_EXTS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// Leading track number of a file name ("007 - Song.mp3" → 7).
pub fn number_of(path: &Path) -> Option<u32> {
    let stem = path.file_stem()?.to_string_lossy().to_string();
    let digits: String = stem.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() || digits.len() > 4 {
        return None;
    }
    digits.parse().ok()
}

/// Song title from a file name: "007 - Song name.mp3" → "Song name".
pub fn title_of(path: &Path) -> String {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let rest = stem.trim_start_matches(|c: char| c.is_ascii_digit());
    let rest = if rest.len() == stem.len() || number_of(path).is_none() { stem.as_str() } else { rest };
    let rest = rest.trim_start_matches([' ', '-', '.', '_', ')']).trim();
    if rest.is_empty() { stem } else { rest.to_string() }
}

/// Car-player order: numbered files by number, then the rest by name.
fn sort_songs(songs: &mut [UsbSong]) {
    songs.sort_by(|a, b| {
        let key = |s: &UsbSong| (number_of(&s.path).unwrap_or(u32::MAX), s.path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default());
        key(a).cmp(&key(b))
    });
}

fn songs_in(dir: &Path) -> Vec<UsbSong> {
    let mut songs: Vec<UsbSong> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| is_audio(&e.path()) && !e.file_name().to_string_lossy().starts_with("~puirkle"))
                .filter_map(|e| {
                    let m = e.metadata().ok().filter(|m| m.is_file())?;
                    Some(UsbSong { title: title_of(&e.path()), path: e.path(), size: m.len() })
                })
                .collect()
        })
        .unwrap_or_default();
    sort_songs(&mut songs);
    songs
}

/// Every music folder on the drive (top level), plus loose songs in the main folder.
pub fn scan(root: &Path) -> Vec<UsbFolder> {
    let mut out = Vec::new();
    let loose = songs_in(root);
    if !loose.is_empty() {
        out.push(UsbFolder { name: String::new(), songs: loose });
    }
    let mut dirs: Vec<(String, PathBuf)> = std::fs::read_dir(root)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
                .filter(|(n, _)| !is_system(n))
                .collect()
        })
        .unwrap_or_default();
    dirs.sort_by_key(|(n, _)| n.to_lowercase());
    for (name, path) in dirs {
        out.push(UsbFolder { name, songs: songs_in(&path) });
    }
    out
}

/// The drive folder for a folder name ("" = main folder).
pub fn folder_dir(root: &Path, name: &str) -> PathBuf {
    if name.is_empty() { root.to_path_buf() } else { root.join(download::safe_name(name, 60)) }
}

pub fn next_number(dir: &Path) -> u32 {
    songs_in(dir).iter().filter_map(|s| number_of(&s.path)).max().unwrap_or(0).max(songs_in(dir).len() as u32) + 1
}

fn numbered(dir: &Path, n: u32, title: &str, ext: &str) -> PathBuf {
    dir.join(format!("{n:03} - {}.{ext}", download::safe_name(title, 60)))
}

/// Give a finished file its numbered name. If another song took that number
/// meanwhile, use the next free one instead of overwriting it.
fn finish(tmp: &Path, dir: &Path, mut n: u32, title: &str, ext: &str) -> Result<PathBuf, String> {
    let mut dst = numbered(dir, n, title, ext);
    while dst.exists() {
        n += 1;
        dst = numbered(dir, n, title, ext);
    }
    std::fs::rename(tmp, &dst).map_err(|e| {
        let _ = std::fs::remove_file(tmp);
        e.to_string()
    })?;
    Ok(dst)
}

/// Download a YouTube song straight into its folder on the drive, already car-ready:
/// 192 kbps CBR, 44.1 kHz, ID3v2.3 + ID3v1 tags with the track number, even volume if asked.
/// Nothing is kept on the PC.
#[allow(clippy::too_many_arguments)]
pub fn download_song(tools: &Tools, id: &str, title: &str, root: &Path, folder: &str, n: u32, even_volume: bool, progress: impl FnMut(f32)) -> Result<PathBuf, String> {
    let dir = folder_dir(root, folder);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let tmp = dir.join(format!("~puirkle-dl-{n}-{}.mp3", rand_suffix()));
    let mut extract = "ExtractAudio:-ar 44100 -ac 2".to_string();
    if even_volume {
        extract += &format!(" -af {}", download::EVEN_VOLUME);
    }
    let meta = format!("Metadata:-id3v2_version 3 -write_id3v1 1 -metadata track={n}");
    let r = download::download_to(tools, id, &tmp, &[extract, meta], progress);
    if let Err(e) = r {
        remove_leftovers(&tmp);
        return Err(e);
    }
    flush(&tmp);
    finish(&tmp, &dir, n, title, "mp3")
}

/// The temp file and anything yt-dlp left next to it (the unconverted download).
fn remove_leftovers(tmp: &Path) {
    let stem = tmp.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    if let Some(dir) = tmp.parent() {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                if e.file_name().to_string_lossy().starts_with(&stem) {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }
}

/// Push the file's bytes out of Windows' write cache onto the stick.
fn flush(path: &Path) {
    if let Ok(f) = std::fs::OpenOptions::new().write(true).open(path) {
        let _ = f.sync_all();
    }
}

/// Make a car-ready MP3 of `src` and add it at the end of the drive folder.
pub fn save_song(tools: &Tools, src: &Path, root: &Path, folder: &str, title: &str, even_volume: bool) -> Result<PathBuf, String> {
    let dir = folder_dir(root, folder);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    // Encode on the PC first (fast disk), then copy the finished file in one go.
    let tmp = std::env::temp_dir().join(format!("puirkle-usb-{}-{}.mp3", std::process::id(), rand_suffix()));
    let n = next_number(&dir);
    let r = download::car_mp3(tools, src, &tmp, n as usize, title, even_volume).and_then(|_| {
        let part = dir.join(format!("~puirkle-{n}-{}.part", rand_suffix()));
        std::fs::copy(&tmp, &part).map_err(|e| e.to_string())?;
        flush(&part);
        finish(&part, &dir, n, title, "mp3")
    });
    let _ = std::fs::remove_file(&tmp);
    r
}

fn rand_suffix() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0)
}

/// Renumber a folder's songs 001, 002… in the given order.
pub fn reorder(files: &[PathBuf]) -> Result<(), String> {
    // Two steps, so a new name never collides with a file that still has its old one.
    let mut temp = Vec::new();
    for (i, f) in files.iter().enumerate() {
        let t = f.with_file_name(format!("~puirkle-order-{i}.tmp"));
        std::fs::rename(f, &t).map_err(|e| format!("{}: {e}", f.display()))?;
        temp.push((t, f.clone()));
    }
    for (i, (t, orig)) in temp.iter().enumerate() {
        let ext = orig.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|| "mp3".into());
        let dst = numbered(orig.parent().unwrap(), i as u32 + 1, &title_of(orig), &ext);
        std::fs::rename(t, &dst).map_err(|e| format!("{}: {e}", orig.display()))?;
    }
    Ok(())
}

pub fn delete_songs(files: &[PathBuf]) -> Result<(), String> {
    for f in files {
        std::fs::remove_file(f).map_err(|e| format!("{}: {e}", f.display()))?;
    }
    Ok(())
}

pub fn rename_folder(root: &Path, from: &str, to: &str) -> Result<(), String> {
    let (a, b) = (folder_dir(root, from), folder_dir(root, to));
    if a.is_dir() {
        std::fs::rename(&a, &b).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Delete a folder's songs; the folder itself goes too if nothing else is left in it.
pub fn delete_folder(root: &Path, name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Ok(());
    }
    let dir = folder_dir(root, name);
    let files: Vec<PathBuf> = songs_in(&dir).into_iter().map(|s| s.path).collect();
    delete_songs(&files)?;
    let _ = std::fs::remove_dir(&dir); // fails (and keeps it) when other files are inside
    Ok(())
}

/// Leftovers from a download or save that was interrupted (stick pulled out, app closed).
/// Only call this when no download is running on the drive.
pub fn clean_partials(root: &Path) {
    let mut dirs = vec![root.to_path_buf()];
    if let Ok(rd) = std::fs::read_dir(root) {
        dirs.extend(rd.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()));
    }
    for d in dirs {
        if let Ok(rd) = std::fs::read_dir(&d) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().to_string();
                if n.starts_with("~puirkle-") {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("puirkle-usbfs-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn titles_and_numbers() {
        assert_eq!(title_of(Path::new("007 - แม่ - Bodyslam.mp3")), "แม่ - Bodyslam");
        assert_eq!(number_of(Path::new("007 - x.mp3")), Some(7));
        assert_eq!(title_of(Path::new("12. Song.mp3")), "Song");
        assert_eq!(title_of(Path::new("Artist - Song.mp3")), "Artist - Song");
        assert_eq!(title_of(Path::new("2024 Hits.mp3")), "Hits");
        assert_eq!(number_of(Path::new("Song.mp3")), None);
    }

    #[test]
    fn scan_finds_existing_folders_and_skips_system_ones() {
        let root = tempdir("scan");
        std::fs::create_dir_all(root.join("Rock")).unwrap();
        std::fs::create_dir_all(root.join("System Volume Information")).unwrap();
        std::fs::create_dir_all(root.join("Empty")).unwrap();
        std::fs::write(root.join("Rock").join("10 - B.mp3"), b"b").unwrap();
        std::fs::write(root.join("Rock").join("2 - A.mp3"), b"a").unwrap();
        std::fs::write(root.join("Rock").join("cover.jpg"), b"x").unwrap();
        std::fs::write(root.join("loose.mp3"), b"l").unwrap();
        let s = scan(&root);
        let names: Vec<&str> = s.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["", "Empty", "Rock"]);
        let rock: Vec<&str> = s[2].songs.iter().map(|x| x.title.as_str()).collect();
        assert_eq!(rock, ["A", "B"]); // by number, not text
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn delete_and_reorder_rename_files_in_place() {
        let root = tempdir("move");
        std::fs::create_dir_all(root.join("Rock")).unwrap();
        for n in ["001 - A.mp3", "002 - B.mp3", "003 - C.mp3"] {
            std::fs::write(root.join("Rock").join(n), n).unwrap();
        }
        delete_songs(&[root.join("Rock").join("002 - B.mp3")]).unwrap();

        let rock = scan(&root).into_iter().find(|f| f.name == "Rock").unwrap();
        let mut order: Vec<PathBuf> = rock.songs.iter().map(|s| s.path.clone()).collect();
        order.reverse();
        reorder(&order).unwrap();
        let rock = scan(&root).into_iter().find(|f| f.name == "Rock").unwrap();
        let names: Vec<String> = rock.songs.iter().map(|s| s.path.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["001 - C.mp3", "002 - A.mp3"]);
        assert_eq!(std::fs::read_to_string(root.join("Rock").join("001 - C.mp3")).unwrap(), "003 - C.mp3");

        rename_folder(&root, "Rock", "Rock 2").unwrap();
        delete_folder(&root, "Rock 2").unwrap();
        assert!(!root.join("Rock 2").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
