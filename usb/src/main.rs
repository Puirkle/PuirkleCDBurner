//! Puirkle USB Music: paste YouTube links and each song is saved straight into
//! a named folder on the USB flash drive, ready for the car. Folders and songs
//! already on the drive show up too, and can be moved, reordered or deleted.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[allow(dead_code)]
#[path = "../../src/download.rs"]
mod download;
#[allow(dead_code)]
#[path = "../../src/i18n.rs"]
mod i18n;
#[allow(dead_code)]
#[path = "../../src/tools.rs"]
mod tools;

mod drives;
mod library;
mod usbfs;

use drives::UsbDrive;
use eframe::egui;
use i18n::{th, thc, thx, tr, Lang};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use usbfs::{UsbFolder, UsbSong};

/// Downloads write straight to the flash drive, which is slow with many at once.
const PARALLEL_DOWNLOADS: usize = 2;
/// MP3 size at 192 kbps CBR, what the car copies are made at.
const MP3_BYTES_PER_SEC: f64 = 24_000.0;
/// Many car stereos stop reading a folder after 255 files.
const MAX_FILES_PER_FOLDER: usize = 255;
static ICON_PNG: &[u8] = include_bytes!("../../branding/usb-icon-256.png");
const GREEN: egui::Color32 = egui::Color32::from_rgb(80, 200, 120);

static NEXT_UID: AtomicU64 = AtomicU64::new(1);
fn next_uid() -> u64 {
    NEXT_UID.fetch_add(1, Ordering::Relaxed)
}

/// Two folder names that end up as the same folder on the drive.
fn same_folder(a: &str, b: &str) -> bool {
    a.is_empty() && b.is_empty() || !a.is_empty() && !b.is_empty() && download::safe_name(a, 60).to_lowercase() == download::safe_name(b, 60).to_lowercase()
}

#[derive(Clone, PartialEq)]
enum Status {
    Resolving,
    Queued,
    Downloading(f32), // < 0 = still looking up the link
    /// One of the user's own files (or an old download on the PC), waiting to be saved to the USB drive.
    Ready,
    Saving,
    Failed(String),
}

/// A song that isn't on the USB drive yet.
#[derive(Clone)]
struct Song {
    uid: u64,
    url: String,
    id: Option<String>,
    title: String,
    duration: Option<f64>,
    file: Option<PathBuf>,
    status: Status,
    /// An MP3 the user added from their own files: never deleted by clean up.
    local: bool,
    folder: String,
}

impl Song {
    fn busy(&self) -> bool {
        matches!(self.status, Status::Resolving | Status::Queued | Status::Downloading(_) | Status::Ready | Status::Saving)
    }

    /// Size of the car copy on the USB drive.
    fn usb_bytes(&self, even_volume: bool) -> f64 {
        let is_mp3 = !self.local || self.file.as_ref().is_some_and(|f| f.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp3")));
        let real = self.file.as_ref().and_then(|f| std::fs::metadata(f).ok()).map(|m| m.len() as f64);
        let encoded = self.duration.map(|d| d * MP3_BYTES_PER_SEC);
        let bytes = if even_volume || !is_mp3 { encoded.or(real) } else { real.or(encoded) };
        bytes.unwrap_or(0.0) + 4096.0
    }
}

/// Changes to the drive. Only the USB worker thread touches the drive.
enum Cmd {
    Reorder(Vec<PathBuf>),
    Delete(Vec<PathBuf>),
    CreateFolder(String),
    RenameFolder(String, String),
    DeleteFolder(String),
    Rescan,
    Eject,
}

#[derive(Default)]
struct Shared {
    songs: Vec<Song>,
    setup_msg: Option<String>,
    setup_err: Option<String>,
    drives: Vec<UsbDrive>,
    /// The drive songs go to, chosen in the UI.
    drive: Option<UsbDrive>,
    /// What's on that drive, and which drive letter the scan is from.
    usb: Vec<UsbFolder>,
    usb_letter: Option<String>,
    /// What the USB worker is doing right now.
    usb_busy: Option<String>,
    usb_msg: Option<(bool, String)>, // (ok, message)
    /// Last track number handed out per drive folder, so parallel downloads don't share one.
    reserved: std::collections::HashMap<PathBuf, u32>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Key {
    File(PathBuf),
    Pending(u64),
}

struct Confirm {
    text: String,
    cmds: Vec<Cmd>,
    drop_pending: Vec<u64>,
    drop_folder: Option<String>,
}

enum Act {
    Select(String),
    StartRename(String),
    AskDeleteFolder(String),
    Up(PathBuf),
    Down(PathBuf),
    Delete(Vec<Key>),
    Retry(u64),
}

struct App {
    shared: Arc<Mutex<Shared>>,
    cmds: Sender<Cmd>,
    even: Arc<AtomicBool>,
    input: String,
    /// Folders made in the app; kept even before they exist on a drive.
    extra_folders: Vec<String>,
    current: String,
    new_folder: String,
    renaming: Option<(String, String)>,
    confirm: Option<Confirm>,
    selected: HashSet<Key>,
    drive: Option<String>,
    lang: Lang,
    even_volume: bool,
    alert: Option<String>,
    was_full: bool,
    logo: egui::TextureHandle,
    note: Option<String>,
    saved: String,
}

fn decode_icon() -> (Vec<u8>, u32, u32) {
    let img = image::load_from_memory(ICON_PNG).expect("icon").to_rgba8();
    let (w, h) = img.dimensions();
    (img.into_raw(), w, h)
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        download::set_music_folder("PuirkleUSBMusic");
        i18n::install_thai_font(&cc.egui_ctx);
        let mut style = (*cc.egui_ctx.style()).clone();
        style.text_styles.iter_mut().for_each(|(_, f)| f.size *= 1.15);
        i18n::set_body_size(style.text_styles[&egui::TextStyle::Body].size);
        style.spacing.button_padding = egui::vec2(10.0, 6.0);
        cc.egui_ctx.set_style(style);

        let settings = library::Settings::load();
        download::clean_leftovers();

        let (mut extra_folders, saved_songs) = library::load();
        if extra_folders.is_empty() {
            extra_folders.push(tr(settings.lang, "Music").to_string());
        }
        let songs: Vec<Song> = saved_songs
            .into_iter()
            .map(|s| {
                let have = s.file.as_ref().is_some_and(|f| f.is_file());
                let status = if have {
                    Status::Ready
                } else if s.local {
                    Status::Failed(tr(settings.lang, "File not found").into())
                } else if s.id.is_some() {
                    Status::Queued
                } else {
                    Status::Resolving
                };
                Song { uid: next_uid(), url: s.url, id: s.id, title: s.title, duration: s.duration, file: if have { s.file } else { None }, status, local: s.local, folder: s.folder }
            })
            .collect();

        let shared = Arc::new(Mutex::new(Shared { songs, ..Default::default() }));
        let even = Arc::new(AtomicBool::new(settings.even_volume));
        let (tx, rx) = channel();
        for _ in 0..PARALLEL_DOWNLOADS {
            let (s, ctx, tx, even) = (shared.clone(), cc.egui_ctx.clone(), tx.clone(), even.clone());
            std::thread::spawn(move || download_worker(s, ctx, tx, even));
        }
        start_setup(shared.clone(), cc.egui_ctx.clone(), settings.lang);
        {
            // Watch for USB drives being plugged in and out.
            let (s, ctx) = (shared.clone(), cc.egui_ctx.clone());
            std::thread::spawn(move || loop {
                let found = drives::list();
                let mut sh = s.lock().unwrap();
                if sh.drives != found {
                    sh.drives = found;
                    ctx.request_repaint();
                }
                drop(sh);
                std::thread::sleep(Duration::from_millis(1500));
            });
        }
        {
            let (s, ctx, even, lang) = (shared.clone(), cc.egui_ctx.clone(), even.clone(), settings.lang);
            std::thread::spawn(move || usb_worker(s, rx, ctx, even, lang));
        }

        App {
            shared,
            cmds: tx,
            even,
            input: String::new(),
            current: extra_folders[0].clone(),
            extra_folders,
            new_folder: String::new(),
            renaming: None,
            confirm: None,
            selected: HashSet::new(),
            drive: None,
            lang: settings.lang,
            even_volume: settings.even_volume,
            alert: None,
            was_full: false,
            logo: {
                let (rgba, w, h) = decode_icon();
                cc.egui_ctx.load_texture("logo", egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba), Default::default())
            },
            note: None,
            saved: String::new(),
        }
    }

