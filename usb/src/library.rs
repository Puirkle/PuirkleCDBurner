//! Folders and songs are kept between runs, plus this app's settings.
//! Everything lives in %LOCALAPPDATA%\PuirkleUSBMusic.

use crate::i18n::{system_lang, Lang};
use std::path::PathBuf;

pub fn data_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    let dir = PathBuf::from(base).join("PuirkleUSBMusic");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub struct Settings {
    pub lang: Lang,
    pub even_volume: bool,
    pub replace: bool,
    pub eject: bool,
}

impl Settings {
    pub fn load() -> Self {
        let mut s = Settings { lang: system_lang(), even_volume: true, replace: true, eject: false };
        if let Ok(text) = std::fs::read_to_string(data_dir().join("settings.txt")) {
            for line in text.lines() {
                let Some((k, v)) = line.split_once('=') else { continue };
                let on = v.trim() == "1";
                match k.trim() {
                    "lang" => s.lang = if v.trim() == "th" { Lang::Th } else { Lang::En },
                    "even_volume" => s.even_volume = on,
                    "replace" => s.replace = on,
                    "eject" => s.eject = on,
                    _ => {}
                }
            }
        }
        s
    }

    pub fn save(&self) {
        let b = |v: bool| if v { "1" } else { "0" };
        let text = format!(
            "lang={}\neven_volume={}\nreplace={}\neject={}\n",
            if self.lang == Lang::Th { "th" } else { "en" },
            b(self.even_volume),
            b(self.replace),
            b(self.eject)
        );
        let _ = std::fs::write(data_dir().join("settings.txt"), text);
    }
}

/// One saved song: folder id, link, YouTube id, title, length, MP3 path, own file?
pub struct SavedSong {
    pub folder: u64,
    pub url: String,
    pub id: Option<String>,
    pub title: String,
    pub duration: Option<f64>,
    pub file: Option<PathBuf>,
    pub local: bool,
}

fn clean(s: &str) -> String {
    s.replace(['\t', '\r', '\n'], " ")
}

pub fn serialize(folders: &[(u64, String)], songs: &[SavedSong]) -> String {
    let mut out = String::new();
    for (id, name) in folders {
        out += &format!("F\t{id}\t{}\n", clean(name));
    }
    for s in songs {
        out += &format!(
            "S\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            s.folder,
            clean(&s.url),
            s.id.as_deref().unwrap_or(""),
            clean(&s.title),
            s.duration.map(|d| format!("{d:.2}")).unwrap_or_default(),
            s.file.as_ref().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default(),
            if s.local { 1 } else { 0 }
        );
    }
    out
}

pub fn save(text: &str) {
    let path = data_dir().join("library.tsv");
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

pub fn load() -> (Vec<(u64, String)>, Vec<SavedSong>) {
    let (mut folders, mut songs) = (Vec::new(), Vec::new());
    let Ok(text) = std::fs::read_to_string(data_dir().join("library.tsv")) else { return (folders, songs) };
    for line in text.lines() {
        let p: Vec<&str> = line.split('\t').collect();
        match p.as_slice() {
            ["F", id, name] => {
                if let Ok(id) = id.parse() {
                    folders.push((id, name.to_string()));
                }
            }
            ["S", folder, url, id, title, dur, file, local] => {
                let Ok(folder) = folder.parse() else { continue };
                songs.push(SavedSong {
                    folder,
                    url: url.to_string(),
                    id: (!id.is_empty()).then(|| id.to_string()),
                    title: title.to_string(),
                    duration: dur.parse().ok(),
                    file: (!file.is_empty()).then(|| PathBuf::from(file)),
                    local: *local == "1",
                });
            }
            _ => {}
        }
    }
    (folders, songs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_keeps_thai_and_strips_tabs() {
        let folders = vec![(1, "เพลงไทย".to_string()), (2, "Rock\tHits".to_string())];
        let songs = vec![SavedSong {
            folder: 1,
            url: "https://youtu.be/x".into(),
            id: Some("abc".into()),
            title: "แม่ - Bodyslam".into(),
            duration: Some(250.5),
            file: Some(PathBuf::from(r"C:\Music\a.mp3")),
            local: false,
        }];
        let text = serialize(&folders, &songs);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[1], "F\t2\tRock Hits");
        assert!(lines[2].contains("แม่ - Bodyslam"));
        assert_eq!(lines[2].split('\t').count(), 8);
    }
}
