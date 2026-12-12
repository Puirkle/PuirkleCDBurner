//! Puirkle USB Music: paste YouTube links, sort the songs into named folders,
//! and copy them to a USB flash drive as car-ready MP3s.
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

use drives::UsbDrive;
use eframe::egui;
use i18n::{th, thc, thx, tr, Lang};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PARALLEL_DOWNLOADS: usize = 3;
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

#[derive(Clone, PartialEq)]
enum Status {
    Resolving,
    Queued,
    Downloading(f32), // < 0 = still looking up the link
    Ready,
    Failed(String),
}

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
    folder: u64,
}

impl Song {
    fn busy(&self) -> bool {
        matches!(self.status, Status::Resolving | Status::Queued | Status::Downloading(_))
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

#[derive(Clone)]
struct Folder {
    id: u64,
    name: String,
}

#[derive(Clone, PartialEq)]
enum Job {
    Idle,
    Waiting, // copy requested; waiting for downloads to finish
    Working(String, f32),
    Done(String),
    Failed(String),
}

#[derive(Default)]
struct Shared {
    songs: Vec<Song>,
    job: Option<Job>,
    setup_msg: Option<String>,
    setup_err: Option<String>,
    drives: Vec<UsbDrive>,
}

#[derive(Clone, Copy)]
struct CopyOpts {
    lang: Lang,
    even_volume: bool,
    replace: bool,
    eject: bool,
}

enum FolderAction {
    Select(u64),
    Up(u64),
    Down(u64),
    StartRename(u64),
    AskDelete(u64),
}

enum SongAction {
    Up(u64),
    Down(u64),
    Remove(u64),
    Retry(u64),
    Move(Vec<u64>, u64),
}

struct App {
    shared: Arc<Mutex<Shared>>,
    cancel: Arc<AtomicBool>,
    input: String,
    folders: Vec<Folder>,
    current: u64,
    new_folder: String,
    renaming: Option<(u64, String)>,
    confirm_delete: Option<u64>,
    selected: HashSet<u64>,
    drive: Option<String>,
    lang: Lang,
    even_volume: bool,
    replace: bool,
    eject: bool,
    job: Job,
    alert: Option<String>,
    was_full: bool,
    logo: egui::TextureHandle,
    storage: (u64, Instant),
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

        // Saved folders and songs.
        let (saved_folders, saved_songs) = library::load();
        let max_id = saved_folders.iter().map(|f| f.0).chain(saved_songs.iter().map(|s| s.folder)).max().unwrap_or(0);
        NEXT_UID.store(max_id + 1, Ordering::Relaxed);
        let mut folders: Vec<Folder> = saved_folders.into_iter().map(|(id, name)| Folder { id, name }).collect();
        if folders.is_empty() {
            folders.push(Folder { id: next_uid(), name: tr(settings.lang, "Music").to_string() });
        }
        let first = folders[0].id;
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
                let folder = if folders.iter().any(|f| f.id == s.folder) { s.folder } else { first };
                Song { uid: next_uid(), url: s.url, id: s.id, title: s.title, duration: s.duration, file: if have { s.file } else { None }, status, local: s.local, folder }
            })
            .collect();