    fn t(&self, en: &'static str) -> &'static str {
        tr(self.lang, en)
    }

    fn save_settings(&self) {
        self.even.store(self.even_volume, Ordering::Relaxed);
        library::Settings { lang: self.lang, even_volume: self.even_volume }.save();
    }

    fn save_library(&mut self, songs: &[Song]) {
        let saved: Vec<library::SavedSong> = songs
            .iter()
            .filter(|s| !matches!(s.status, Status::Failed(_)) || s.local)
            .map(|s| library::SavedSong {
                folder: s.folder.clone(),
                url: s.url.clone(),
                id: s.id.clone(),
                title: s.title.clone(),
                duration: s.duration,
                file: s.file.clone(),
                local: s.local,
            })
            .collect();
        let text = library::serialize(&self.extra_folders, &saved);
        if text != self.saved {
            library::save(&text);
            self.saved = text;
        }
    }

    /// Every folder: on the drive, made in the app, or waiting for songs.
    fn all_folders(&self, usb: &[UsbFolder], songs: &[Song]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let names = usb.iter().map(|f| f.name.clone()).chain(self.extra_folders.iter().cloned()).chain(songs.iter().map(|s| s.folder.clone()));
        for n in names {
            if !out.iter().any(|o| same_folder(o, &n)) {
                out.push(n);
            }
        }
        out.sort_by_key(|n| (!n.is_empty(), n.to_lowercase()));
        out
    }

    fn folder_label(&self, name: &str) -> String {
        if name.is_empty() { self.t("(main folder of the USB)").into() } else { name.to_string() }
    }

    fn check_folder_name(&self, name: &str, all: &[String], except: Option<&str>) -> Result<String, &'static str> {
        let name = name.trim();
        if name.is_empty() {
            return Err(self.t("Type a folder name first."));
        }
        if all.iter().any(|f| except.is_none_or(|e| !same_folder(e, f)) && same_folder(f, name)) {
            return Err(self.t("There's already a folder with that name."));
        }
        Ok(name.to_string())
    }

    fn add_links(&mut self, text: &str) {
        let mut sh = self.shared.lock().unwrap();
        for url in text.split_whitespace().filter(|w| w.starts_with("http://") || w.starts_with("https://")) {
            sh.songs.push(Song {
                uid: next_uid(),
                url: url.to_string(),
                id: None,
                title: url.to_string(),
                duration: None,
                file: None,
                status: Status::Resolving,
                local: false,
                folder: self.current.clone(),
            });
        }
    }

    /// Add audio files from the user's computer (file picker or drag and drop).
    fn add_files(shared: &Arc<Mutex<Shared>>, ctx: &egui::Context, folder: String, paths: Vec<PathBuf>) {
        let paths: Vec<PathBuf> = paths.into_iter().filter(|p| download::is_audio_file(p)).collect();
        if paths.is_empty() {
            return;
        }
        let mut added = Vec::new();
        {
            let mut sh = shared.lock().unwrap();
            for p in paths {
                let uid = next_uid();
                let title = usbfs::title_of(&p);
                let guess = std::fs::metadata(&p).map(|m| m.len() as f64 / MP3_BYTES_PER_SEC).ok();
                // Held as "Downloading" until FFprobe has measured it, then saved to the drive.
                sh.songs.push(Song { uid, url: String::new(), id: None, title, duration: guess, file: Some(p.clone()), status: Status::Downloading(1.0), local: true, folder: folder.clone() });
                added.push((uid, p));
            }
        }
        let (shared, ctx) = (shared.clone(), ctx.clone());
        std::thread::spawn(move || {
            let tools = tools::locate().ok();
            for (uid, p) in added {
                let d = tools.as_ref().and_then(|t| download::duration(t, &p));
                if let Some(s) = shared.lock().unwrap().songs.iter_mut().find(|s| s.uid == uid) {
                    match d {
                        Some(d) => {
                            s.duration = Some(d);
                            s.status = Status::Ready;
                        }
                        None => s.status = Status::Failed("Can't read this file".into()),
                    }
                }
                ctx.request_repaint();
            }
        });
    }

    fn pick_files(&self, ctx: &egui::Context) {
        let (shared, ctx, folder) = (self.shared.clone(), ctx.clone(), self.current.clone());
        std::thread::spawn(move || {
            if let Some(files) = rfd::FileDialog::new().add_filter("Music", download::AUDIO_EXTS).set_title("Add MP3 files").pick_files() {
                App::add_files(&shared, &ctx, folder, files);
                ctx.request_repaint();
            }
        });
    }

    fn notify(&mut self, ctx: &egui::Context, msg: String) {
        self.alert = Some(msg);
        unsafe {
            let _ = windows::Win32::System::Diagnostics::Debug::MessageBeep(windows::Win32::UI::WindowsAndMessaging::MB_ICONWARNING);
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Critical));
    }

    fn send(&self, cmd: Cmd) {
        let _ = self.cmds.send(cmd);
    }
}

