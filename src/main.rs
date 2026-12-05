#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod burner;
mod download;
mod tools;

use burner::Disc;
use eframe::egui;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PARALLEL_DOWNLOADS: usize = 3;
const DEFAULT_CD_BYTES: u64 = 700 * 1024 * 1024;
/// Rough MP3 size before a song is downloaded (best-quality VBR ≈ 250 kbps).
const MP3_BYTES_PER_SEC: f64 = 32_000.0;
static ICON_PNG: &[u8] = include_bytes!("../branding/icon-256.png");

fn decode_icon() -> (Vec<u8>, u32, u32) {
    let img = image::load_from_memory(ICON_PNG).expect("icon").to_rgba8();
    let (w, h) = img.dimensions();
    (img.into_raw(), w, h)
}

const GREEN: egui::Color32 = egui::Color32::from_rgb(80, 200, 120);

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

struct App {
    shared: Arc<Mutex<Shared>>,
    watch_drive: Arc<Mutex<Option<String>>>,
    watch_paused: Arc<AtomicBool>,
    input: String,
    drives: Vec<burner::Drive>,
    drive: usize,
    drive_msg: String,
    mode: Mode,
    eject: bool,
    burn: Burn,
    /// Number of songs that didn't fit last frame; an increase triggers the alert.
    last_overflow: usize,
    alert: Option<String>,
    warned_almost_full: bool,
    logo: egui::TextureHandle,
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        let mut style = (*cc.egui_ctx.style()).clone();
        style.text_styles.iter_mut().for_each(|(_, f)| f.size *= 1.15);
        style.spacing.button_padding = egui::vec2(10.0, 6.0);
        cc.egui_ctx.set_style(style);

        let shared = Arc::new(Mutex::new(Shared::default()));
        for _ in 0..PARALLEL_DOWNLOADS {
            let (s, ctx) = (shared.clone(), cc.egui_ctx.clone());
            std::thread::spawn(move || download_worker(s, ctx));
        }
        start_setup(shared.clone(), cc.egui_ctx.clone());

        let watch_drive = Arc::new(Mutex::new(None));
        let watch_paused = Arc::new(AtomicBool::new(false));
        {
            let (d, p, s, ctx) = (watch_drive.clone(), watch_paused.clone(), shared.clone(), cc.egui_ctx.clone());
            std::thread::spawn(move || {
                burner::watch_disc(d, p, |disc| {
                    s.lock().unwrap().disc = disc;
                    ctx.request_repaint();
                })
            });
        }

        let mut app = App {
            shared,
            watch_drive,
            watch_paused,
            input: String::new(),
            drives: vec![],
            drive: 0,
            drive_msg: String::new(),
            mode: Mode::Audio,
            eject: true,
            burn: Burn::Idle,
            last_overflow: 0,
            alert: None,
            warned_almost_full: false,
            logo: {
                let (rgba, w, h) = decode_icon();
                cc.egui_ctx.load_texture("logo", egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba), Default::default())
            },
        };
        app.refresh_drives();
        app
    }

    fn refresh_drives(&mut self) {
        match burner::list_drives() {
            Ok(d) if d.is_empty() => self.drive_msg = "No CD/DVD burner found. Plug one in, then press ⟳.".into(),
            Ok(d) => {
                self.drives = d;
                self.drive_msg.clear();
            }
            Err(e) => self.drive_msg = format!("Can't read CD drives: {e}"),
        }
        self.drive = self.drive.min(self.drives.len().saturating_sub(1));
        self.sync_watch();
    }

    fn sync_watch(&self) {
        *self.watch_drive.lock().unwrap() = self.drives.get(self.drive).map(|d| d.id.clone());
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
            });
        }
    }

    fn plan(&self, songs: &[Song], disc: Option<&Disc>) -> Plan {
        plan_for(self.mode, songs, disc)
    }
}