        let shared = Arc::new(Mutex::new(Shared { songs, ..Default::default() }));
        for _ in 0..PARALLEL_DOWNLOADS {
            let (s, ctx) = (shared.clone(), cc.egui_ctx.clone());
            std::thread::spawn(move || download_worker(s, ctx));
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

        App {
            shared,
            cancel: Arc::new(AtomicBool::new(false)),
            input: String::new(),
            current: first,
            folders,
            new_folder: String::new(),
            renaming: None,
            confirm_delete: None,
            selected: HashSet::new(),
            drive: None,
            lang: settings.lang,
            even_volume: settings.even_volume,
            replace: settings.replace,
            eject: settings.eject,
            job: Job::Idle,
            alert: None,
            was_full: false,
            logo: {
                let (rgba, w, h) = decode_icon();
                cc.egui_ctx.load_texture("logo", egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba), Default::default())
            },
            storage: (download::music_dir_size(), Instant::now()),
            note: None,
            saved: String::new(),
        }
    }

    fn t(&self, en: &'static str) -> &'static str {
        tr(self.lang, en)
    }

    fn save_settings(&self) {
        library::Settings { lang: self.lang, even_volume: self.even_volume, replace: self.replace, eject: self.eject }.save();
    }

    /// Write the folder/song list to disk when it changed.
    fn save_library(&mut self, songs: &[Song]) {
        let folders: Vec<(u64, String)> = self.folders.iter().map(|f| (f.id, f.name.clone())).collect();
        let saved: Vec<library::SavedSong> = songs
            .iter()
            .filter(|s| !matches!(s.status, Status::Failed(_)) || s.local)
            .map(|s| library::SavedSong {
                folder: s.folder,
                url: s.url.clone(),
                id: s.id.clone(),
                title: s.title.clone(),
                duration: s.duration,
                file: s.file.clone(),
                local: s.local,
            })
            .collect();
        let text = library::serialize(&folders, &saved);
        if text != self.saved {
            library::save(&text);
            self.saved = text;
        }
    }

    fn folder_name(&self, id: u64) -> String {
        self.folders.iter().find(|f| f.id == id).map(|f| f.name.clone()).unwrap_or_default()
    }

    /// A folder name that is valid on the USB drive and not taken yet.
    fn check_folder_name(&self, name: &str, except: Option<u64>) -> Result<String, &'static str> {
        let name = name.trim();
        if name.is_empty() {
            return Err(self.t("Type a folder name first."));
        }
        let key = download::safe_name(name, 60).to_lowercase();
        if self.folders.iter().any(|f| Some(f.id) != except && download::safe_name(&f.name, 60).to_lowercase() == key) {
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
                folder: self.current,
            });
        }
    }

    /// Add audio files from the user's computer (file picker or drag and drop).
    fn add_files(shared: &Arc<Mutex<Shared>>, ctx: &egui::Context, folder: u64, paths: Vec<PathBuf>) {
        let paths: Vec<PathBuf> = paths.into_iter().filter(|p| download::is_audio_file(p)).collect();
        if paths.is_empty() {
            return;
        }
        let mut added = Vec::new();
        {
            let mut sh = shared.lock().unwrap();
            for p in paths {
                let uid = next_uid();
                let title = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let guess = std::fs::metadata(&p).map(|m| m.len() as f64 / MP3_BYTES_PER_SEC).ok();
                sh.songs.push(Song { uid, url: String::new(), id: None, title, duration: guess, file: Some(p.clone()), status: Status::Ready, local: true, folder });
                added.push((uid, p));
            }
        }
        let (shared, ctx) = (shared.clone(), ctx.clone());
        std::thread::spawn(move || {
            let Ok(tools) = tools::locate() else { return };
            for (uid, p) in added {
                let d = download::duration(&tools, &p);
                if let Some(s) = shared.lock().unwrap().songs.iter_mut().find(|s| s.uid == uid) {
                    match d {
                        Some(d) => s.duration = Some(d),
                        None => s.status = Status::Failed("Can't read this file".into()),
                    }
                }
                ctx.request_repaint();
            }
        });
    }

    fn pick_files(&self, ctx: &egui::Context) {
        let (shared, ctx, folder) = (self.shared.clone(), ctx.clone(), self.current);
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

    fn start_copy(&mut self, ctx: &egui::Context, drive: UsbDrive, songs: &[Song]) {
        // Folders in their order, each with its ready songs in order.
        let plan: Vec<(Folder, Vec<Song>)> = self
            .folders
            .iter()
            .map(|f| (f.clone(), songs.iter().filter(|s| s.folder == f.id && s.status == Status::Ready).cloned().collect::<Vec<_>>()))
            .filter(|(_, s)| !s.is_empty())
            .collect();
        if plan.is_empty() {
            self.job = Job::Failed(self.t("No songs are ready to copy.").into());
            return;
        }
        self.job = Job::Working(self.t("Starting…").into(), 0.0);
        self.cancel.store(false, Ordering::Relaxed);
        let o = CopyOpts { lang: self.lang, even_volume: self.even_volume, replace: self.replace, eject: self.eject };
        let (shared, ctx, cancel) = (self.shared.clone(), ctx.clone(), self.cancel.clone());
        std::thread::spawn(move || {
            let set = |j: Job| {
                shared.lock().unwrap().job = Some(j);
                ctx.request_repaint();
            };
            let r = copy_to_usb(&drive, &plan, o, &cancel, &set);
            set(match r {
                Ok(msg) => Job::Done(msg),
                Err(e) => Job::Failed(e),
            });
        });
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

/// Copy every folder to the USB drive as car-ready MP3s:
/// `E:\Folder name\001 - Title.mp3`, 192 kbps CBR, ID3v2.3 + ID3v1 tags.
fn copy_to_usb(drive: &UsbDrive, plan: &[(Folder, Vec<Song>)], o: CopyOpts, cancel: &AtomicBool, set: &dyn Fn(Job)) -> Result<String, String> {
    let l = o.lang;
    let tools = tools::locate()?;
    let root = drive.root();
    if !root.is_dir() {
        return Err(tr(l, "The USB drive is gone. Plug it in again.").into());
    }
    let total: usize = plan.iter().map(|(_, s)| s.len()).sum();
    let need: f64 = plan.iter().flat_map(|(_, s)| s).map(|s| s.usb_bytes(o.even_volume)).sum();
    let mut freed = 0.0;
    if o.replace {
        for (f, _) in plan {
            freed += mp3s_in(&root.join(download::safe_name(&f.name, 60))).iter().map(|(_, n)| *n as f64).sum::<f64>();
        }
    }
    let free = drives::list().into_iter().find(|d| d.letter == drive.letter).map(|d| d.free).unwrap_or(drive.free) as f64;
    if need > free + freed {
        return Err(tr(l, "Not enough space on the USB drive: the songs need {need}, it has {free} free.")
            .replace("{need}", &fmt_bytes(need))
            .replace("{free}", &fmt_bytes(free + freed)));
    }

    let mut done = 0;
    for (folder, songs) in plan {
        let dir = root.join(download::safe_name(&folder.name, 60));
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        if o.replace {
            for (p, _) in mp3s_in(&dir) {
                let _ = std::fs::remove_file(p);
            }
        }
        for (i, s) in songs.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return Err(tr(l, "Stopped. {n} of {total} songs were copied.").replace("{n}", &done.to_string()).replace("{total}", &total.to_string()));
            }
            set(Job::Working(
                tr(l, "Copying {i}/{n}: {folder} / {title}")
                    .replace("{i}", &(done + 1).to_string())
                    .replace("{n}", &total.to_string())
                    .replace("{folder}", &folder.name)
                    .replace("{title}", &s.title),
                done as f32 / total as f32,
            ));
            // The number keeps the play order in car stereos that sort by name.
            let dst = dir.join(format!("{:03} - {}.mp3", i + 1, download::safe_name(&s.title, 60)));
            if let Err(e) = download::car_mp3(&tools, s.file.as_ref().unwrap(), &dst, i + 1, &s.title, o.even_volume) {
                let _ = std::fs::remove_file(&dst);
                return Err(format!("{}: {e}", s.title));
            }
            // Make sure it's really on the stick, not just in Windows' write cache.
            if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&dst) {
                let _ = f.sync_all();
            }
            done += 1;
        }
    }

    let mut msg = tr(l, "Done! {n} songs in {f} folders on {drive}.")
        .replace("{n}", &total.to_string())
        .replace("{f}", &plan.len().to_string())
        .replace("{drive}", &drive.letter);
    if o.eject {
        set(Job::Working(tr(l, "Ejecting the USB drive…").into(), 1.0));
        msg += if drives::eject(&drive.letter) { tr(l, " You can unplug it now.") } else { tr(l, " Couldn't eject it: close any window showing the drive, then use Safely Remove.") };
    } else {
        msg += tr(l, " Eject it before unplugging.");
    }
    Ok(msg)
}