fn start_setup(shared: Arc<Mutex<Shared>>, ctx: egui::Context, lang: Lang) {
    {
        let mut sh = shared.lock().unwrap();
        sh.setup_err = None;
        sh.setup_msg = Some(tr(lang, "Getting ready…").into());
    }
    std::thread::spawn(move || {
        let status = |m: String| {
            shared.lock().unwrap().setup_msg = Some(m);
            ctx.request_repaint();
        };
        let r = tools::setup(lang, &status);
        let mut sh = shared.lock().unwrap();
        sh.setup_msg = None;
        sh.setup_err = r.err();
        ctx.request_repaint();
    });
}

/// The only thread that writes to the USB drive: saves finished downloads into
/// their folders, carries out moves/renames/deletes, and re-reads the drive.
fn usb_worker(shared: Arc<Mutex<Shared>>, rx: Receiver<Cmd>, ctx: egui::Context, even: Arc<AtomicBool>, lang: Lang) {
    let mut last_letter: Option<String> = None;
    let mut last_scan = Instant::now();
    let busy = |m: Option<String>| {
        shared.lock().unwrap().usb_busy = m;
        ctx.request_repaint();
    };
    let report = |ok: bool, m: String| {
        shared.lock().unwrap().usb_msg = Some((ok, m));
        ctx.request_repaint();
    };
    loop {
        let drive = shared.lock().unwrap().drive.clone();
        let mut rescan = false;
        let letter = drive.as_ref().map(|d| d.letter.clone());
        if letter != last_letter {
            last_letter = letter;
            let downloading = shared.lock().unwrap().songs.iter().any(|s| matches!(s.status, Status::Downloading(p) if (0.0..1.0).contains(&p)));
            if let (Some(d), false) = (&drive, downloading) {
                usbfs::clean_partials(&d.root());
            }
            rescan = true;
        }

        while let Ok(cmd) = rx.try_recv() {
            let Some(d) = &drive else { continue };
            let root = d.root();
            busy(Some(tr(lang, "Updating the USB drive…").into()));
            let r = match cmd {
                Cmd::Reorder(files) => usbfs::reorder(&files),
                Cmd::Delete(files) => usbfs::delete_songs(&files),
                Cmd::CreateFolder(name) => std::fs::create_dir_all(usbfs::folder_dir(&root, &name)).map_err(|e| e.to_string()),
                Cmd::RenameFolder(a, b) => usbfs::rename_folder(&root, &a, &b),
                Cmd::DeleteFolder(name) => usbfs::delete_folder(&root, &name),
                Cmd::Rescan => Ok(()),
                Cmd::Eject => {
                    busy(Some(tr(lang, "Ejecting the USB drive…").into()));
                    if drives::eject(&d.letter) {
                        report(true, tr(lang, "The USB drive was ejected. You can unplug it now.").into());
                    } else {
                        report(false, tr(lang, "Couldn't eject the USB drive: close any window showing it, then try again.").into());
                    }
                    Ok(())
                }
            };
            if let Err(e) = r {
                report(false, e);
            }
            rescan = true;
        }

        // Save the next downloaded song straight into its folder on the drive.
        if let (Some(d), Ok(tools)) = (&drive, tools::locate()) {
            let job = {
                let mut sh = shared.lock().unwrap();
                sh.songs.iter_mut().find(|s| s.status == Status::Ready).map(|s| {
                    s.status = Status::Saving;
                    s.clone()
                })
            };
            if let Some(song) = job {
                busy(Some(tr(lang, "Saving to {drive} {folder}: {title}").replace("{drive}", &d.letter).replace("{folder}", &song.folder).replace("{title}", &song.title)));
                let r = usbfs::save_song(&tools, song.file.as_ref().unwrap(), &d.root(), &song.folder, &song.title, even.load(Ordering::Relaxed));
                let mut sh = shared.lock().unwrap();
                match r {
                    Ok(_) => {
                        sh.songs.retain(|s| s.uid != song.uid);
                        if !song.local {
                            // It's on the stick now; no need to keep the PC copy.
                            let _ = std::fs::remove_file(song.file.as_ref().unwrap());
                        }
                    }
                    Err(e) => {
                        if let Some(s) = sh.songs.iter_mut().find(|s| s.uid == song.uid) {
                            // The drive was pulled out: keep the song and try again on the next drive.
                            s.status = if d.root().is_dir() { Status::Failed(e) } else { Status::Ready };
                        }
                    }
                }
                drop(sh);
                rescan = true;
            }
        }

        // Also notice changes made in File Explorer.
        if rescan || last_scan.elapsed() > Duration::from_secs(8) {
            let usb = drive.as_ref().map(|d| usbfs::scan(&d.root())).unwrap_or_default();
            let mut sh = shared.lock().unwrap();
            if sh.usb != usb || sh.usb_letter != last_letter {
                sh.usb = usb;
                sh.usb_letter = last_letter.clone();
                ctx.request_repaint();
            }
            drop(sh);
            last_scan = Instant::now();
        }
        if shared.lock().unwrap().usb_busy.is_some() {
            busy(None);
        }
        if !rescan {
            std::thread::sleep(Duration::from_millis(300));
        }
    }
}

/// Looks up links, then downloads each song straight into its folder on the USB drive.
fn download_worker(shared: Arc<Mutex<Shared>>, ctx: egui::Context, cmds: Sender<Cmd>, even: Arc<AtomicBool>) {
    loop {
        let tools = match tools::locate() {
            Ok(t) => t,
            Err(_) => {
                std::thread::sleep(Duration::from_millis(500)); // still setting up
                continue;
            }
        };
        let job = {
            let mut sh = shared.lock().unwrap();
            // Songs only download once a USB drive has been chosen: they go straight onto it.
            let root = sh.drive.as_ref().map(|d| d.root());
            let pick = sh
                .songs
                .iter()
                .position(|s| s.status == Status::Resolving)
                .map(|i| (i, true))
                .or_else(|| root.as_ref().and_then(|_| sh.songs.iter().position(|s| s.status == Status::Queued)).map(|i| (i, false)));
            pick.map(|(i, resolving)| {
                sh.songs[i].status = Status::Downloading(if resolving { -1.0 } else { 0.0 });
                let song = sh.songs[i].clone();
                // Hand out the next track number in that folder.
                let slot = root.filter(|_| !resolving).map(|root| {
                    let dir = usbfs::folder_dir(&root, &song.folder);
                    let n = usbfs::next_number(&dir).max(sh.reserved.get(&dir).map_or(0, |n| n + 1));
                    sh.reserved.insert(dir, n);
                    (root, n)
                });
                (song, resolving, slot)
            })
        };
        let Some((song, resolving, slot)) = job else {
            std::thread::sleep(Duration::from_millis(250));
            continue;
        };
        let update = |f: &dyn Fn(&mut Song)| {
            if let Some(s) = shared.lock().unwrap().songs.iter_mut().find(|s| s.uid == song.uid) {
                f(s);
            }
            ctx.request_repaint();
        };

        if resolving {
            match download::resolve(&tools, &song.url) {
                Ok(infos) => {
                    let mut sh = shared.lock().unwrap();
                    if let Some(pos) = sh.songs.iter().position(|s| s.uid == song.uid) {
                        let folder = sh.songs[pos].folder.clone(); // may have been moved meanwhile
                        let new: Vec<Song> = infos
                            .into_iter()
                            .map(|info| {
                                let file = download::existing_mp3(&info.id);
                                Song {
                                    uid: next_uid(),
                                    url: song.url.clone(),
                                    status: if file.is_some() { Status::Ready } else { Status::Queued },
                                    file,
                                    id: Some(info.id),
                                    title: info.title,
                                    duration: info.duration,
                                    local: false,
                                    folder: folder.clone(),
                                }
                            })
                            .collect();
                        sh.songs.splice(pos..=pos, new);
                    }
                    ctx.request_repaint();
                }
                Err(e) => update(&|s| s.status = Status::Failed(e.clone())),
            }
        } else if let Some((root, n)) = slot {
            let id = song.id.clone().unwrap_or_default();
            let r = usbfs::download_song(&tools, &id, &song.title, &root, &song.folder, n, even.load(Ordering::Relaxed), |p| update(&|s| s.status = Status::Downloading(p.min(0.99))));
            match r {
                Ok(_) => {
                    shared.lock().unwrap().songs.retain(|s| s.uid != song.uid);
                    let _ = cmds.send(Cmd::Rescan);
                    ctx.request_repaint();
                }
                // The drive was pulled out: start the song again on the next drive.
                Err(_) if !root.is_dir() => update(&|s| s.status = Status::Queued),
                Err(e) => update(&|s| s.status = Status::Failed(e.clone())),
            }
        }
    }
}