fn plan_for(mode: Mode, songs: &[Song], disc: Option<&Disc>) -> Plan {
        let (limit, limit_label) = match (mode, disc) {
            (Mode::Audio, Some(d)) if d.is_cd => (d.sectors as f64, format!("{} on this {}", burner::fmt_sectors(d.sectors), d.kind)),
            (Mode::Audio, _) => (burner::CD_SECTORS as f64, "80:00 (CD-R)".to_string()),
            // Leave ~2% for the file system.
            (Mode::Mp3, Some(d)) => (d.data_bytes() as f64 * 0.98, format!("{} on this {}", fmt_bytes(d.data_bytes() as f64), d.kind)),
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
            self.burn = Burn::Failed("No songs are ready to burn.".into());
            return;
        }
        let (mode, eject, shared, ctx, paused) = (self.mode, self.eject, self.shared.clone(), ctx.clone(), self.watch_paused.clone());
        self.burn = Burn::Working("Starting…".into());
        paused.store(true, Ordering::Relaxed); // don't poke the drive while it burns
        std::thread::spawn(move || {
            let set = |b: Burn| {
                shared.lock().unwrap().burn = Some(b);
                ctx.request_repaint();
            };
            let result = match mode {
                Mode::Audio => burn_audio_cd(&drive, &songs, eject, &set),
                Mode::Mp3 => burn_mp3_cd(&drive, &songs, eject, &set),
            };
            paused.store(false, Ordering::Relaxed);
            set(match result {
                Ok(()) => Burn::Done(format!("Done! {} songs burned. Enjoy your disc 🎉", songs.len())),
                Err(e) => Burn::Failed(e),
            });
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

fn start_setup(shared: Arc<Mutex<Shared>>, ctx: egui::Context) {
    {
        let mut sh = shared.lock().unwrap();
        sh.setup_err = None;
        sh.setup_msg = Some("Getting ready…".into());
    }
    std::thread::spawn(move || {
        let status = |m: String| {
            shared.lock().unwrap().setup_msg = Some(m);
            ctx.request_repaint();
        };
        let r = tools::setup(&status);
        let mut sh = shared.lock().unwrap();
        sh.setup_msg = None;
        sh.setup_err = r.err();
        ctx.request_repaint();
    });
}

fn burn_audio_cd(drive: &burner::Drive, songs: &[Song], eject: bool, set: &dyn Fn(Burn)) -> Result<(), String> {
    let tools = tools::locate()?;
    let tmp = std::env::temp_dir().join(format!("puirkle-cd-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let mut raws = Vec::new();
    for (i, s) in songs.iter().enumerate() {
        set(Burn::Working(format!("Preparing CD audio {}/{}: {}", i + 1, songs.len(), s.title)));
        let raw = tmp.join(format!("{:03}.raw", i + 1));
        if let Err(e) = download::to_cd_audio(&tools, s.file.as_ref().unwrap(), &raw) {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(format!("{}: {e}", s.title));
        }
        raws.push(raw);
    }
    let n = raws.len();
    let r = burner::burn_audio(&drive.id, &raws, eject, |t| {
        set(Burn::Working(format!("🔥 Burning track {t} of {n}: {}  (don't open the drive)", songs[t - 1].title)))
    });
    let _ = std::fs::remove_dir_all(&tmp);
    r
}

fn burn_mp3_cd(drive: &burner::Drive, songs: &[Song], eject: bool, set: &dyn Fn(Burn)) -> Result<(), String> {
    set(Burn::Working("Collecting MP3 files…".into()));
    let stage = download::music_dir().join(format!(".burn-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&stage);
    std::fs::create_dir_all(&stage).map_err(|e| e.to_string())?;
    for (i, s) in songs.iter().enumerate() {
        let src = s.file.as_ref().unwrap();
        // Joliet allows 64-char names; keep track order with a number prefix.
        let dst = stage.join(format!("{:03} - {}.mp3", i + 1, download::safe_name(&s.title, 50)));
        if std::fs::hard_link(src, &dst).is_err() {
            std::fs::copy(src, &dst).map_err(|e| e.to_string())?;
        }
    }
    set(Burn::Working(format!("🔥 Burning {} MP3s… this takes a few minutes (don't open the drive)", songs.len())));
    let r = burner::burn_data(&drive.id, &stage, "PUIRKLE MIX", eject);
    let _ = std::fs::remove_dir_all(&stage);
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
            }
            (sh.songs.clone(), sh.disc.clone(), sh.setup_msg.clone(), sh.setup_err.clone())
        };
        let burning = matches!(self.burn, Burn::Working(_));
        let plan = self.plan(&songs, disc.as_ref());
        let fit_busy = songs.iter().any(|s| s.busy() && plan.fits.contains(&s.uid));

        // ---- Disc-full notification ----
        let over = plan.overflow.len();
        if over > self.last_overflow {
            let first = plan.overflow[0];
            let last = *plan.overflow.last().unwrap();
            let which = if first == last { format!("Song {first} doesn't") } else { format!("Songs {first}–{last} don't") };
            let disc_name = disc.as_ref().map_or("CD", |d| d.kind);
            self.notify(ctx, format!("{which} fit on the {disc_name}.\n\nThe disc holds {}, the list needs {}.", plan.limit_label, plan.used_label));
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
                    ui.label("Paste YouTube links, they download as MP3, then press Burn.");
                });
            });
            ui.add_space(6.0);

            if let Some(msg) = &setup_msg {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(msg);
                });
                ui.add_space(6.0);
            } else if let Some(err) = &setup_err {
                ui.horizontal(|ui| {
                    ui.colored_label(ui.visuals().error_fg_color, format!("⚠ {err}"));
                    if ui.button("↻ Try again").clicked() {
                        start_setup(self.shared.clone(), ctx.clone());
                    }
                });
                ui.add_space(6.0);
            }

            // Paste box: anything pasted is added immediately.
            ui.horizontal(|ui| {
                let edit = ui.add(
                    egui::TextEdit::multiline(&mut self.input)
                        .hint_text("Paste YouTube links here (one or many, playlists work too)")
                        .desired_rows(2)
                        .desired_width(ui.available_width() - 90.0),
                );
                let pasted = edit.changed() && ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Paste(_))));
                let enter = edit.has_focus() && ctx.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
                if (ui.add_sized([80.0, 40.0], egui::Button::new("➕ Add")).clicked() || pasted || enter) && self.input.contains("http") {
                    let text = std::mem::take(&mut self.input);
                    self.add_links(&text);
                }
            });
            ui.add_space(6.0);

            self.song_list(ui, &songs, &plan, burning);
        });

        if songs.iter().any(Song::busy) || burning || setup_msg.is_some() || self.burn == Burn::Waiting {
            ctx.request_repaint_after(Duration::from_millis(300));
        }
    }
}