/// MP3 files directly in `dir`, with their sizes.
fn mp3s_in(dir: &std::path::Path) -> Vec<(PathBuf, u64)> {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("mp3")))
                .filter_map(|e| e.metadata().ok().filter(|m| m.is_file()).map(|m| (e.path(), m.len())))
                .collect()
        })
        .unwrap_or_default()
}

fn download_worker(shared: Arc<Mutex<Shared>>, ctx: egui::Context) {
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
            let pick = sh
                .songs
                .iter()
                .position(|s| s.status == Status::Resolving)
                .map(|i| (i, true))
                .or_else(|| sh.songs.iter().position(|s| s.status == Status::Queued).map(|i| (i, false)));
            pick.map(|(i, resolving)| {
                sh.songs[i].status = Status::Downloading(if resolving { -1.0 } else { 0.0 });
                (sh.songs[i].clone(), resolving)
            })
        };
        let Some((song, resolving)) = job else {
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
                        let folder = sh.songs[pos].folder; // may have been moved meanwhile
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
                                    folder,
                                }
                            })
                            .collect();
                        sh.songs.splice(pos..=pos, new);
                    }
                    ctx.request_repaint();
                }
                Err(e) => update(&|s| s.status = Status::Failed(e.clone())),
            }
        } else {
            let info = download::Info { id: song.id.clone().unwrap_or_default(), title: song.title.clone(), duration: song.duration };
            match download::download(&tools, &info, |p| update(&|s| s.status = Status::Downloading(p))) {
                Ok(path) => update(&|s| {
                    s.file = Some(path.clone());
                    s.status = Status::Ready;
                }),
                Err(e) => update(&|s| s.status = Status::Failed(e.clone())),
            }
        }
    }
}

/// A "move to folder" menu; returns the folder picked.
fn move_menu(ui: &mut egui::Ui, folders: &[Folder], l: Lang, label: &str, except: u64) -> Option<u64> {
    let mut picked = None;
    ui.menu_button(th(label), |ui| {
        for f in folders.iter().filter(|f| f.id != except) {
            if ui.button(th(format!("📁 {}", f.name))).clicked() {
                picked = Some(f.id);
                ui.close_menu();
            }
        }
        if folders.len() < 2 {
            ui.label(th(tr(l, "Make another folder first (left side).")));
        }
    });
    picked
}