fn fmt_secs(s: f64) -> String {
    let s = s.round() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

fn fmt_bytes(b: f64) -> String {
    let b = b.max(0.0); // an empty sum of f64 is -0.0, shown as "-0 MB"
    if b >= 1e9 { format!("{:.2} GB", b / 1073741824.0) } else { format!("{:.0} MB", b / 1048576.0) }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Keep a USB drive selected while one is plugged in, and tell the USB worker.
        let usb_drives = self.shared.lock().unwrap().drives.clone();
        if self.drive.is_some() && !self.drive.as_ref().is_some_and(|d| usb_drives.iter().any(|u| &u.letter == d)) {
            self.drive = None; // unplugged: choose again
            self.selected.clear();
        }
        let drive = self.drive.as_ref().and_then(|d| usb_drives.iter().find(|u| &u.letter == d)).cloned();
        let (songs, usb, setup_msg, setup_err, usb_busy, usb_msg) = {
            let mut sh = self.shared.lock().unwrap();
            if sh.drive != drive {
                sh.drive = drive.clone();
            }
            // Show the drive's contents only once they've been read for this drive.
            let usb = if sh.usb_letter == self.drive { sh.usb.clone() } else { Vec::new() };
            (sh.songs.clone(), usb, sh.setup_msg.clone(), sh.setup_err.clone(), sh.usb_busy.clone(), sh.usb_msg.clone())
        };
        self.save_library(&songs);
        if drive.is_none() {
            self.choose_drive(ctx, &usb_drives, &songs, setup_msg, setup_err);
            ctx.request_repaint_after(Duration::from_millis(700));
            return;
        }
        let folders = self.all_folders(&usb, &songs);
        if !folders.iter().any(|f| same_folder(f, &self.current)) {
            self.current = folders.first().cloned().unwrap_or_default();
        }

        // Space check: songs still to save vs free space on the drive.
        let need: f64 = songs.iter().filter(|s| !matches!(s.status, Status::Failed(_))).map(|s| s.usb_bytes(self.even_volume)).sum();
        let full = drive.as_ref().is_some_and(|d| need > d.free as f64);
        if full && !self.was_full {
            let d = drive.as_ref().unwrap();
            let msg = tr(self.lang, "The songs need {need}, but the USB drive {drive} only has {free} free.\n\nRemove some songs, or use a bigger USB drive.")
                .replace("{need}", &fmt_bytes(need))
                .replace("{drive}", &d.letter)
                .replace("{free}", &fmt_bytes(d.free as f64));
            self.notify(ctx, msg);
        }
        self.was_full = full;

        if let Some(msg) = self.alert.clone() {
            let mut close = false;
            egui::Window::new(th(self.t("💾 USB drive is full!"))).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.label(thx(msg, 17.0, egui::Color32::PLACEHOLDER));
                ui.add_space(8.0);
                if ui.button(th(self.t("OK"))).clicked() {
                    close = true;
                }
            });
            if close {
                self.alert = None;
            }
        }
        self.confirm_window(ctx);

        egui::TopBottomPanel::top("head").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add(egui::Image::new(&self.logo).fit_to_exact_size(egui::vec2(56.0, 56.0)));
                ui.vertical(|ui| {
                    ui.heading(egui::RichText::new("Puirkle USB Music").size(26.0).strong());
                    ui.label(th(self.t("Paste YouTube links: each song is saved straight into a folder on your USB drive, ready for the car.")));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                    let other = if self.lang == Lang::En { "🌐 ไทย" } else { "🌐 English" };
                    if ui.button(other).clicked() {
                        self.lang = if self.lang == Lang::En { Lang::Th } else { Lang::En };
                        self.save_settings();
                    }
                });
            });
            if let Some(msg) = &setup_msg {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(th(msg));
                });
            } else if let Some(err) = &setup_err {
                ui.horizontal(|ui| {
                    ui.colored_label(ui.visuals().error_fg_color, format!("⚠ {err}"));
                    if ui.button(th(self.t("↻ Try again"))).clicked() {
                        start_setup(self.shared.clone(), ctx.clone(), self.lang);
                    }
                });
            }
            ui.add_space(4.0);
        });

        egui::TopBottomPanel::bottom("usb").show(ctx, |ui| {
            ui.add_space(8.0);
            self.usb_panel(ui, &songs, &usb, &usb_drives, drive.as_ref(), need, usb_busy, usb_msg);
            ui.add_space(8.0);
        });

        let mut acts: Vec<Act> = Vec::new();
        egui::SidePanel::left("folders").resizable(false).exact_width(260.0).show(ctx, |ui| {
            self.folder_panel(ui, &folders, &usb, &songs, &mut acts);
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            let folder = self.folder_label(&self.current);
            ui.horizontal(|ui| {
                let edit = ui.add(
                    egui::TextEdit::multiline(&mut self.input)
                        .hint_text(th(tr(self.lang, "Paste YouTube links here (one or many, playlists work too)")))
                        .desired_rows(2)
                        .desired_width(ui.available_width() - 100.0),
                );
                let pasted = edit.changed() && ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Paste(_))));
                let enter = edit.has_focus() && ctx.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
                if (ui.add_sized([90.0, 40.0], egui::Button::new(th(tr(self.lang, "➕ Add")))).clicked() || pasted || enter) && self.input.contains("http") {
                    let text = std::mem::take(&mut self.input);
                    self.add_links(&text);
                }
            });
            ui.horizontal(|ui| {
                ui.label(thc(tr(self.lang, "New songs go into 📁 {folder}").replace("{folder}", &folder), GREEN));
                ui.separator();
                if ui.button(th(tr(self.lang, "🎵 Add MP3 files…"))).on_hover_text(th(tr(self.lang, "Add songs from your computer. You can also drag files onto this window."))).clicked() {
                    self.pick_files(ctx);
                }
                ui.label(th(tr(self.lang, "or drag MP3 files here")));
            });
            let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
            if !dropped.is_empty() {
                App::add_files(&self.shared, ctx, self.current.clone(), dropped);
            }
            ui.add_space(6.0);
            self.song_list(ui, &usb, &songs, drive.is_some(), &mut acts);
        });

        self.apply(acts, &folders, &usb, &songs);

        if songs.iter().any(Song::busy) || setup_msg.is_some() {
            ctx.request_repaint_after(Duration::from_millis(300));
        } else {
            ctx.request_repaint_after(Duration::from_secs(2));
        }
    }
}