impl App {
    fn alert_window(&mut self, ctx: &egui::Context, msg: &str, plan: &Plan) {
        let mut close = false;
        egui::Window::new("💿 Disc is full!")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(egui::RichText::new(msg).size(17.0));
                ui.add_space(4.0);
                ui.label("Songs that don't fit are marked ⛔ and won't be burned.");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() {
                        close = true;
                    }
                    if ui.button("🗑 Remove songs that don't fit").clicked() {
                        let keep: Vec<u64> = plan.fits.clone();
                        self.shared.lock().unwrap().songs.retain(|s| keep.contains(&s.uid) || matches!(s.status, Status::Failed(_)));
                        close = true;
                    }
                    if self.mode == Mode::Audio && ui.button("📁 Make an MP3 disc instead (fits ~10× more)").clicked() {
                        self.mode = Mode::Mp3;
                        close = true;
                    }
                });
            });
        if close {
            self.alert = None;
        }
    }

    fn song_list(&mut self, ui: &mut egui::Ui, songs: &[Song], plan: &Plan, burning: bool) {
        if songs.is_empty() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| ui.label(egui::RichText::new("No songs yet. Paste a link above 🎵").weak().size(18.0)));
            return;
        }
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
                        ui.label(title).on_hover_text(&s.title);
                    }
                    ui.label(s.duration.map(fmt_secs).unwrap_or_default());
                    match &s.status {
                        Status::Resolving => {
                            ui.label("⏳ Waiting");
                        }
                        Status::Downloading(p) if *p < 0.0 => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label("Finding…");
                            });
                        }
                        Status::Queued => {
                            ui.label("⏳ Waiting");
                        }
                        Status::Downloading(p) => {
                            ui.add(egui::ProgressBar::new(*p).desired_width(130.0).show_percentage());
                        }
                        Status::Ready => {
                            ui.colored_label(GREEN, "✔ Ready");
                        }
                        Status::Failed(e) => {
                            ui.colored_label(ui.visuals().error_fg_color, "✖ Failed").on_hover_text(e);
                        }
                    }
                    if wont_fit {
                        ui.colored_label(ui.visuals().error_fg_color, "⛔ Won't fit").on_hover_text("The disc is full. Remove songs above, or make an MP3 disc.");
                    } else {
                        ui.label("");
                    }
                    ui.add_enabled_ui(!burning, |ui| {
                        ui.horizontal(|ui| {
                            if ui.small_button("⬆").on_hover_text("Move up").clicked() {
                                action = Some((i, -1));
                            }
                            if ui.small_button("⬇").on_hover_text("Move down").clicked() {
                                action = Some((i, 1));
                            }
                            if ui.small_button("🗑").on_hover_text("Remove").clicked() {
                                action = Some((i, 0));
                            }
                            if let Status::Failed(_) = s.status {
                                if ui.small_button("↻").on_hover_text("Retry").clicked() {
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
        // Disc in the drive.
        let audio_needs_cd = self.mode == Mode::Audio && disc.is_some_and(|d| !d.is_cd);
        ui.horizontal(|ui| {
            ui.label("Disc:");
            match disc {
                None if self.drives.is_empty() => {
                    ui.weak("—");
                }
                None => {
                    ui.weak("No blank disc in the drive (insert a CD-R or DVD-R)");
                }
                Some(d) => {
                    let cap = if d.is_cd { format!("{} / {}", burner::fmt_sectors(d.sectors), fmt_bytes(d.data_bytes() as f64)) } else { fmt_bytes(d.data_bytes() as f64) };
                    let txt = format!("{} ({cap}){}", d.kind, if d.blank { ", blank" } else { ", NOT blank" });
                    if d.blank { ui.colored_label(GREEN, format!("✔ {txt}")) } else { ui.colored_label(ui.visuals().warn_fg_color, format!("⚠ {txt}")) };
                }
            }
        });
        if audio_needs_cd {
            ui.colored_label(ui.visuals().warn_fg_color, "⚠ Audio CDs need a CD-R. That's a DVD: switch to MP3 disc, or insert a CD-R.");
        }

        // Capacity meter.
        let ratio = (plan.used / plan.limit) as f32;
        let over = !plan.overflow.is_empty();
        let fill = if over {
            ui.visuals().error_fg_color
        } else if ratio >= 0.9 {
            ui.visuals().warn_fg_color
        } else {
            ui.visuals().selection.bg_fill
        };
        ui.horizontal(|ui| {
            ui.label(format!("{} songs", songs.len()));
            ui.add(
                egui::ProgressBar::new(ratio.min(1.0))
                    .text(format!("{} of {} used ({:.0}%)", plan.used_label, plan.limit_label, ratio * 100.0))
                    .fill(fill)
                    .desired_width(ui.available_width()),
            );
        });
        if over {
            ui.colored_label(ui.visuals().error_fg_color, format!("⛔ Disc full: {} song(s) won't fit and will be left off.", plan.overflow.len()));
        } else if ratio >= 0.9 {
            ui.colored_label(ui.visuals().warn_fg_color, "⚠ Disc almost full.");
        }

        ui.add_enabled_ui(!burning, |ui| {
            ui.horizontal(|ui| {
                ui.label("Make:");
                ui.radio_value(&mut self.mode, Mode::Audio, "🎵 Audio CD").on_hover_text("Plays in any CD player. Up to 80 minutes. CD-R only.");
                ui.radio_value(&mut self.mode, Mode::Mp3, "📁 MP3 disc").on_hover_text("CD-R: ~150 songs. DVD-R: ~1000 songs. Needs an MP3-capable player (most car stereos).");
                ui.separator();
                ui.checkbox(&mut self.eject, "Eject when done");
            });
            ui.horizontal(|ui| {
                ui.label("Burner:");
                if self.drives.is_empty() {
                    ui.colored_label(ui.visuals().warn_fg_color, &self.drive_msg);
                } else {
                    let before = self.drive;
                    egui::ComboBox::from_id_salt("drive").width(300.0).selected_text(&self.drives[self.drive].name).show_ui(ui, |ui| {
                        for (i, d) in self.drives.iter().enumerate() {
                            ui.selectable_value(&mut self.drive, i, &d.name);
                        }
                    });
                    if before != self.drive {
                        self.sync_watch();
                    }
                }
                if ui.button("⟳").on_hover_text("Look for drives again").clicked() {
                    self.refresh_drives();
                }
                if ui.button("📂 Open MP3 folder").clicked() {
                    let _ = std::process::Command::new("explorer").arg(download::music_dir()).spawn();
                }
            });
        });
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            let n = plan.fits.len();
            let can = !burning && !self.drives.is_empty() && n > 0 && !audio_needs_cd;
            let mut text = format!("🔥 Burn {n} song{}", if n == 1 { "" } else { "s" });
            if fit_busy {
                text += " (after downloads)";
            }
            let btn = egui::Button::new(egui::RichText::new(text).size(20.0).strong().color(egui::Color32::WHITE))
                .fill(egui::Color32::from_rgb(200, 70, 40))
                .min_size(egui::vec2(260.0, 44.0));
            if self.burn == Burn::Waiting {
                if ui.add_sized([260.0, 44.0], egui::Button::new("✖ Cancel auto-burn")).clicked() {
                    self.burn = Burn::Idle;
                }
            } else if ui.add_enabled(can, btn).clicked() {
                if fit_busy {
                    self.burn = Burn::Waiting;
                } else {
                    self.start_burn(ctx, plan);
                }
            }
            match &self.burn {
                Burn::Idle => {}
                Burn::Waiting => {
                    ui.spinner();
                    ui.label("Waiting for downloads, then burning automatically…");
                }
                Burn::Working(m) => {
                    ui.spinner();
                    ui.label(m);
                }
                Burn::Done(m) => {
                    ui.colored_label(GREEN, m);
                }
                Burn::Failed(m) => {
                    ui.colored_label(ui.visuals().error_fg_color, m);
                }
            }
        });
    }
}

fn main() -> eframe::Result {
    if std::env::args().any(|a| a == "--list-drives") {
        match burner::list_drives() {
            Ok(d) => d.iter().for_each(|d| println!("{}  [{}]", d.name, d.id)),
            Err(e) => println!("error: {e}"),
        }
        return Ok(());
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([860.0, 640.0]).with_min_inner_size([640.0, 480.0]).with_title("Puirkle CD Burner").with_icon({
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
        Song { uid: NEXT_UID.fetch_add(1, Ordering::Relaxed), url: String::new(), id: None, title: "t".into(), duration: Some(min * 60.0), file: None, status: Status::Queued }
    }

    #[test]
    fn audio_cd_overflows_after_80_minutes() {
        let songs: Vec<Song> = (0..20).map(|_| song(5.0)).collect(); // 100 min
        let p = plan_for(Mode::Audio, &songs, None);
        assert_eq!(p.fits.len(), 15); // 15 * (5:00 + 2 s gap) = 75:30, 16 = 80:32
        assert_eq!(p.overflow, (16..=20).collect::<Vec<_>>());
    }

    #[test]
    fn dvd_holds_far_more_mp3s_than_cd() {
        let songs: Vec<Song> = (0..400).map(|_| song(4.0)).collect();
        let cd = plan_for(Mode::Mp3, &songs, None);
        let dvd = Disc { kind: "DVD+R", is_cd: false, blank: true, sectors: 2_295_104 };
        let on_dvd = plan_for(Mode::Mp3, &songs, Some(&dvd));
        assert!(cd.fits.len() > 80 && cd.fits.len() < 120, "cd fits {}", cd.fits.len());
        assert!(on_dvd.fits.len() >= 400 / 2, "dvd fits {}", on_dvd.fits.len());
        assert!(on_dvd.overflow.len() < cd.overflow.len());
    }

    #[test]
    fn failed_songs_dont_count() {
        let mut songs: Vec<Song> = (0..17).map(|_| song(5.0)).collect();
        songs[0].status = Status::Failed("x".into());
        songs[1].status = Status::Failed("x".into());
        let p = plan_for(Mode::Audio, &songs, None);
        assert_eq!(p.fits.len(), 15);
        assert!(p.overflow.is_empty());
    }
}