fn fmt_secs(s: f64) -> String {
    let s = s.round() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

fn fmt_bytes(b: f64) -> String {
    if b >= 1e9 { format!("{:.2} GB", b / 1073741824.0) } else { format!("{:.0} MB", b / 1048576.0) }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let (songs, usb, setup_msg, setup_err) = {
            let mut sh = self.shared.lock().unwrap();
            if let Some(j) = sh.job.take() {
                self.job = j;
                self.storage.1 = Instant::now() - Duration::from_secs(60);
            }
            (sh.songs.clone(), sh.drives.clone(), sh.setup_msg.clone(), sh.setup_err.clone())
        };
        if self.storage.1.elapsed() > Duration::from_secs(5) {
            self.storage = (download::music_dir_size(), Instant::now());
        }
        self.save_library(&songs);

        // Keep a USB drive selected while one is plugged in.
        if !self.drive.as_ref().is_some_and(|d| usb.iter().any(|u| &u.letter == d)) {
            self.drive = usb.first().map(|d| d.letter.clone());
        }
        let drive = self.drive.as_ref().and_then(|d| usb.iter().find(|u| &u.letter == d)).cloned();
        let copying = matches!(self.job, Job::Working(..));
        let busy = songs.iter().any(Song::busy);

        // Space check against the USB drive.
        let need: f64 = songs.iter().filter(|s| !matches!(s.status, Status::Failed(_))).map(|s| s.usb_bytes(self.even_volume)).sum();
        let full = drive.as_ref().is_some_and(|d| need > d.free as f64);
        if full && !self.was_full {
            let d = drive.as_ref().unwrap();
            let msg = self
                .t("The songs need {need}, but the USB drive {drive} only has {free} free.\n\nRemove some songs, or use a bigger USB drive.")
                .replace("{need}", &fmt_bytes(need))
                .replace("{drive}", &d.letter)
                .replace("{free}", &fmt_bytes(d.free as f64));
            self.notify(ctx, msg);
        }
        self.was_full = full;

        // Auto-copy once downloads are done.
        if self.job == Job::Waiting && !busy {
            match drive.clone() {
                Some(d) => self.start_copy(ctx, d, &songs),
                None => self.job = Job::Failed(self.t("Plug in a USB flash drive first.").into()),
            }
        }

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
        self.delete_window(ctx, &songs);

        egui::TopBottomPanel::top("head").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add(egui::Image::new(&self.logo).fit_to_exact_size(egui::vec2(56.0, 56.0)));
                ui.vertical(|ui| {
                    ui.heading(egui::RichText::new("Puirkle USB Music").size(26.0).strong());
                    ui.label(th(self.t("Paste YouTube links, sort the songs into folders, copy them to a USB drive for the car.")));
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
            self.usb_panel(ui, ctx, &songs, &usb, drive.as_ref(), need, busy, copying);
            ui.add_space(8.0);
        });

        egui::SidePanel::left("folders").resizable(false).exact_width(250.0).show(ctx, |ui| {
            self.folder_panel(ui, &songs, copying);
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            let folder = self.folder_name(self.current);
            ui.horizontal(|ui| {
                let edit = ui.add(
                    egui::TextEdit::multiline(&mut self.input)
                        .hint_text(th(tr(self.lang, "Paste YouTube links here (one or many, playlists work too)")))
                        .desired_rows(2)
                        .desired_width(ui.available_width() - 100.0),
                );
                let pasted = edit.changed() && ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Paste(_))));
                let enter = edit.has_focus() && ctx.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
                if (ui.add_sized([90.0, 40.0], egui::Button::new(th(self.t("➕ Add")))).clicked() || pasted || enter) && self.input.contains("http") {
                    let text = std::mem::take(&mut self.input);
                    self.add_links(&text);
                }
            });
            ui.horizontal(|ui| {
                ui.label(thc(self.t("New songs go into 📁 {folder}").replace("{folder}", &folder), GREEN));
                ui.separator();
                if ui.button(th(self.t("🎵 Add MP3 files…"))).on_hover_text(th(self.t("Add songs from your computer. You can also drag files onto this window."))).clicked() {
                    self.pick_files(ctx);
                }
                ui.label(th(self.t("or drag MP3 files here")));
            });
            let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
            if !dropped.is_empty() {
                App::add_files(&self.shared, ctx, self.current, dropped);
            }
            ui.add_space(6.0);
            self.song_list(ui, &songs, copying);
        });

        if busy || copying || setup_msg.is_some() || self.job == Job::Waiting {
            ctx.request_repaint_after(Duration::from_millis(300));
        } else {
            ctx.request_repaint_after(Duration::from_secs(2));
        }
    }
}