impl App {
    fn folder_panel(&mut self, ui: &mut egui::Ui, folders: &[String], usb: &[UsbFolder], songs: &[Song], acts: &mut Vec<Act>) {
        let l = self.lang;
        ui.add_space(6.0);
        ui.label(thx(tr(l, "📁 Folders on the USB"), 18.0, egui::Color32::PLACEHOLDER));
        ui.label(thc(tr(l, "Folders already on the drive show up here too."), ui.visuals().weak_text_color()));
        ui.add_space(6.0);

        let mut rename_done: Option<(String, String)> = None;
        egui::ScrollArea::vertical().max_height(ui.available_height() - 90.0).auto_shrink([false, true]).show(ui, |ui| {
            for f in folders {
                let on_usb = usb.iter().find(|u| same_folder(&u.name, f)).map_or(0, |u| u.songs.len());
                let waiting = songs.iter().filter(|s| same_folder(&s.folder, f)).count();
                if let Some((old, text)) = &mut self.renaming {
                    if same_folder(old, f) {
                        ui.horizontal(|ui| {
                            let r = ui.add(egui::TextEdit::singleline(text).desired_width(160.0));
                            r.request_focus();
                            if ui.small_button("✔").clicked() || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                                rename_done = Some((f.clone(), text.clone()));
                            }
                            if ui.small_button("✖").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                                rename_done = Some((f.clone(), String::new()));
                            }
                        });
                        continue;
                    }
                }
                ui.horizontal(|ui| {
                    let count = if waiting > 0 { format!("{on_usb} +{waiting}") } else { on_usb.to_string() };
                    let label = format!("📁 {}  ({count})", self.folder_label(f));
                    let sel = same_folder(&self.current, f);
                    if ui.add(egui::SelectableLabel::new(sel, th(label))).clicked() {
                        acts.push(Act::Select(f.clone()));
                    }
                    if on_usb + waiting > MAX_FILES_PER_FOLDER {
                        ui.label(thc("⚠", ui.visuals().warn_fg_color)).on_hover_text(th(tr(l, "More than 255 songs: many car stereos stop reading a folder after 255 files. Split it into two folders.")));
                    }
                    if sel && !f.is_empty() {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("🗑").on_hover_text(th(tr(l, "Delete folder"))).clicked() {
                                acts.push(Act::AskDeleteFolder(f.clone()));
                            }
                            if ui.small_button("✏").on_hover_text(th(tr(l, "Rename folder"))).clicked() {
                                acts.push(Act::StartRename(f.clone()));
                            }
                        });
                    }
                });
            }
        });

        ui.separator();
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut self.new_folder).hint_text(th(tr(l, "New folder name"))).desired_width(160.0));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui.button(th(tr(l, "➕ Folder"))).clicked() || enter {
                match self.check_folder_name(&self.new_folder, folders, None) {
                    Ok(name) => {
                        self.extra_folders.push(name.clone());
                        self.send(Cmd::CreateFolder(name.clone()));
                        self.current = name;
                        self.new_folder.clear();
                        self.note = None;
                    }
                    Err(e) => self.note = Some(e.into()),
                }
            }
        });
        if let Some(note) = &self.note {
            ui.label(thc(note, ui.visuals().warn_fg_color));
        }

        if let Some((old, new)) = rename_done {
            if new.is_empty() {
                self.renaming = None;
            } else {
                match self.check_folder_name(&new, folders, Some(&old)) {
                    Ok(new) => {
                        self.send(Cmd::RenameFolder(old.clone(), new.clone()));
                        for f in self.extra_folders.iter_mut().filter(|f| same_folder(f, &old)) {
                            *f = new.clone();
                        }
                        if !self.extra_folders.iter().any(|f| same_folder(f, &new)) {
                            self.extra_folders.push(new.clone());
                        }
                        for s in self.shared.lock().unwrap().songs.iter_mut().filter(|s| same_folder(&s.folder, &old)) {
                            s.folder = new.clone();
                        }
                        if same_folder(&self.current, &old) {
                            self.current = new;
                        }
                        self.renaming = None;
                        self.note = None;
                        self.selected.clear();
                    }
                    Err(e) => self.note = Some(e.into()),
                }
            }
        }
    }

    fn confirm_window(&mut self, ctx: &egui::Context) {
        let Some(c) = &self.confirm else { return };
        let mut answer = None;
        egui::Window::new(th(self.t("Delete?"))).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.label(thx(c.text.clone(), 17.0, egui::Color32::PLACEHOLDER));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(th(self.t("🗑 Delete"))).clicked() {
                    answer = Some(true);
                }
                if ui.button(th(self.t("Cancel"))).clicked() {
                    answer = Some(false);
                }
            });
        });
        let Some(yes) = answer else { return };
        let c = self.confirm.take().unwrap();
        if yes {
            for cmd in c.cmds {
                self.send(cmd);
            }
            self.shared.lock().unwrap().songs.retain(|s| !c.drop_pending.contains(&s.uid));
            if let Some(f) = c.drop_folder {
                self.shared.lock().unwrap().songs.retain(|s| !same_folder(&s.folder, &f));
                self.extra_folders.retain(|e| !same_folder(e, &f));
                if self.extra_folders.is_empty() {
                    self.extra_folders.push(self.t("Music").into());
                }
            }
            self.selected.clear();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn song_list(&mut self, ui: &mut egui::Ui, usb: &[UsbFolder], songs: &[Song], has_drive: bool, acts: &mut Vec<Act>) {
        let l = self.lang;
        let on_usb: Vec<UsbSong> = usb.iter().find(|u| same_folder(&u.name, &self.current)).map(|u| u.songs.clone()).unwrap_or_default();
        let pending: Vec<&Song> = songs.iter().filter(|s| same_folder(&s.folder, &self.current)).collect();
        let keys: Vec<Key> = on_usb.iter().map(|s| Key::File(s.path.clone())).chain(pending.iter().map(|s| Key::Pending(s.uid))).collect();
        self.selected.retain(|k| keys.contains(k));
        if keys.is_empty() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| ui.label(thx(self.t("This folder is empty. Paste a link above 🎵"), 18.0, ui.visuals().weak_text_color())));
            return;
        }

        ui.horizontal(|ui| {
            let mut all = self.selected.len() == keys.len();
            if ui.checkbox(&mut all, th(tr(l, "Select all"))).changed() {
                self.selected = if all { keys.iter().cloned().collect() } else { HashSet::new() };
            }
            if !self.selected.is_empty() {
                ui.label(th(tr(l, "{n} selected").replace("{n}", &self.selected.len().to_string())));
                if ui.button(th(tr(l, "🗑 Delete"))).clicked() {
                    acts.push(Act::Delete(self.selected.iter().cloned().collect()));
                }
            }
        });
        ui.add_space(4.0);

        let check = |sel: &mut HashSet<Key>, ui: &mut egui::Ui, k: Key| {
            let mut on = sel.contains(&k);
            if ui.checkbox(&mut on, "").changed() {
                if on {
                    sel.insert(k);
                } else {
                    sel.remove(&k);
                }
            }
        };
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            egui::Grid::new("songs").striped(true).num_columns(6).spacing([10.0, 6.0]).show(ui, |ui| {
                // Songs already on the drive, in the order the car plays them.
                for (i, s) in on_usb.iter().enumerate() {
                    check(&mut self.selected, ui, Key::File(s.path.clone()));
                    ui.label(format!("{}.", i + 1));
                    let title: String = s.title.chars().take(55).collect();
                    ui.label(th(title)).on_hover_text(th(s.path.display().to_string()));
                    ui.label(fmt_bytes(s.size as f64));
                    ui.label(thc(tr(l, "💾 On USB"), GREEN));
                    ui.horizontal(|ui| {
                        if i > 0 && ui.small_button("⬆").on_hover_text(th(tr(l, "Move up"))).clicked() {
                            acts.push(Act::Up(s.path.clone()));
                        }
                        if i + 1 < on_usb.len() && ui.small_button("⬇").on_hover_text(th(tr(l, "Move down"))).clicked() {
                            acts.push(Act::Down(s.path.clone()));
                        }
                        if ui.small_button("🗑").on_hover_text(th(tr(l, "Delete from the USB drive"))).clicked() {
                            acts.push(Act::Delete(vec![Key::File(s.path.clone())]));
                        }
                    });
                    ui.end_row();
                }
                // Songs on their way to the drive.
                for (i, s) in pending.iter().enumerate() {
                    check(&mut self.selected, ui, Key::Pending(s.uid));
                    ui.label(format!("{}.", on_usb.len() + i + 1));
                    let title: String = s.title.chars().take(55).collect();
                    ui.label(th(title)).on_hover_text(th(&s.title));
                    ui.label(s.duration.map(fmt_secs).unwrap_or_default());
                    match &s.status {
                        Status::Resolving | Status::Queued => {
                            ui.label(th(tr(l, "⏳ Waiting")));
                        }
                        Status::Downloading(p) if *p < 0.0 => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(th(tr(l, "Finding…")));
                            });
                        }
                        Status::Downloading(p) if s.local => {
                            let _ = p;
                            ui.spinner();
                        }
                        Status::Downloading(p) => {
                            let text = if *p >= 0.9 { tr(l, "Making MP3 on USB…").to_string() } else { format!("{:.0}%", p * 100.0) };
                            ui.add(egui::ProgressBar::new(*p).desired_width(150.0).text(th(text)));
                        }
                        Status::Ready if !has_drive => {
                            ui.label(thc(tr(l, "🔌 Waiting for USB"), ui.visuals().warn_fg_color)).on_hover_text(th(tr(l, "Downloaded. It's saved to the USB drive as soon as you plug one in.")));
                        }
                        Status::Ready | Status::Saving => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(th(tr(l, "Saving to USB…")));
                            });
                        }
                        Status::Failed(e) => {
                            ui.label(thc(tr(l, "✖ Failed"), ui.visuals().error_fg_color)).on_hover_text(e);
                        }
                    }
                    ui.horizontal(|ui| {
                        if s.status != Status::Saving && ui.small_button("🗑").on_hover_text(th(tr(l, "Remove"))).clicked() {
                            acts.push(Act::Delete(vec![Key::Pending(s.uid)]));
                        }
                        if let Status::Failed(_) = s.status {
                            if ui.small_button("↻").on_hover_text(th(tr(l, "Retry"))).clicked() {
                                acts.push(Act::Retry(s.uid));
                            }
                        }
                    });
                    ui.end_row();
                }
            });
        });
    }

    /// Carry out what was clicked this frame.
    fn apply(&mut self, acts: Vec<Act>, folders: &[String], usb: &[UsbFolder], songs: &[Song]) {
        let files_of = |name: &str| -> Vec<PathBuf> { usb.iter().find(|u| same_folder(&u.name, name)).map(|u| u.songs.iter().map(|s| s.path.clone()).collect()).unwrap_or_default() };
        // Which Up/Down entries are "up" (the match below moves the path out).
        let ups: Vec<bool> = acts.iter().filter(|a| matches!(a, Act::Up(_) | Act::Down(_))).map(|a| matches!(a, Act::Up(_))).collect();
        let mut up_flags = ups.into_iter();
        for act in acts {
            match act {
                Act::Select(f) => {
                    self.current = f;
                    self.selected.clear();
                }
                Act::StartRename(f) => self.renaming = Some((f.clone(), f)),
                Act::AskDeleteFolder(f) => {
                    let n = files_of(&f).len();
                    let waiting = songs.iter().filter(|s| same_folder(&s.folder, &f)).count();
                    if n + waiting == 0 {
                        self.send(Cmd::DeleteFolder(f.clone()));
                        self.extra_folders.retain(|e| !same_folder(e, &f));
                        if self.extra_folders.is_empty() && folders.len() <= 1 {
                            self.extra_folders.push(self.t("Music").into());
                        }
                    } else {
                        self.confirm = Some(Confirm {
                            text: tr(self.lang, "Delete 📁 {name}?\n\n{n} songs on the USB drive will be deleted. Other files in the folder are kept.")
                                .replace("{name}", &f)
                                .replace("{n}", &n.to_string()),
                            cmds: vec![Cmd::DeleteFolder(f.clone())],
                            drop_pending: vec![],
                            drop_folder: Some(f),
                        });
                    }
                }
                Act::Up(p) | Act::Down(p) => {
                    let up = up_flags.next().unwrap_or(false);
                    let mut files = files_of(&self.current);
                    if let Some(i) = files.iter().position(|f| *f == p) {
                        let j = if up { i.checked_sub(1) } else { (i + 1 < files.len()).then_some(i + 1) };
                        if let Some(j) = j {
                            files.swap(i, j);
                            self.send(Cmd::Reorder(files));
                        }
                    }
                }
                Act::Delete(keys) => {
                    let files: Vec<PathBuf> = keys.iter().filter_map(|k| if let Key::File(p) = k { Some(p.clone()) } else { None }).collect();
                    let pending: Vec<u64> = keys.iter().filter_map(|k| if let Key::Pending(u) = k { Some(*u) } else { None }).collect();
                    if files.is_empty() {
                        self.shared.lock().unwrap().songs.retain(|s| !pending.contains(&s.uid) || s.status == Status::Saving);
                        self.selected.clear();
                    } else {
                        self.confirm = Some(Confirm {
                            text: tr(self.lang, "Delete {n} songs from the USB drive? This can't be undone.").replace("{n}", &files.len().to_string()),
                            cmds: vec![Cmd::Delete(files)],
                            drop_pending: pending,
                            drop_folder: None,
                        });
                    }
                }
                Act::Retry(uid) => {
                    if let Some(s) = self.shared.lock().unwrap().songs.iter_mut().find(|s| s.uid == uid) {
                        s.status = if s.file.as_ref().is_some_and(|f| f.is_file()) {
                            Status::Ready
                        } else if s.id.is_some() {
                            Status::Queued
                        } else {
                            Status::Resolving
                        };
                    }
                }
            }
        }
    }

    /// First screen: pick the USB flash drive the songs go onto.
    fn choose_drive(&mut self, ctx: &egui::Context, drives: &[UsbDrive], songs: &[Song], setup_msg: Option<String>, setup_err: Option<String>) {
        let l = self.lang;
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                let other = if self.lang == Lang::En { "🌐 ไทย" } else { "🌐 English" };
                if ui.button(other).clicked() {
                    self.lang = if self.lang == Lang::En { Lang::Th } else { Lang::En };
                    self.save_settings();
                }
            });
            ui.vertical_centered(|ui| {
                ui.add(egui::Image::new(&self.logo).fit_to_exact_size(egui::vec2(96.0, 96.0)));
                ui.heading(egui::RichText::new("Puirkle USB Music").size(28.0).strong());
                ui.add_space(14.0);
                if drives.is_empty() {
                    ui.label(thx(tr(l, "🔌 Plug in a USB flash drive"), 22.0, egui::Color32::PLACEHOLDER));
                    ui.add_space(6.0);
                    ui.spinner();
                    ui.label(th(tr(l, "It shows up here as soon as Windows finds it.")));
                } else {
                    ui.label(thx(tr(l, "Choose the USB flash drive to put songs on:"), 22.0, egui::Color32::PLACEHOLDER));
                    ui.add_space(10.0);
                    for d in drives {
                        let label = if d.label.is_empty() { tr(l, "USB drive").to_string() } else { d.label.clone() };
                        let text = format!("💾  {}  {label}\n{}  ·  {} free of {}", d.letter, d.fs, fmt_bytes(d.free as f64), fmt_bytes(d.total as f64));
                        if ui.add_sized([420.0, 64.0], egui::Button::new(thx(text, 18.0, egui::Color32::PLACEHOLDER))).clicked() {
                            self.drive = Some(d.letter.clone());
                            self.selected.clear();
                        }
                        ui.add_space(6.0);
                    }
                }
                let waiting = songs.iter().filter(|s| !matches!(s.status, Status::Failed(_))).count();
                if waiting > 0 {
                    ui.add_space(10.0);
                    ui.label(thc(tr(l, "{n} songs are waiting to go onto the drive.").replace("{n}", &waiting.to_string()), ui.visuals().warn_fg_color));
                }
                ui.add_space(10.0);
                if let Some(m) = setup_msg {
                    ui.spinner();
                    ui.label(th(m));
                } else if let Some(e) = setup_err {
                    ui.colored_label(ui.visuals().error_fg_color, format!("⚠ {e}"));
                }
            });
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn usb_panel(&mut self, ui: &mut egui::Ui, songs: &[Song], usb: &[UsbFolder], drives: &[UsbDrive], drive: Option<&UsbDrive>, need: f64, busy: Option<String>, msg: Option<(bool, String)>) {
        let l = self.lang;
        let warn = ui.visuals().warn_fg_color;
        let error = ui.visuals().error_fg_color;

        ui.horizontal(|ui| {
            ui.label(th(tr(l, "USB drive:")));
            if drives.is_empty() {
                ui.label(thc(tr(l, "Plug in a USB flash drive."), warn));
            } else {
                let name = |d: &UsbDrive| {
                    let label = if d.label.is_empty() { tr(l, "USB drive").to_string() } else { d.label.clone() };
                    format!("{} {label}  ({}, {} free of {})", d.letter, d.fs, fmt_bytes(d.free as f64), fmt_bytes(d.total as f64))
                };
                let writing = songs.iter().any(|s| s.status == Status::Saving || matches!(s.status, Status::Downloading(p) if (0.0..1.0).contains(&p)));
                ui.label(thx(format!("💾 {}", drive.map(name).unwrap_or_default()), 16.0, GREEN));
                if ui.add_enabled(!writing, egui::Button::new(th(tr(l, "🔁 Change drive")))).on_hover_text(th(tr(l, "Put the songs on a different USB drive"))).clicked() {
                    self.drive = None;
                    self.selected.clear();
                }
                if let Some(d) = drive {
                    if ui.button(th(tr(l, "📂 Open USB"))).clicked() {
                        let _ = std::process::Command::new("explorer").arg(d.root()).spawn();
                    }
                    if ui.button("⟳").on_hover_text(th(tr(l, "Read the USB drive again"))).clicked() {
                        self.send(Cmd::Rescan);
                    }
                    if ui.add_enabled(!writing, egui::Button::new(th(tr(l, "⏏ Eject")))).on_hover_text(th(tr(l, "Safely remove the USB drive"))).clicked() {
                        self.send(Cmd::Eject);
                    }
                }
            }
        });
        if let Some(d) = drive.filter(|d| !d.car_safe()) {
            ui.label(thc(
                tr(l, "⚠ This USB drive is {fs}. Many car stereos only read FAT32. To change it: File Explorer → right-click the drive → Format → FAT32 (this erases the drive).").replace("{fs}", &d.fs),
                warn,
            ));
        }

        // Space on the drive: what's used now, plus what's still to come.
        let on_usb: usize = usb.iter().map(|f| f.songs.len()).sum();
        let pending = songs.iter().filter(|s| !matches!(s.status, Status::Failed(_))).count();
        ui.horizontal(|ui| {
            ui.label(th(tr(l, "{n} songs on the USB, {m} on the way").replace("{n}", &on_usb.to_string()).replace("{m}", &pending.to_string())));
            if let Some(d) = drive {
                let used = d.total.saturating_sub(d.free) as f64;
                let ratio = ((used + need) / d.total.max(1) as f64) as f32;
                let fill = if need > d.free as f64 {
                    error
                } else if ratio >= 0.9 {
                    warn
                } else {
                    ui.visuals().selection.bg_fill
                };
                let text = tr(l, "{free} free · songs on the way need {need}").replace("{free}", &fmt_bytes(d.free as f64)).replace("{need}", &fmt_bytes(need));
                ui.add(egui::ProgressBar::new(ratio.min(1.0)).text(th(text)).fill(fill).desired_width(ui.available_width()));
            }
        });
        if drive.is_some_and(|d| need > d.free as f64) {
            ui.label(thc(tr(l, "⛔ Not enough space on the USB drive. Remove some songs or use a bigger drive."), error));
        }

        let before = self.even_volume;
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.even_volume, th(tr(l, "Even volume"))).on_hover_text(th(tr(l, "Every song plays at the same loudness, so you don't have to touch the volume while driving.")));
        });
        if before != self.even_volume {
            self.save_settings();
        }

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if let Some(b) = busy {
                ui.spinner();
                ui.label(th(b));
            } else if let Some((ok, m)) = msg {
                ui.label(thc(m, if ok { GREEN } else { error }));
            } else if drive.is_none() && pending > 0 {
                ui.label(thc(tr(l, "🔌 Plug in a USB drive: {n} songs will be saved to it automatically.").replace("{n}", &pending.to_string()), warn));
            } else if drive.is_some() && pending == 0 && on_usb > 0 {
                ui.label(thc(tr(l, "✔ All songs are on the USB drive. Press ⏏ Eject before unplugging it."), GREEN));
            } else if drive.is_some() {
                ui.label(th(tr(l, "Songs download straight into their folder on the USB drive.")));
            }
        });
    }
}

