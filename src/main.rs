#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod burner;
mod download;
mod i18n;
mod tools;

use burner::Disc;
use eframe::egui;
use i18n::{th, thc, thx, tr, Lang, Settings};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PARALLEL_DOWNLOADS: usize = 3;
const DEFAULT_CD_BYTES: u64 = 700 * 1024 * 1024;
/// MP3 size before a song is downloaded: 192 kbps CBR.
const MP3_BYTES_PER_SEC: f64 = 24_000.0;
static ICON_PNG: &[u8] = include_bytes!("../branding/icon-256.png");
const GREEN: egui::Color32 = egui::Color32::from_rgb(80, 200, 120);

fn decode_icon() -> (Vec<u8>, u32, u32) {
    let img = image::load_from_memory(ICON_PNG).expect("icon").to_rgba8();
    let (w, h) = img.dimensions();
    (img.into_raw(), w, h)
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
}

impl Song {
    fn busy(&self) -> bool {
        matches!(self.status, Status::Resolving | Status::Queued | Status::Downloading(_))
    }
}

#[derive(Clone, PartialEq)]
enum Burn {
    Idle,
    Waiting, // burn requested; waiting for downloads to finish
    Working(String),
    Done(String),
    Failed(String),
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Audio,
    Mp3,
}

#[derive(Default)]
struct Shared {
    songs: Vec<Song>,
    burn: Option<Burn>,
    setup_msg: Option<String>, // Some while yt-dlp / FFmpeg are being set up
    setup_err: Option<String>,
    disc: Option<Disc>,
    check: Option<String>, // result of 🔍 Check burner
}

static NEXT_UID: AtomicU64 = AtomicU64::new(1);

/// How the song list fits on the disc.
struct Plan {
    limit: f64,
    used: f64,
    /// uids of songs that fit, in order (failed songs are skipped).
    fits: Vec<u64>,
    /// Songs that won't fit, as 1-based list positions.
    overflow: Vec<usize>,
    limit_label: String,
    used_label: String,
}

/// Options a burn runs with.
#[derive(Clone, Copy)]
struct BurnOpts {
    lang: Lang,
    eject: bool,
    even_volume: bool,
    auto_clean: bool,
}

struct App {
    shared: Arc<Mutex<Shared>>,
    watch_drive: Arc<Mutex<Option<String>>>,
    input: String,
    drives: Vec<burner::Drive>,
    drive: usize,
    drive_msg: String,
    mode: Mode,
    lang: Lang,
    eject: bool,
    even_volume: bool,
    auto_clean: bool,
    burn: Burn,
    /// Number of songs that didn't fit last frame; an increase triggers the alert.
    last_overflow: usize,
    alert: Option<String>,
    warned_almost_full: bool,
    logo: egui::TextureHandle,
    /// Some(None) while the burner check runs, Some(Some(report)) when done.
    check: Option<Option<String>>,
    storage: (u64, Instant),
    note: Option<String>,
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        i18n::install_thai_font(&cc.egui_ctx);
        let mut style = (*cc.egui_ctx.style()).clone();
        style.text_styles.iter_mut().for_each(|(_, f)| f.size *= 1.15);
        i18n::set_body_size(style.text_styles[&egui::TextStyle::Body].size);
        style.spacing.button_padding = egui::vec2(10.0, 6.0);
        cc.egui_ctx.set_style(style);

        let settings = Settings::load();
        download::clean_leftovers();

        let shared = Arc::new(Mutex::new(Shared::default()));
        for _ in 0..PARALLEL_DOWNLOADS {
            let (s, ctx) = (shared.clone(), cc.egui_ctx.clone());
            std::thread::spawn(move || download_worker(s, ctx));
        }
        start_setup(shared.clone(), cc.egui_ctx.clone(), settings.lang);

        let watch_drive = Arc::new(Mutex::new(None));
        {
            let (d, s, ctx) = (watch_drive.clone(), shared.clone(), cc.egui_ctx.clone());
            std::thread::spawn(move || {
                burner::watch_disc(d, |disc| {
                    s.lock().unwrap().disc = disc;
                    ctx.request_repaint();
                })
            });
        }