impl App {
    fn folder_panel(&mut self, ui: &mut egui::Ui, songs: &[Song], copying: bool) {
        let l = self.lang;
        ui.add_space(6.0);
        ui.label(thx(tr(l, "📁 Folders on the USB"), 18.0, egui::Color32::PLACEHOLDER));
        ui.label(thc(tr(l, "Each folder becomes a folder on the USB drive."), ui.visuals().weak_text_color()));
        ui.add_space(6.0);

        let mut action: Option<FolderAction> = None;
        let mut rename_done: Option<(u64, String)> = None;
        egui::ScrollArea::vertical().max_height(ui.available_height() - 90.0).auto_shrink([false, true]).show(ui, |ui| {
            let n = self.folders.len();
            for (i, f) in self.folders.iter().enumerate() {
                let in_folder: Vec<&Song> = songs.iter().filter(|s| s.folder == f.id).collect();
                if let Some((id, text)) = &mut self.renaming {
                    if *id == f.id {
                        ui.horizontal(|ui| {
                            let r = ui.add(egui::TextEdit::singleline(text).desired_width(150.0));
                            r.request_focus();
                            if ui.small_button("✔").clicked() || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                                rename_done = Some((f.id, text.clone()));
                            }
                            if ui.small_button("✖").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                                rename_done = Some((f.id, String::new()));
                            }
                        });
                        continue;
                    }
                }
                ui.horizontal(|ui| {
                    let label = format!("📁 {}  ({})", f.name, in_folder.len());
                    let sel = self.current == f.id;
                    if ui.add(egui::SelectableLabel::new(sel, th(label))).clicked() {
                        action = Some(FolderAction::Select(f.id));
                    }
                    if in_folder.len() > MAX_FILES_PER_FOLDER {
                        ui.label(thc("⚠", ui.visuals().warn_fg_color)).on_hover_text(th(tr(l, "More than 255 songs: many car stereos stop reading a folder after 255 files. Split it into two folders.")));
                    }
                    if sel {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add_enabled_ui(!copying, |ui| {
                                if ui.small_button("🗑").on_hover_text(th(tr(l, "Delete folder"))).clicked() {
                                    action = Some(FolderAction::AskDelete(f.id));
                                }
                                if ui.small_button("✏").on_hover_text(th(tr(l, "Rename folder"))).clicked() {
                                    action = Some(FolderAction::StartRename(f.id));
                                }
                                if i + 1 < n && ui.small_button("⬇").on_hover_text(th(tr(l, "Move down"))).clicked() {
                                    action = Some(FolderAction::Down(f.id));
                                }
                                if i > 0 && ui.small_button("⬆").on_hover_text(th(tr(l, "Move up"))).clicked() {
                                    action = Some(FolderAction::Up(f.id));
                                }
                            });
                        });
                    }
                });
            }
        });

        ui.separator();
        ui.add_enabled_ui(!copying, |ui| {
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut self.new_folder).hint_text(th(tr(l, "New folder name"))).desired_width(150.0));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.button(th(tr(l, "➕ Folder"))).clicked() || enter {
                    match self.check_folder_name(&self.new_folder, None) {
                        Ok(name) => {
                            let id = next_uid();
                            self.folders.push(Folder { id, name });
                            self.current = id;
                            self.new_folder.clear();
                            self.note = None;
                        }
                        Err(e) => self.note = Some(e.into()),
                    }
                }
            });
        });
        if let Some(note) = &self.note {
            ui.label(thc(note, ui.visuals().warn_fg_color));
        }

        if let Some((id, name)) = rename_done {
            if name.is_empty() {
                self.renaming = None;
            } else {
                match self.check_folder_name(&name, Some(id)) {
                    Ok(name) => {
                        if let Some(f) = self.folders.iter_mut().find(|f| f.id == id) {
                            f.name = name;
                        }
                        self.renaming = None;
                        self.note = None;
                    }
                    Err(e) => self.note = Some(e.into()),
                }
            }
        }
        match action {
            Some(FolderAction::Select(id)) => {
                self.current = id;
                self.selected.clear();
            }
            Some(FolderAction::Up(id)) => {
                if let Some(i) = self.folders.iter().position(|f| f.id == id).filter(|&i| i > 0) {
                    self.folders.swap(i, i - 1);
                }
            }
            Some(FolderAction::Down(id)) => {
                if let Some(i) = self.folders.iter().position(|f| f.id == id).filter(|&i| i + 1 < self.folders.len()) {
                    self.folders.swap(i, i + 1);
                }
            }
            Some(FolderAction::StartRename(id)) => self.renaming = Some((id, self.folder_name(id))),
            Some(FolderAction::AskDelete(id)) => {
                if songs.iter().any(|s| s.folder == id) {
                    self.confirm_delete = Some(id);
                } else {
                    self.delete_folder(id);
                }
            }
            None => {}
        }
    }

    fn delete_folder(&mut self, id: u64) {
        self.shared.lock().unwrap().songs.retain(|s| s.folder != id);
        self.folders.retain(|f| f.id != id);
        if self.folders.is_empty() {
            self.folders.push(Folder { id: next_uid(), name: self.t("Music").into() });
        }
        if self.current == id {
            self.current = self.folders[0].id;
        }
        self.selected.clear();
    }

    fn delete_window(&mut self, ctx: &egui::Context, songs: &[Song]) {
        let Some(id) = self.confirm_delete else { return };
        let n = songs.iter().filter(|s| s.folder == id).count();
        let mut answer = None;
        egui::Window::new(th(self.t("Delete folder?"))).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.label(th(self.t("Delete 📁 {name} and its {n} songs from the list?").replace("{name}", &self.folder_name(id)).replace("{n}", &n.to_string())));
            ui.label(thc(self.t("Nothing on the USB drive is deleted."), ui.visuals().weak_text_color()));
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
        if let Some(yes) = answer {
            if yes {
                self.delete_folder(id);
            }
            self.confirm_delete = None;
        }
    }

    fn song_list(&mut self, ui: &mut egui::Ui, songs: &[Song], copying: bool) {
        let l = self.lang;
        let list: Vec<&Song> = songs.iter().filter(|s| s.folder == self.current).collect();
        self.selected.retain(|u| list.iter().any(|s| s.uid == *u));
        if list.is_empty() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| ui.label(thx(self.t("This folder is empty. Paste a link above 🎵"), 18.0, ui.visuals().weak_text_color())));
            return;
        }

        let mut action: Option<SongAction> = None;
        ui.add_enabled_ui(!copying, |ui| {
            ui.horizontal(|ui| {
                let mut all = self.selected.len() == list.len();
                if ui.checkbox(&mut all, th(tr(l, "Select all"))).changed() {
                    self.selected = if all { list.iter().map(|s| s.uid).collect() } else { HashSet::new() };
                }
                if !self.selected.is_empty() {
                    ui.label(th(tr(l, "{n} selected").replace("{n}", &self.selected.len().to_string())));
                    if let Some(to) = move_menu(ui, &self.folders, l, tr(l, "📁 Move to ▾"), self.current) {
                        action = Some(SongAction::Move(self.selected.iter().copied().collect(), to));
                    }
                }
            });
        });
        ui.add_space(4.0);

        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            egui::Grid::new("songs").striped(true).num_columns(6).spacing([10.0, 6.0]).show(ui, |ui| {
                for (i, s) in list.iter().enumerate() {
                    let mut on = self.selected.contains(&s.uid);
                    if ui.add_enabled(!copying, egui::Checkbox::without_text(&mut on)).changed() {
                        if on {
                            self.selected.insert(s.uid);
                        } else {
                            self.selected.remove(&s.uid);
                        }
                    }
                    ui.label(format!("{}.", i + 1));
                    let title: String = s.title.chars().take(55).collect();
                    let r = ui.label(th(title)).on_hover_text(th(&s.title));
                    if s.local {
                        r.on_hover_text(th(tr(l, "Your own file")));
                    }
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
                        Status::Downloading(p) => {
                            ui.add(egui::ProgressBar::new(*p).desired_width(130.0).show_percentage());
                        }
                        Status::Ready => {
                            ui.label(thc(tr(l, "✔ Ready"), GREEN));
                        }
                        Status::Failed(e) => {
                            ui.label(thc(tr(l, "✖ Failed"), ui.visuals().error_fg_color)).on_hover_text(e);
                        }
                    }
                    ui.add_enabled_ui(!copying, |ui| {
                        ui.horizontal(|ui| {
                            if ui.small_button("⬆").on_hover_text(th(tr(l, "Move up"))).clicked() {
                                action = Some(SongAction::Up(s.uid));
                            }
                            if ui.small_button("⬇").on_hover_text(th(tr(l, "Move down"))).clicked() {
                                action = Some(SongAction::Down(s.uid));
                            }
                            if let Some(to) = move_menu(ui, &self.folders, l, "📁", self.current) {
                                action = Some(SongAction::Move(vec![s.uid], to));
                            }
                            if ui.small_button("🗑").on_hover_text(th(tr(l, "Remove"))).clicked() {
                                action = Some(SongAction::Remove(s.uid));
                            }
                            if let Status::Failed(_) = s.status {
                                if !s.local && ui.small_button("↻").on_hover_text(th(tr(l, "Retry"))).clicked() {
                                    action = Some(SongAction::Retry(s.uid));
                                }
                            }
                        });
                    });
                    ui.end_row();
                }
            });
        });

        let Some(action) = action else { return };
        let mut sh = self.shared.lock().unwrap();
        let pos = |sh: &Shared, uid: u64| sh.songs.iter().position(|s| s.uid == uid);
        match action {
            SongAction::Up(uid) => {
                if let Some(i) = pos(&sh, uid) {
                    // Swap with the previous song in the same folder.
                    if let Some(j) = (0..i).rev().find(|&j| sh.songs[j].folder == sh.songs[i].folder) {
                        sh.songs.swap(i, j);
                    }
                }
            }
            SongAction::Down(uid) => {
                if let Some(i) = pos(&sh, uid) {
                    if let Some(j) = (i + 1..sh.songs.len()).find(|&j| sh.songs[j].folder == sh.songs[i].folder) {
                        sh.songs.swap(i, j);
                    }
                }
            }
            SongAction::Remove(uid) => {
                if let Some(i) = pos(&sh, uid) {
                    sh.songs.remove(i);
                }
            }
            SongAction::Retry(uid) => {
                if let Some(i) = pos(&sh, uid) {
                    let s = &mut sh.songs[i];
                    s.status = if s.id.is_some() { Status::Queued } else { Status::Resolving };
                }
            }
            SongAction::Move(uids, to) => {
                // Moved songs go to the end of the target folder, keeping their order.
                let (mut moved, rest): (Vec<Song>, Vec<Song>) = sh.songs.drain(..).partition(|s| uids.contains(&s.uid));
                moved.iter_mut().for_each(|s| s.folder = to);
                sh.songs = rest;
                sh.songs.extend(moved);
                self.selected.clear();
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn usb_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, songs: &[Song], usb: &[UsbDrive], drive: Option<&UsbDrive>, need: f64, busy: bool, copying: bool) {
        let l = self.lang;
        let warn = ui.visuals().warn_fg_color;
        let error = ui.visuals().error_fg_color;

        ui.horizontal(|ui| {
            ui.label(th(tr(l, "USB drive:")));
            if usb.is_empty() {
                ui.label(thc(tr(l, "Plug in a USB flash drive."), warn));
            } else {
                let name = |d: &UsbDrive| {
                    let label = if d.label.is_empty() { tr(l, "USB drive").to_string() } else { d.label.clone() };
                    format!("{} {label}  ({}, {} free of {})", d.letter, d.fs, fmt_bytes(d.free as f64), fmt_bytes(d.total as f64))
                };
                let current = drive.map(name).unwrap_or_default();
                ui.add_enabled_ui(!copying, |ui| {
                    egui::ComboBox::from_id_salt("usb").width(380.0).selected_text(th(current)).show_ui(ui, |ui| {
                        for d in usb {
                            ui.selectable_value(&mut self.drive, Some(d.letter.clone()), th(name(d)));
                        }
                    });
                });
                if let Some(d) = drive {
                    if ui.button(th(tr(l, "📂 Open USB"))).clicked() {
                        let _ = std::process::Command::new("explorer").arg(d.root()).spawn();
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

        // Space meter.
        let n = songs.iter().filter(|s| !matches!(s.status, Status::Failed(_))).count();
        let folders = self.folders.iter().filter(|f| songs.iter().any(|s| s.folder == f.id)).count();
        let (ratio, text) = match drive {
            Some(d) => (
                (need / d.free.max(1) as f64) as f32,
                tr(l, "{used} of {free} free space").replace("{used}", &fmt_bytes(need)).replace("{free}", &fmt_bytes(d.free as f64)),
            ),
            None => (0.0, fmt_bytes(need)),
        };
        let fill = if ratio > 1.0 {
            error
        } else if ratio >= 0.9 {
            warn
        } else {
            ui.visuals().selection.bg_fill
        };
        ui.horizontal(|ui| {
            ui.label(th(tr(l, "{n} songs in {f} folders").replace("{n}", &n.to_string()).replace("{f}", &folders.to_string())));
            ui.add(egui::ProgressBar::new(ratio.min(1.0)).text(th(text)).fill(fill).desired_width(ui.available_width()));
        });
        if ratio > 1.0 {
            ui.label(thc(tr(l, "⛔ Not enough space on the USB drive. Remove some songs or use a bigger drive."), error));
        }

        let before = (self.even_volume, self.replace, self.eject);
        ui.add_enabled_ui(!copying, |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.even_volume, th(tr(l, "Even volume")))
                    .on_hover_text(th(tr(l, "Every song plays at the same loudness, so you don't have to touch the volume while driving.")));
                ui.checkbox(&mut self.replace, th(tr(l, "Replace old songs in these folders")))
                    .on_hover_text(th(tr(l, "Before copying, deletes the MP3s already in USB folders with the same names, so there are no duplicates. Other files and folders are left alone.")));
                ui.checkbox(&mut self.eject, th(tr(l, "Eject when done")));
                ui.separator();
                if ui.button(th(tr(l, "📂 Open MP3 folder"))).clicked() {
                    let _ = std::process::Command::new("explorer").arg(download::music_dir()).spawn();
                }
                if self.storage.0 > 0
                    && ui
                        .add_enabled(!busy, egui::Button::new(th(tr(l, "🗑 Clean up {size}").replace("{size}", &fmt_bytes(self.storage.0 as f64)))))
                        .on_hover_text(th(tr(l, "Delete the downloaded MP3s from this PC. Songs already on the USB drive stay there.")))
                        .clicked()
                {
                    download::clear_music_dir();
                    download::clean_leftovers();
                    for s in self.shared.lock().unwrap().songs.iter_mut() {
                        if s.status == Status::Ready && !s.local && s.file.as_ref().is_some_and(|f| !f.exists()) {
                            s.file = None;
                            s.status = Status::Queued;
                        }
                    }
                    self.storage = (download::music_dir_size(), Instant::now());
                }
            });
        });
        if before != (self.even_volume, self.replace, self.eject) {
            self.save_settings();
        }
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            let ready = songs.iter().filter(|s| s.status == Status::Ready).count();
            let can = !copying && drive.is_some() && ready > 0 && ratio <= 1.0;
            let mut text = tr(l, "💾 Copy {n} songs to USB").replace("{n}", &n.to_string());
            if busy {
                text += tr(l, " (after downloads)");
            }
            let btn = egui::Button::new(thx(text, 20.0, egui::Color32::WHITE)).fill(egui::Color32::from_rgb(37, 99, 175)).min_size(egui::vec2(280.0, 44.0));
            if self.job == Job::Waiting {
                if ui.add_sized([280.0, 44.0], egui::Button::new(th(tr(l, "✖ Cancel auto-copy")))).clicked() {
                    self.job = Job::Idle;
                }
            } else if copying {
                if ui.add_sized([280.0, 44.0], egui::Button::new(th(tr(l, "■ Stop copying")))).clicked() {
                    self.cancel.store(true, Ordering::Relaxed);
                }
            } else if ui.add_enabled(can || (busy && drive.is_some() && ratio <= 1.0), btn).clicked() {
                if busy {
                    self.job = Job::Waiting;
                } else if let Some(d) = drive.cloned() {
                    self.start_copy(ctx, d, songs);
                }
            }
            match self.job.clone() {
                Job::Idle => {}
                Job::Waiting => {
                    ui.spinner();
                    ui.label(th(tr(l, "Waiting for downloads, then copying automatically…")));
                }
                Job::Working(m, p) => {
                    ui.vertical(|ui| {
                        ui.label(th(m));
                        ui.add(egui::ProgressBar::new(p).show_percentage().desired_width(ui.available_width()));
                    });
                }
                Job::Done(m) => {
                    ui.label(thc(m, GREEN));
                }
                Job::Failed(m) => {
                    ui.label(thc(format!("{}: {m}", tr(l, "Copy failed")), error));
                }
            }
        });
    }
}