fn main() -> eframe::Result {
    let (rgba, w, h) = decode_icon();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1000.0, 560.0])
            .with_min_inner_size([800.0, 460.0])
            .with_title("Puirkle USB Music")
            .with_icon(egui::IconData { rgba, width: w, height: h }),
        ..Default::default()
    };
    eframe::run_native("Puirkle USB Music", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(secs: f64, local_file: Option<&str>) -> Song {
        Song {
            uid: next_uid(),
            url: String::new(),
            id: None,
            title: "t".into(),
            duration: Some(secs),
            file: local_file.map(PathBuf::from),
            status: Status::Ready,
            local: local_file.is_some(),
            folder: "Rock".into(),
        }
    }

    #[test]
    fn usb_size_is_192k_when_reencoding() {
        assert_eq!(song(200.0, None).usb_bytes(true), 200.0 * MP3_BYTES_PER_SEC + 4096.0);
    }

    #[test]
    fn non_mp3_files_count_as_reencoded() {
        assert_eq!(song(100.0, Some(r"C:\nope\song.flac")).usb_bytes(false), 100.0 * MP3_BYTES_PER_SEC + 4096.0);
    }

    #[test]
    fn folder_names_match_like_the_drive_does() {
        assert!(same_folder("Rock", "rock"));
        assert!(same_folder("A:B", "A_B"));
        assert!(!same_folder("", "Rock"));
        assert!(same_folder("", ""));
    }

    /// A real download straight onto a drive. Run by hand:
    /// PUIRKLE_TEST_URL=<link> PUIRKLE_TEST_ROOT=H:\ cargo test -p puirkle-usb-music real_download -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_download_straight_to_drive() {
        let tools = tools::locate().expect("tools");
        let url = std::env::var("PUIRKLE_TEST_URL").expect("PUIRKLE_TEST_URL");
        let root = PathBuf::from(std::env::var("PUIRKLE_TEST_ROOT").expect("PUIRKLE_TEST_ROOT"));
        let folder = std::env::var("PUIRKLE_TEST_FOLDER").unwrap_or_else(|_| "Test".into());
        let info = download::resolve(&tools, &url).unwrap().remove(0);
        println!("song: {} ({:?} s)", info.title, info.duration);
        let start = Instant::now();
        let mut last = -1;
        let dir = usbfs::folder_dir(&root, &folder);
        let path = usbfs::download_song(&tools, &info.id, &info.title, &root, &folder, usbfs::next_number(&dir), true, |p| {
            let pct = (p * 100.0) as i32;
            if pct / 10 != last / 10 {
                println!("{pct}% after {:.0} s", start.elapsed().as_secs_f64());
                last = pct;
            }
        })
        .unwrap();
        let len = download::duration(&tools, &path).unwrap();
        println!("saved {} ({} MB, {:.0} s long) in {:.0} s", path.display(), path.metadata().unwrap().len() / 1048576, len, start.elapsed().as_secs_f64());
        assert!(path.starts_with(&root));
        assert!((len - info.duration.unwrap_or(len)).abs() < 3.0);
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("~puirkle")).collect();
        assert!(left.is_empty(), "temp files left on the drive");
    }

    /// Saves real files through FFmpeg into a temp folder standing in for the USB drive.
    #[test]
    fn save_song_adds_numbered_car_mp3s_after_existing_songs() {
        let Ok(tools) = tools::locate() else { return }; // tools not set up on this PC
        let base = std::env::temp_dir().join(format!("puirkle-usb-savetest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("usb");
        std::fs::create_dir_all(root.join("Rock")).unwrap();
        std::fs::write(root.join("Rock").join("004 - Old song.mp3"), b"old").unwrap();
        let src = base.join("tone.mp3");
        let ok = tools::hidden(&tools.ffmpeg)
            .args(["-y", "-v", "error", "-f", "lavfi", "-i", "sine=frequency=440:duration=2", "-b:a", "128k"])
            .arg(&src)
            .status()
            .unwrap()
            .success();
        assert!(ok, "ffmpeg could not make the test tone");

        let a = usbfs::save_song(&tools, &src, &root, "Rock", "New: song", true).unwrap();
        assert_eq!(a.file_name().unwrap().to_string_lossy(), "005 - New_ song.mp3");
        let b = usbfs::save_song(&tools, &src, &root, "เพลงไทย", "แม่", false).unwrap();
        assert_eq!(b, root.join("เพลงไทย").join("001 - แม่.mp3"));
        assert!(b.metadata().unwrap().len() > 10_000);
        let names: Vec<String> = usbfs::scan(&root).iter().map(|f| f.name.clone()).collect();
        assert_eq!(names, ["Rock", "เพลงไทย"]);
        let _ = std::fs::remove_dir_all(&base);
    }
}