        let mut app = App {
            shared,
            watch_drive,
            input: String::new(),
            drives: vec![],
            drive: 0,
            drive_msg: String::new(),
            mode: if settings.mp3 { Mode::Mp3 } else { Mode::Audio },
            lang: settings.lang,
            eject: settings.eject,
            even_volume: settings.even_volume,
            auto_clean: settings.auto_clean,
            burn: Burn::Idle,
            last_overflow: 0,
            alert: None,
            warned_almost_full: false,
            logo: {
                let (rgba, w, h) = decode_icon();
                cc.egui_ctx.load_texture("logo", egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba), Default::default())
            },
            check: None,
            storage: (download::music_dir_size(), Instant::now()),
            note: None,
        };
        app.refresh_drives();
        app
    }

    fn t(&self, en: &'static str) -> &'static str {
        tr(self.lang, en)
    }

    fn save_settings(&self) {
        Settings { lang: self.lang, mp3: self.mode == Mode::Mp3, eject: self.eject, even_volume: self.even_volume, auto_clean: self.auto_clean }.save();
    }

    fn refresh_drives(&mut self) {
        match burner::list_drives() {
            Ok(d) if d.is_empty() => {
                self.drives.clear();
                self.drive_msg = self.t("No CD/DVD burner found. Plug one in, then press ⟳.").into();
            }
            Ok(d) => {
                self.drives = d;
                self.drive_msg.clear();
            }
            Err(e) => self.drive_msg = self.t("Can't read CD drives: {e}").replace("{e}", &e),
        }
        self.drive = self.drive.min(self.drives.len().saturating_sub(1));
        self.sync_watch();
    }

    fn sync_watch(&self) {
        *self.watch_drive.lock().unwrap() = self.drives.get(self.drive).map(|d| d.id.clone());
    }

    /// Add audio files from the user's computer (file picker or drag and drop).
    fn add_files(shared: &Arc<Mutex<Shared>>, ctx: &egui::Context, paths: Vec<PathBuf>) {
        let paths: Vec<PathBuf> = paths.into_iter().filter(|p| download::is_audio_file(p)).collect();
        if paths.is_empty() {
            return;
        }
        let mut added = Vec::new();
        {
            let mut sh = shared.lock().unwrap();
            for p in paths {
                let uid = NEXT_UID.fetch_add(1, Ordering::Relaxed);
                let title = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                // Rough length until FFprobe has measured it (192 kbps).
                let guess = std::fs::metadata(&p).map(|m| m.len() as f64 / MP3_BYTES_PER_SEC).ok();
                sh.songs.push(Song { uid, url: String::new(), id: None, title, duration: guess, file: Some(p.clone()), status: Status::Ready, local: true });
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
        let (shared, ctx) = (self.shared.clone(), ctx.clone());
        std::thread::spawn(move || {
            if let Some(files) = rfd::FileDialog::new().add_filter("Music", download::AUDIO_EXTS).set_title("Add MP3 files").pick_files() {
                App::add_files(&shared, &ctx, files);
                ctx.request_repaint();
            }
        });
    }

    fn add_links(&mut self, text: &str) {
        let mut sh = self.shared.lock().unwrap();
        for url in text.split_whitespace().filter(|w| w.starts_with("http://") || w.starts_with("https://")) {
            sh.songs.push(Song {
                uid: NEXT_UID.fetch_add(1, Ordering::Relaxed),
                url: url.to_string(),
                id: None,
                title: url.to_string(),
                duration: None,
                file: None,
                status: Status::Resolving,
                local: false,
            });
        }
    }
}

fn plan_for(mode: Mode, lang: Lang, songs: &[Song], disc: Option<&Disc>) -> Plan {
    let on_disc = |t: String, kind: &str| tr(lang, "{t} on this {kind}").replace("{t}", &t).replace("{kind}", kind);
    let (limit, limit_label) = match (mode, disc) {
        (Mode::Audio, Some(d)) if d.is_cd => (d.sectors as f64, on_disc(burner::fmt_sectors(d.sectors), d.kind)),
        (Mode::Audio, _) => (burner::CD_SECTORS as f64, "80:00 (CD-R)".to_string()),
        // Leave ~2% for the file system.
        (Mode::Mp3, Some(d)) => (d.data_bytes() as f64 * 0.98, on_disc(fmt_bytes(d.data_bytes() as f64), d.kind)),
        (Mode::Mp3, None) => (DEFAULT_CD_BYTES as f64, "700 MB (CD-R)".to_string()),
    };
    let mut used = 0.0;
    let mut fits = Vec::new();
    let mut overflow = Vec::new();
    for (i, s) in songs.iter().enumerate() {
        if matches!(s.status, Status::Failed(_)) {
            continue;
        }
        let cost = match mode {
            Mode::Audio => s.duration.map_or(0.0, |d| d * 75.0 + burner::GAP_SECTORS as f64),
            Mode::Mp3 => {
                let real = s.file.as_ref().and_then(|f| std::fs::metadata(f).ok()).map(|m| m.len() as f64);
                real.or(s.duration.map(|d| d * MP3_BYTES_PER_SEC)).unwrap_or(0.0) + 4096.0
            }
        };
        used += cost;
        // Once one song overflows, everything after it is "won't fit" too, so order is kept.
        if used <= limit && overflow.is_empty() {
            fits.push(s.uid);
        } else {
            overflow.push(i + 1);
        }
    }
    let used_label = match mode {
        Mode::Audio => burner::fmt_sectors(used as u64),
        Mode::Mp3 => fmt_bytes(used),
    };
    Plan { limit, used, fits, overflow, limit_label, used_label }
}

impl App {
    fn start_burn(&mut self, ctx: &egui::Context, plan: &Plan) {
        let Some(drive) = self.drives.get(self.drive).cloned() else { return };
        let songs: Vec<Song> = {
            let sh = self.shared.lock().unwrap();
            plan.fits.iter().filter_map(|u| sh.songs.iter().find(|s| s.uid == *u && s.status == Status::Ready)).cloned().collect()
        };
        if songs.is_empty() {
            self.burn = Burn::Failed(self.t("No songs are ready to burn.").into());
            return;
        }
        let opts = BurnOpts { lang: self.lang, eject: self.eject, even_volume: self.even_volume, auto_clean: self.auto_clean };
        let (mode, shared, ctx) = (self.mode, self.shared.clone(), ctx.clone());
        self.burn = Burn::Working(self.t("Starting…").into());
        std::thread::spawn(move || {
            let set = |b: Burn| {
                shared.lock().unwrap().burn = Some(b);
                ctx.request_repaint();
            };
            let result = match mode {
                Mode::Audio => burn_audio_cd(&drive, &songs, opts, &set),
                Mode::Mp3 => burn_mp3_cd(&drive, &songs, opts, &set),
            };
            let l = opts.lang;
            set(match result {
                Ok(()) => {
                    let mut msg = tr(l, "Done! {n} songs burned. Enjoy the drive 🎉").replace("{n}", &songs.len().to_string());
                    if opts.auto_clean {
                        let freed = clean_after_burn(&shared, &songs);
                        msg += &tr(l, " Freed {size}.").replace("{size}", &fmt_bytes(freed as f64));
                    }
                    Burn::Done(msg)
                }
                Err(e) => Burn::Failed(e),
            });
        });
    }

    fn start_finish(&mut self, ctx: &egui::Context) {
        let Some(drive) = self.drives.get(self.drive).cloned() else { return };
        self.check = Some(None);
        let (shared, ctx, eject) = (self.shared.clone(), ctx.clone(), self.eject);
        std::thread::spawn(move || {
            let report = burner::finish_disc(&drive.id, eject);
            shared.lock().unwrap().check = Some(report);
            ctx.request_repaint();
        });
    }

    fn start_check_cd(&mut self, ctx: &egui::Context) {
        let Some(drive) = self.drives.get(self.drive).cloned() else { return };
        self.check = Some(None);
        let (shared, ctx) = (self.shared.clone(), ctx.clone());
        std::thread::spawn(move || {
            let report = burner::check_cd(&drive.id);
            shared.lock().unwrap().check = Some(report);
            ctx.request_repaint();
        });
    }

    fn start_check(&mut self, ctx: &egui::Context) {
        let Some(drive) = self.drives.get(self.drive).cloned() else { return };
        self.check = Some(None);
        let (shared, ctx) = (self.shared.clone(), ctx.clone());
        std::thread::spawn(move || {
            let report = burner::diagnose(&drive.id);
            shared.lock().unwrap().check = Some(report);
            ctx.request_repaint();
        });
    }

    /// Pop up a message, beep, and flash the taskbar.
    fn notify(&mut self, ctx: &egui::Context, msg: String) {
        self.alert = Some(msg);
        unsafe {
            let _ = windows::Win32::System::Diagnostics::Debug::MessageBeep(windows::Win32::UI::WindowsAndMessaging::MB_ICONWARNING);
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Critical));
    }
}

/// After a successful burn: delete the burned songs' MP3s, drop them from the
/// list, and sweep temporary files. Returns the bytes freed.
fn clean_after_burn(shared: &Arc<Mutex<Shared>>, burned: &[Song]) -> u64 {
    let mut freed = 0;
    for s in burned.iter().filter(|s| !s.local) {
        if let Some(f) = &s.file {
            let len = std::fs::metadata(f).map(|m| m.len()).unwrap_or(0);
            if std::fs::remove_file(f).is_ok() {
                freed += len;
            }
        }
    }
    let uids: Vec<u64> = burned.iter().map(|s| s.uid).collect();
    shared.lock().unwrap().songs.retain(|s| !uids.contains(&s.uid));
    download::clean_leftovers();
    burner::log(&format!("Auto clean: deleted {} MP3s, freed {freed} bytes", burned.len()));
    freed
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

fn burn_audio_cd(drive: &burner::Drive, songs: &[Song], o: BurnOpts, set: &dyn Fn(Burn)) -> Result<(), String> {
    let l = o.lang;
    let tools = tools::locate()?;
    let tmp = std::env::temp_dir().join(format!("puirkle-cd-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let n = songs.len().to_string();
    let mut raws = Vec::new();
    for (i, s) in songs.iter().enumerate() {
        set(Burn::Working(tr(l, "Preparing CD audio {i}/{n}: {title}").replace("{i}", &(i + 1).to_string()).replace("{n}", &n).replace("{title}", &s.title)));
        let raw = tmp.join(format!("{:03}.raw", i + 1));
        if let Err(e) = download::to_cd_audio(&tools, s.file.as_ref().unwrap(), &raw, o.even_volume) {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(format!("{}: {e}", s.title));
        }
        raws.push(raw);
    }
    let r = burner::burn_audio(&drive.id, &raws, o.eject, |t| {
        set(Burn::Working(
            tr(l, "🔥 Burning track {t} of {n}: {title}  (don't open the drive)").replace("{t}", &t.to_string()).replace("{n}", &n).replace("{title}", &songs[t - 1].title),
        ))
    });
    let _ = std::fs::remove_dir_all(&tmp);
    r
}

fn burn_mp3_cd(drive: &burner::Drive, songs: &[Song], o: BurnOpts, set: &dyn Fn(Burn)) -> Result<(), String> {
    let l = o.lang;
    let tools = tools::locate()?;
    let stage = std::env::temp_dir().join(format!("puirkle-cd-{}", std::process::id())).join("mp3");
    let _ = std::fs::remove_dir_all(&stage);
    std::fs::create_dir_all(&stage).map_err(|e| e.to_string())?;
    let n = songs.len().to_string();
    let r = (|| {
        for (i, s) in songs.iter().enumerate() {
            set(Burn::Working(tr(l, "Preparing MP3s for the car {i}/{n}: {title}").replace("{i}", &(i + 1).to_string()).replace("{n}", &n).replace("{title}", &s.title)));
            // Number prefix keeps the car's play order; Joliet allows 64-char names.
            let dst = stage.join(format!("{:03} - {}.mp3", i + 1, download::safe_name(&s.title, 50)));
            download::car_mp3(&tools, s.file.as_ref().unwrap(), &dst, i + 1, &s.title, o.even_volume).map_err(|e| format!("{}: {e}", s.title))?;
        }
        set(Burn::Working(tr(l, "🔥 Burning {n} MP3s… this takes a few minutes (don't open the drive)").replace("{n}", &n)));
        burner::burn_data(&drive.id, &stage, "PUIRKLE MIX", o.eject)
    })();
    let _ = std::fs::remove_dir_all(stage.parent().unwrap());
    r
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
        // Pick the next job: look up new links first, then download.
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
                        let new: Vec<Song> = infos
                            .into_iter()
                            .map(|info| {
                                let file = download::existing_mp3(&info.id);
                                Song {
                                    uid: NEXT_UID.fetch_add(1, Ordering::Relaxed),
                                    url: song.url.clone(),
                                    status: if file.is_some() { Status::Ready } else { Status::Queued },
                                    file,
                                    id: Some(info.id),
                                    title: info.title,
                                    duration: info.duration,
                                    local: false,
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

fn fmt_secs(s: f64) -> String {
    let s = s.round() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

fn fmt_bytes(b: f64) -> String {
    if b >= 1e9 { format!("{:.2} GB", b / 1073741824.0) } else { format!("{:.0} MB", b / 1048576.0) }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Pull in updates from background threads.
        let (songs, disc, setup_msg, setup_err) = {
            let mut sh = self.shared.lock().unwrap();
            if let Some(b) = sh.burn.take() {
                self.burn = b;
                self.storage.1 = Instant::now() - Duration::from_secs(60); // re-measure storage
            }
            if let Some(r) = sh.check.take() {
                self.check = Some(Some(r));
            }
            (sh.songs.clone(), sh.disc.clone(), sh.setup_msg.clone(), sh.setup_err.clone())
        };
        if self.storage.1.elapsed() > Duration::from_secs(5) {
            self.storage = (download::music_dir_size(), Instant::now());
        }
        let burning = matches!(self.burn, Burn::Working(_));
        let plan = plan_for(self.mode, self.lang, &songs, disc.as_ref());
        let fit_busy = songs.iter().any(|s| s.busy() && plan.fits.contains(&s.uid));

        // ---- Disc-full notification ----
        let over = plan.overflow.len();
        if over > self.last_overflow {
            let first = plan.overflow[0];
            let last = *plan.overflow.last().unwrap();
            let range = if first == last { first.to_string() } else { format!("{first}–{last}") };
            let disc_name = disc.as_ref().map_or("CD", |d| d.kind);
            let msg = self
                .t("Song(s) {range} won't fit on the {disc}.\n\nThe disc holds {limit}, the list needs {used}.")
                .replace("{range}", &range)
                .replace("{disc}", disc_name)
                .replace("{limit}", &plan.limit_label)
                .replace("{used}", &plan.used_label);
            self.notify(ctx, msg);
        }
        self.last_overflow = over;
        let ratio = plan.used / plan.limit;
        if ratio >= 0.9 && over == 0 && !self.warned_almost_full {
            self.warned_almost_full = true;
            unsafe {
                let _ = windows::Win32::System::Diagnostics::Debug::MessageBeep(windows::Win32::UI::WindowsAndMessaging::MB_ICONASTERISK);
            }
        } else if ratio < 0.9 {
            self.warned_almost_full = false;
        }

        // Auto-burn once everything that fits has finished downloading.
        if self.burn == Burn::Waiting && !fit_busy {
            self.start_burn(ctx, &plan);
        }

        if let Some(msg) = self.alert.clone() {
            self.alert_window(ctx, &msg, &plan);
        }
        if self.check.is_some() {
            self.check_window(ctx);
        }

        egui::TopBottomPanel::bottom("burn").show(ctx, |ui| {
            ui.add_space(8.0);
            self.burn_panel(ui, ctx, &songs, &plan, disc.as_ref(), fit_busy, burning);
            ui.add_space(8.0);
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.add(egui::Image::new(&self.logo).fit_to_exact_size(egui::vec2(64.0, 64.0)));
                ui.vertical(|ui| {
                    ui.heading(egui::RichText::new("Puirkle CD Burner").size(28.0).strong());
                    ui.label(th(self.t("Paste YouTube links, they download as MP3, then press Burn.")));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                    let other = if self.lang == Lang::En { "🌐 ไทย" } else { "🌐 English" };
                    if ui.button(other).clicked() {
                        self.lang = if self.lang == Lang::En { Lang::Th } else { Lang::En };
                        self.save_settings();
                        if !self.drive_msg.is_empty() {
                            self.refresh_drives();
                        }
                    }
                });
            });
            ui.add_space(6.0);

            if let Some(msg) = &setup_msg {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(th(msg));
                });
                ui.add_space(6.0);
            } else if let Some(err) = &setup_err {
                ui.horizontal(|ui| {
                    ui.colored_label(ui.visuals().error_fg_color, format!("⚠ {err}"));
                    if ui.button(th(self.t("↻ Try again"))).clicked() {
                        start_setup(self.shared.clone(), ctx.clone(), self.lang);
                    }
                });
                ui.add_space(6.0);
            }

            // Paste box: anything pasted is added immediately.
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
                if ui.button(th(tr(self.lang, "🎵 Add MP3 files…"))).on_hover_text(th(tr(self.lang, "Add songs from your computer. You can also drag files onto this window."))).clicked() {
                    self.pick_files(ctx);
                }
                ui.label(th(tr(self.lang, "or drag MP3 files here")));
            });
            let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
            if !dropped.is_empty() {
                App::add_files(&self.shared, ctx, dropped);
            }
            ui.add_space(6.0);

            self.song_list(ui, &songs, &plan, burning);
        });

        if songs.iter().any(Song::busy) || burning || setup_msg.is_some() || self.burn == Burn::Waiting || self.check == Some(None) {
            ctx.request_repaint_after(Duration::from_millis(300));
        } else {
            ctx.request_repaint_after(Duration::from_secs(3)); // disc changes, storage size
        }
    }
}

impl App {
    fn alert_window(&mut self, ctx: &egui::Context, msg: &str, plan: &Plan) {
        let mut close = false;
        egui::Window::new(th(self.t("💿 Disc is full!")))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(thx(msg, 17.0, egui::Color32::PLACEHOLDER));
                ui.add_space(4.0);
                ui.label(th(self.t("Songs that don't fit are marked ⛔ and won't be burned.")));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button(th(self.t("OK"))).clicked() {
                        close = true;
                    }
                    if ui.button(th(self.t("🗑 Remove songs that don't fit"))).clicked() {
                        let keep: Vec<u64> = plan.fits.clone();
                        self.shared.lock().unwrap().songs.retain(|s| keep.contains(&s.uid) || matches!(s.status, Status::Failed(_)));
                        close = true;
                    }
                    if self.mode == Mode::Audio && ui.button(th(self.t("📁 Make an MP3 disc instead (fits ~6× more)"))).clicked() {
                        self.mode = Mode::Mp3;
                        self.save_settings();
                        close = true;
                    }
                });
            });
        if close {
            self.alert = None;
        }
    }

    fn check_window(&mut self, ctx: &egui::Context) {
        let (mut close, mut finish) = (false, false);
        egui::Window::new(th(self.t("🔍 Check")))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| match &self.check {
                Some(Some(report)) => {
                    for line in report.lines() {
                        let color = if line.starts_with('✖') {
                            ui.visuals().error_fg_color
                        } else if line.starts_with('⚠') {
                            ui.visuals().warn_fg_color
                        } else if line.starts_with('✔') {
                            GREEN
                        } else {
                            ui.visuals().weak_text_color()
                        };
                        ui.colored_label(color, line);
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if report.contains(burner::UNFINISHED) && ui.button(th(tr(self.lang, "✔ Finish disc"))).clicked() {
                            finish = true;
                        }
                        if ui.button(th(tr(self.lang, "📋 Copy"))).clicked() {
                            ui.ctx().copy_text(report.clone());
                        }
                        if ui.button(th(tr(self.lang, "📄 Open log"))).clicked() {
                            let _ = std::process::Command::new("notepad").arg(burner::log_path()).spawn();
                        }
                        if ui.button(th(tr(self.lang, "Close"))).clicked() {
                            close = true;
                        }
                    });
                }
                _ => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(th(tr(self.lang, "Checking the burner…")));
                    });
                }
            });
        if close {
            self.check = None;
        }
        if finish {
            self.start_finish(ctx);
        }
    }

    fn song_list(&mut self, ui: &mut egui::Ui, songs: &[Song], plan: &Plan, burning: bool) {
        if songs.is_empty() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| ui.label(thx(self.t("No songs yet. Paste a link above 🎵"), 18.0, ui.visuals().weak_text_color())));
            if let Some(note) = &self.note {
                ui.add_space(8.0);
                ui.vertical_centered(|ui| ui.label(thc(note, GREEN)));
            }
            return;
        }
        let l = self.lang;
        let mut action: Option<(usize, i32)> = None; // -1 up, +1 down, 0 remove, 2 retry
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            egui::Grid::new("songs").striped(true).num_columns(6).spacing([10.0, 6.0]).show(ui, |ui| {
                for (i, s) in songs.iter().enumerate() {
                    let wont_fit = plan.overflow.contains(&(i + 1));
                    ui.label(format!("{}.", i + 1));
                    let title: String = s.title.chars().take(55).collect();
                    if wont_fit {
                        ui.label(egui::RichText::new(title).strikethrough().weak()).on_hover_text(&s.title);
                    } else {
                        ui.label(th(title)).on_hover_text(th(&s.title));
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
                    if wont_fit {
                        ui.label(thc(tr(l, "⛔ Won't fit"), ui.visuals().error_fg_color)).on_hover_text(th(tr(l, "The disc is full. Remove songs above, or make an MP3 disc.")));
                    } else {
                        ui.label("");
                    }
                    ui.add_enabled_ui(!burning, |ui| {
                        ui.horizontal(|ui| {
                            if ui.small_button("⬆").on_hover_text(th(tr(l, "Move up"))).clicked() {
                                action = Some((i, -1));
                            }
                            if ui.small_button("⬇").on_hover_text(th(tr(l, "Move down"))).clicked() {
                                action = Some((i, 1));
                            }
                            if ui.small_button("🗑").on_hover_text(th(tr(l, "Remove"))).clicked() {
                                action = Some((i, 0));
                            }
                            if let Status::Failed(_) = s.status {
                                if ui.small_button("↻").on_hover_text(th(tr(l, "Retry"))).clicked() {
                                    action = Some((i, 2));
                                }
                            }
                        });
                    });
                    ui.end_row();
                }
            });
        });
        if let Some((i, a)) = action {
            let mut sh = self.shared.lock().unwrap();
            let uid = songs[i].uid;
            if let Some(i) = sh.songs.iter().position(|s| s.uid == uid) {
                match a {
                    -1 if i > 0 => sh.songs.swap(i, i - 1),
                    1 if i + 1 < sh.songs.len() => sh.songs.swap(i, i + 1),
                    0 => {
                        sh.songs.remove(i);
                    }
                    2 => {
                        let s = &mut sh.songs[i];
                        s.status = if s.id.is_some() { Status::Queued } else { Status::Resolving };
                    }
                    _ => {}
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn burn_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, songs: &[Song], plan: &Plan, disc: Option<&Disc>, fit_busy: bool, burning: bool) {
        let l = self.lang;
        let warn = ui.visuals().warn_fg_color;
        let error = ui.visuals().error_fg_color;

        // Disc in the drive.
        let audio_needs_cd = self.mode == Mode::Audio && disc.is_some_and(|d| !d.is_cd);
        ui.horizontal(|ui| {
            ui.label(th(tr(l, "Disc:")));
            match disc {
                None if self.drives.is_empty() => {
                    ui.weak("—");
                }
                None => {
                    ui.label(thc(tr(l, "No blank disc in the drive (insert a blank CD-R)"), ui.visuals().weak_text_color()));
                }
                Some(d) => {
                    let cap = if d.is_cd { format!("{} / {}", burner::fmt_sectors(d.sectors), fmt_bytes(d.data_bytes() as f64)) } else { fmt_bytes(d.data_bytes() as f64) };
                    let txt = format!("{} ({cap}), {}", d.kind, if d.blank { tr(l, "blank") } else { tr(l, "NOT blank") });
                    if d.blank { ui.label(thc(format!("✔ {txt}"), GREEN)) } else { ui.label(thc(format!("⚠ {txt}"), warn)) };
                }
            }
        });
        if audio_needs_cd {
            ui.label(thc(tr(l, "⚠ Audio CDs need a CD-R. That's a DVD: switch to MP3 disc, or insert a CD-R."), warn));
        } else if disc.is_some_and(|d| !d.is_cd) {
            ui.label(thc(tr(l, "⚠ Most car stereos can't play DVDs. Use a CD-R for the car."), warn));
        } else if disc.is_some_and(|d| d.kind == "CD-RW") {
            ui.label(thc(tr(l, "⚠ Car players often can't read CD-RW. Use a CD-R for the car."), warn));
        }

        // Capacity meter.
        let ratio = (plan.used / plan.limit) as f32;
        let over = !plan.overflow.is_empty();
        let fill = if over {
            error
        } else if ratio >= 0.9 {
            warn
        } else {
            ui.visuals().selection.bg_fill
        };
        ui.horizontal(|ui| {
            ui.label(th(tr(l, "{n} songs").replace("{n}", &songs.len().to_string())));
            ui.add(
                egui::ProgressBar::new(ratio.min(1.0))
                    .text(
                        tr(l, "{used} of {limit} used ({pct}%)")
                            .replace("{used}", &plan.used_label)
                            .replace("{limit}", &plan.limit_label)
                            .replace("{pct}", &format!("{:.0}", ratio * 100.0)),
                    )
                    .fill(fill)
                    .desired_width(ui.available_width()),
            );
        });
        if over {
            ui.label(thc(tr(l, "⛔ Disc full: {n} song(s) won't fit and will be left off.").replace("{n}", &plan.overflow.len().to_string()), error));
        } else if ratio >= 0.9 {
            ui.label(thc(tr(l, "⚠ Disc almost full."), warn));
        }

        let before = (self.mode, self.eject, self.even_volume, self.auto_clean);
        ui.add_enabled_ui(!burning, |ui| {
            ui.horizontal(|ui| {
                ui.label(th(tr(l, "Make:")));
                ui.radio_value(&mut self.mode, Mode::Audio, th(tr(l, "🎵 Audio CD"))).on_hover_text(th(tr(l, "Plays in every CD player, including any car stereo. Up to 80 minutes. CD-R only.")));
                ui.radio_value(&mut self.mode, Mode::Mp3, th(tr(l, "📁 MP3 disc"))).on_hover_text(th(tr(l, "About 120 songs on one CD-R. Needs a car stereo that plays MP3 (most made after 2005).")));
                ui.separator();
                ui.checkbox(&mut self.even_volume, th(tr(l, "Even volume"))).on_hover_text(th(tr(l, "Every song plays at the same loudness, so you don't have to touch the volume while driving.")));
                ui.checkbox(&mut self.auto_clean, th(tr(l, "Auto clean up"))).on_hover_text(th(tr(l, "Deletes the burned songs' MP3s and temporary files when the burn finishes, to free disk space.")));
                ui.checkbox(&mut self.eject, th(tr(l, "Eject when done")));
            });
            ui.horizontal(|ui| {
                ui.label(th(tr(l, "Burner:")));
                if self.drives.is_empty() {
                    ui.label(thc(&self.drive_msg, warn));
                } else {
                    let before = self.drive;
                    egui::ComboBox::from_id_salt("drive").width(260.0).selected_text(&self.drives[self.drive].name).show_ui(ui, |ui| {
                        for (i, d) in self.drives.iter().enumerate() {
                            ui.selectable_value(&mut self.drive, i, &d.name);
                        }
                    });
                    if before != self.drive {
                        self.sync_watch();
                    }
                }
                if ui.button("⟳").on_hover_text(th(tr(l, "Look for drives again"))).clicked() {
                    self.refresh_drives();
                }
                if ui.add_enabled(!self.drives.is_empty(), egui::Button::new(th(tr(l, "🔍 Check burner")))).on_hover_text(th(tr(l, "Tests the burner and disc without writing anything."))).clicked() {
                    self.start_check(ctx);
                }
                if ui.add_enabled(!self.drives.is_empty() && !burning, egui::Button::new(th(tr(l, "💿 Check CD")))).on_hover_text(th(tr(l, "Reads the disc in the drive: is it finished, how many songs."))).clicked() {
                    self.start_check_cd(ctx);
                }
                if ui.button(th(tr(l, "📂 Open MP3 folder"))).clicked() {
                    let _ = std::process::Command::new("explorer").arg(download::music_dir()).spawn();
                }
                let any_busy = songs.iter().any(Song::busy);
                if self.storage.0 > 0
                    && ui
                        .add_enabled(!any_busy, egui::Button::new(th(tr(l, "🗑 Clean up {size}").replace("{size}", &fmt_bytes(self.storage.0 as f64)))))
                        .on_hover_text(th(tr(l, "Delete all saved MP3s now.")))
                        .clicked()
                {
                    let size = self.storage.0;
                    let n = download::clear_music_dir();
                    download::clean_leftovers();
                    // Songs whose file is gone have to be downloaded again.
                    for s in self.shared.lock().unwrap().songs.iter_mut() {
                        if s.status == Status::Ready && !s.local && s.file.as_ref().is_some_and(|f| !f.exists()) {
                            s.file = None;
                            s.status = Status::Queued;
                        }
                    }
                    self.storage = (download::music_dir_size(), Instant::now());
                    self.note = Some(tr(l, "Deleted {n} MP3s, freed {size}.").replace("{n}", &n.to_string()).replace("{size}", &fmt_bytes(size as f64)));
                }
            });
        });
        if before != (self.mode, self.eject, self.even_volume, self.auto_clean) {
            self.save_settings();
        }
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            let n = plan.fits.len();
            let can = !burning && !self.drives.is_empty() && n > 0 && !audio_needs_cd;
            let mut text = tr(l, "🔥 Burn {n} songs").replace("{n}", &n.to_string());
            if fit_busy {
                text += tr(l, " (after downloads)");
            }
            let btn = egui::Button::new(thx(text, 20.0, egui::Color32::WHITE))
                .fill(egui::Color32::from_rgb(200, 70, 40))
                .min_size(egui::vec2(260.0, 44.0));
            if self.burn == Burn::Waiting {
                if ui.add_sized([260.0, 44.0], egui::Button::new(th(tr(l, "✖ Cancel auto-burn")))).clicked() {
                    self.burn = Burn::Idle;
                }
            } else if ui.add_enabled(can, btn).clicked() {
                self.note = None;
                if fit_busy {
                    self.burn = Burn::Waiting;
                } else {
                    self.start_burn(ctx, plan);
                }
            }
            match self.burn.clone() {
                Burn::Idle => {}
                Burn::Waiting => {
                    ui.spinner();
                    ui.label(th(tr(l, "Waiting for downloads, then burning automatically…")));
                }
                Burn::Working(m) => {
                    ui.spinner();
                    ui.label(th(m));
                }
                Burn::Done(m) => {
                    ui.label(thc(m, GREEN));
                }
                Burn::Failed(m) => {
                    ui.vertical(|ui| {
                        ui.label(thc(format!("{}: {m}", tr(l, "Burn failed")), error));
                        ui.horizontal(|ui| {
                            if ui.small_button(th(tr(l, "📋 Copy error"))).clicked() {
                                ui.ctx().copy_text(m.clone());
                            }
                            if ui.small_button(th(tr(l, "🔍 Check burner"))).clicked() {
                                self.start_check(ctx);
                            }
                        });
                    });
                }
            }
        });
    }
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--list-drives" || a == "--check") {
        // Release builds have no console of their own; print into the terminal that started us.
        // (Only if output wasn't already redirected to a file or pipe.)
        unsafe {
            use windows::Win32::System::Console::*;
            let out = GetStdHandle(STD_OUTPUT_HANDLE).unwrap_or_default();
            if out.is_invalid() || out.0.is_null() {
                let _ = AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
        match burner::list_drives() {
            Ok(drives) => {
                for d in &drives {
                    println!("{}  [{}]", d.name, d.id);
                    if args.iter().any(|a| a == "--check") {
                        println!("{}\n", burner::diagnose(&d.id));
                    }
                }
            }
            Err(e) => println!("error: {e}"),
        }
        if burner::list_drives().map(|d| d.is_empty()).unwrap_or(false) {
            println!("No CD/DVD burner found.");
        }
        return Ok(());
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([940.0, 600.0]).with_min_inner_size([720.0, 440.0]).with_title("Puirkle CD Burner").with_icon({
            let (rgba, width, height) = decode_icon();
            egui::IconData { rgba, width, height }
        }),
        ..Default::default()
    };
    eframe::run_native("Puirkle CD Burner", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(min: f64) -> Song {
        Song { uid: NEXT_UID.fetch_add(1, Ordering::Relaxed), url: String::new(), id: None, title: "t".into(), duration: Some(min * 60.0), file: None, status: Status::Queued, local: false }
    }

    #[test]
    fn audio_cd_overflows_after_80_minutes() {
        let songs: Vec<Song> = (0..20).map(|_| song(5.0)).collect(); // 100 min
        let p = plan_for(Mode::Audio, Lang::En, &songs, None);
        assert_eq!(p.fits.len(), 15); // 15 * (5:00 + 2 s gap) = 75:30, 16 = 80:32
        assert_eq!(p.overflow, (16..=20).collect::<Vec<_>>());
    }

    #[test]
    fn mp3_cd_fits_about_120_songs() {
        let songs: Vec<Song> = (0..200).map(|_| song(4.0)).collect();
        let cd = plan_for(Mode::Mp3, Lang::En, &songs, None);
        assert!((110..=135).contains(&cd.fits.len()), "cd fits {}", cd.fits.len());
        let dvd = Disc { kind: "DVD+R", is_cd: false, blank: true, sectors: 2_295_104 };
        assert!(plan_for(Mode::Mp3, Lang::En, &songs, Some(&dvd)).overflow.is_empty());
    }

    #[test]
    fn failed_songs_dont_count() {
        let mut songs: Vec<Song> = (0..17).map(|_| song(5.0)).collect();
        songs[0].status = Status::Failed("x".into());
        songs[1].status = Status::Failed("x".into());
        let p = plan_for(Mode::Audio, Lang::En, &songs, None);
        assert_eq!(p.fits.len(), 15);
        assert!(p.overflow.is_empty());
    }

    #[test]
    fn thai_labels_translate_and_keep_placeholders() {
        let th = tr(Lang::Th, "🔥 Burn {n} songs");
        assert!(th.contains("{n}") && th.contains("เบิร์น"));
        assert_eq!(tr(Lang::En, "🔥 Burn {n} songs"), "🔥 Burn {n} songs");
    }
}