fn main() -> eframe::Result {
    let (rgba, w, h) = decode_icon();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1000.0, 600.0])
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
            folder: 1,
        }
    }

    #[test]
    fn usb_size_is_192k_when_reencoding() {
        let s = song(200.0, None);
        assert_eq!(s.usb_bytes(true), 200.0 * MP3_BYTES_PER_SEC + 4096.0);
    }

    /// Copies real files through FFmpeg into a temp folder standing in for the USB drive.
    #[test]
    fn copy_makes_numbered_car_mp3s_in_named_folders() {
        let Ok(tools) = tools::locate() else { return }; // tools not set up on this PC
        let base = std::env::temp_dir().join(format!("puirkle-usb-copytest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let usb_root = base.join("usb");
        std::fs::create_dir_all(&usb_root).unwrap();
        let src = base.join("tone.mp3");
        let ok = tools::hidden(&tools.ffmpeg)
            .args(["-y", "-v", "error", "-f", "lavfi", "-i", "sine=frequency=440:duration=2", "-b:a", "128k"])
            .arg(&src)
            .status()
            .unwrap()
            .success();
        assert!(ok, "ffmpeg could not make the test tone");

        // An old file that "replace" must remove, and an unrelated one it must keep.
        let rock = usb_root.join("Rock");
        std::fs::create_dir_all(&rock).unwrap();
        std::fs::write(rock.join("old.mp3"), b"x").unwrap();
        std::fs::write(rock.join("notes.txt"), b"keep").unwrap();

        let mk = |title: &str| Song { title: title.into(), file: Some(src.clone()), ..song(2.0, None) };
        let plan = vec![
            (Folder { id: 1, name: "Rock".into() }, vec![mk("First"), mk("Second: part/2")]),
            (Folder { id: 2, name: "เพลงไทย".into() }, vec![mk("แม่")]),
        ];
        let drive = UsbDrive { letter: usb_root.to_string_lossy().into_owned(), label: String::new(), fs: "FAT32".into(), free: 1 << 30, total: 1 << 30 };
        let o = CopyOpts { lang: Lang::En, even_volume: true, replace: true, eject: false };
        let msg = copy_to_usb(&drive, &plan, o, &AtomicBool::new(false), &|_| {}).unwrap();
        assert!(msg.starts_with("Done! 3 songs in 2 folders"), "{msg}");

        let mut names: Vec<String> = std::fs::read_dir(&rock).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, ["001 - First.mp3", "002 - Second_ part_2.mp3", "notes.txt"]);
        assert!(usb_root.join("เพลงไทย").join("001 - แม่.mp3").metadata().unwrap().len() > 10_000);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn non_mp3_files_count_as_reencoded() {
        let s = song(100.0, Some(r"C:\nope\song.flac"));
        assert_eq!(s.usb_bytes(false), 100.0 * MP3_BYTES_PER_SEC + 4096.0);
    }
}
