//! Installer / uninstaller for Puirkle CD Burner or Puirkle USB Music (chosen at
//! build time, see build.rs). Per-user install, no admin needed.
//!   <App>-Setup.exe                        install (window)
//!   <App>-Setup.exe --silent               install without a window
//!   uninstall.exe --uninstall [--silent]   remove it again
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use windows::core::{Interface, HSTRING, PCWSTR};
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::*;

static APP_EXE: &[u8] = include_bytes!(env!("PUIRKLE_APP_EXE"));
static ICON_PNG: &[u8] = include_bytes!(env!("PUIRKLE_ICON_PNG"));

const NAME: &str = env!("PUIRKLE_NAME");
/// Folder, exe and registry name: PuirkleCDBurner / PuirkleUSBMusic.
const ID: &str = env!("PUIRKLE_ID");
const TAGLINE: &str = env!("PUIRKLE_TAGLINE");
const EXE: &str = concat!(env!("PUIRKLE_ID"), ".exe");
const UNINSTALL_KEY: &str = concat!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\", env!("PUIRKLE_ID"));
const VERSION: &str = env!("PUIRKLE_VERSION");
const NO_WINDOW: u32 = 0x0800_0000;

fn local_appdata() -> PathBuf {
    PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into()))
}

fn install_dir() -> PathBuf {
    // Lets tests install somewhere harmless.
    if let Ok(d) = std::env::var("PUIRKLE_INSTALL_DIR") {
        return PathBuf::from(d);
    }
    local_appdata().join("Programs").join(ID)
}

fn known_folder(id: &windows::core::GUID) -> Result<PathBuf, String> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None).map_err(|e| e.message())?;
        let s = p.to_string().map_err(|e| e.to_string())?;
        CoTaskMemFree(Some(p.0 as *const _));
        Ok(PathBuf::from(s))
    }
}

fn shortcut_paths() -> Result<(PathBuf, PathBuf), String> {
    let lnk = format!("{NAME}.lnk");
    Ok((known_folder(&FOLDERID_Programs)?.join(&lnk), known_folder(&FOLDERID_Desktop)?.join(&lnk)))
}

fn make_shortcut(lnk: &Path, target: &Path) -> Result<(), String> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(|e| e.message())?;
        link.SetPath(&HSTRING::from(target.as_os_str())).map_err(|e| e.message())?;
        link.SetWorkingDirectory(&HSTRING::from(target.parent().unwrap().as_os_str())).map_err(|e| e.message())?;
        link.SetIconLocation(&HSTRING::from(target.as_os_str()), 0).map_err(|e| e.message())?;
        link.SetDescription(&HSTRING::from(TAGLINE)).map_err(|e| e.message())?;
        let file: IPersistFile = link.cast().map_err(|e| e.message())?;
        file.Save(&HSTRING::from(lnk.as_os_str()), true).map_err(|e| e.message())?;
    }
    Ok(())
}

fn reg_set(key: HKEY, name: &str, value: &str) {
    let wide: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
    let bytes = unsafe { std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2) };
    unsafe {
        let _ = RegSetValueExW(key, &HSTRING::from(name), None, REG_SZ, Some(bytes));
    }
}

fn reg_set_dword(key: HKEY, name: &str, value: u32) {
    unsafe {
        let _ = RegSetValueExW(key, &HSTRING::from(name), None, REG_DWORD, Some(&value.to_le_bytes()));
    }
}

/// Add the "Apps & features" entry so it can be uninstalled like any other app.
fn register(dir: &Path) -> Result<(), String> {
    unsafe {
        let mut key = HKEY::default();
        let r = RegCreateKeyExW(HKEY_CURRENT_USER, &HSTRING::from(UNINSTALL_KEY), None, PCWSTR::null(), REG_OPTION_NON_VOLATILE, KEY_WRITE, None, &mut key, None);
        if r.is_err() {
            return Err(format!("Couldn't register the app (error {})", r.0));
        }
        let exe = dir.join(EXE);
        let un = dir.join("uninstall.exe");
        reg_set(key, "DisplayName", NAME);
        reg_set(key, "DisplayVersion", VERSION);
        reg_set(key, "Publisher", "Puirkle");
        reg_set(key, "DisplayIcon", &exe.to_string_lossy());
        reg_set(key, "InstallLocation", &dir.to_string_lossy());
        reg_set(key, "UninstallString", &format!("\"{}\" --uninstall", un.display()));
        reg_set(key, "QuietUninstallString", &format!("\"{}\" --uninstall --silent", un.display()));
        reg_set_dword(key, "NoModify", 1);
        reg_set_dword(key, "NoRepair", 1);
        reg_set_dword(key, "EstimatedSize", (APP_EXE.len() / 1024) as u32);
        let _ = RegCloseKey(key);
    }
    Ok(())
}

fn close_running_app() {
    let _ = std::process::Command::new("taskkill").creation_flags(NO_WINDOW).args(["/IM", EXE, "/F"]).output();
    std::thread::sleep(std::time::Duration::from_millis(400));
}

fn install(desktop: bool, step: &dyn Fn(&str)) -> Result<PathBuf, String> {
    let dir = install_dir();
    step(&format!("Closing {NAME} if it's open…"));
    close_running_app();
    step("Copying files…");
    std::fs::create_dir_all(&dir).map_err(|e| format!("Can't create {}: {e}", dir.display()))?;
    let exe = dir.join(EXE);
    std::fs::write(&exe, APP_EXE).map_err(|e| format!("Can't write {}: {e}", exe.display()))?;
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let un = dir.join("uninstall.exe");
    if me != un {
        std::fs::copy(&me, &un).map_err(|e| format!("Can't write the uninstaller: {e}"))?;
    }
    step("Adding shortcuts…");
    let (start, desk) = shortcut_paths()?;
    make_shortcut(&start, &exe)?;
    if desktop {
        make_shortcut(&desk, &exe)?;
    } else {
        let _ = std::fs::remove_file(&desk);
    }
    step("Registering…");
    register(&dir)?;
    Ok(exe)
}

fn uninstall(remove_tools: bool, step: &dyn Fn(&str)) -> Result<(), String> {
    let dir = install_dir();
    step(&format!("Closing {NAME} if it's open…"));
    close_running_app();
    step("Removing shortcuts…");
    if let Ok((start, desk)) = shortcut_paths() {
        let _ = std::fs::remove_file(start);
        let _ = std::fs::remove_file(desk);
    }
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(UNINSTALL_KEY));
    }
    if remove_tools {
        step("Removing the music tools…");
        let _ = std::fs::remove_dir_all(local_appdata().join(ID));
    }
    step("Removing files…");
    let _ = std::fs::remove_file(dir.join(EXE));
    // We may be running from inside `dir`, so let cmd delete it once we've exited.
    let _ = std::process::Command::new("cmd")
        .creation_flags(NO_WINDOW)
        .raw_arg(format!("/C ping 127.0.0.1 -n 3 >nul & rmdir /s /q \"{}\"", dir.display()))
        .spawn();
    Ok(())
}

// ---------------------------------------------------------------- UI

#[derive(Clone, PartialEq)]
enum Stage {
    Ask,
    Working(String),
    Done,
    Failed(String),
}

struct Ui {
    uninstalling: bool,
    desktop: bool,
    launch: bool,
    remove_tools: bool,
    stage: Arc<Mutex<Stage>>,
    exe: Arc<Mutex<Option<PathBuf>>>,
    logo: Option<egui::TextureHandle>,
}

fn decode_icon() -> (Vec<u8>, u32, u32) {
    let img = image::load_from_memory(ICON_PNG).expect("icon").to_rgba8();
    let (w, h) = img.dimensions();
    (img.into_raw(), w, h)
}

impl Ui {
    fn run_job(&mut self, ctx: &egui::Context) {
        let (stage, exe, ctx) = (self.stage.clone(), self.exe.clone(), ctx.clone());
        let (uninstalling, desktop, remove_tools) = (self.uninstalling, self.desktop, self.remove_tools);
        *stage.lock().unwrap() = Stage::Working("Starting…".into());
        std::thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            }
            let step = |m: &str| {
                *stage.lock().unwrap() = Stage::Working(m.to_string());
                ctx.request_repaint();
            };
            let result = if uninstalling {
                uninstall(remove_tools, &step)
            } else {
                install(desktop, &step).map(|p| *exe.lock().unwrap() = Some(p))
            };
            *stage.lock().unwrap() = match result {
                Ok(()) => Stage::Done,
                Err(e) => Stage::Failed(e),
            };
            ctx.request_repaint();
        });
    }
}

impl eframe::App for Ui {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        let logo = self
            .logo
            .get_or_insert_with(|| {
                let (rgba, w, h) = decode_icon();
                ctx.load_texture("logo", egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba), Default::default())
            })
            .clone();
        let stage = self.stage.lock().unwrap().clone();

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.add(egui::Image::new(&logo).fit_to_exact_size(egui::vec2(96.0, 96.0)));
                ui.vertical(|ui| {
                    ui.add_space(14.0);
                    ui.label(egui::RichText::new(NAME).size(30.0).strong());
                    ui.label(format!("Version {VERSION}"));
                });
            });
            ui.add_space(14.0);

            match &stage {
                Stage::Ask if self.uninstalling => {
                    ui.label(egui::RichText::new(format!("Remove {NAME} from this PC?")).size(18.0));
                    ui.add_space(6.0);
                    let what = if ID == "PuirkleCDBurner" { "Also remove the downloaded music tools and settings (~160 MB)" } else { "Also remove its settings and saved song list" };
                    ui.checkbox(&mut self.remove_tools, what);
                    ui.label(egui::RichText::new(format!("Your MP3s in Music\\{ID} are kept.")).weak());
                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        if ui.add(big_button("Uninstall")).clicked() {
                            self.run_job(ctx);
                        }
                        if ui.button("Cancel").clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                }
                Stage::Ask => {
                    ui.label(egui::RichText::new(TAGLINE).size(18.0));
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new(format!("Installs to {}", install_dir().display())).weak());
                    ui.label(egui::RichText::new("Just for you, no admin rights needed.").weak());
                    ui.add_space(8.0);
                    ui.checkbox(&mut self.desktop, "Put a shortcut on the desktop");
                    ui.checkbox(&mut self.launch, format!("Open {NAME} when done"));
                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        if ui.add(big_button("Install")).clicked() {
                            self.run_job(ctx);
                        }
                        if ui.button("Cancel").clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                }
                Stage::Working(m) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(egui::RichText::new(m).size(18.0));
                    });
                }
                Stage::Done => {
                    let msg = if self.uninstalling { format!("✔ {NAME} was removed.") } else { "✔ Installed! Find it in the Start menu.".to_string() };
                    ui.label(egui::RichText::new(msg).size(20.0).color(egui::Color32::from_rgb(80, 200, 120)));
                    ui.add_space(14.0);
                    if ui.add(big_button(if self.uninstalling || !self.launch { "Close" } else { "Open it now" })).clicked() {
                        if !self.uninstalling && self.launch {
                            if let Some(exe) = self.exe.lock().unwrap().clone() {
                                let _ = std::process::Command::new(&exe).current_dir(exe.parent().unwrap()).spawn();
                            }
                        }
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
                Stage::Failed(e) => {
                    ui.colored_label(ui.visuals().error_fg_color, format!("Something went wrong:\n{e}"));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button("Try again").clicked() {
                            self.run_job(ctx);
                        }
                        if ui.button("Close").clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                }
            }
        });
    }
}

fn big_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(egui::RichText::new(text.to_string()).size(20.0).strong().color(egui::Color32::WHITE))
        .fill(egui::Color32::from_rgb(40, 160, 70))
        .min_size(egui::vec2(180.0, 42.0))
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().collect();
    let me_is_uninstaller = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().eq_ignore_ascii_case("uninstall")))
        .unwrap_or(false);
    let uninstalling = me_is_uninstaller || args.iter().any(|a| a == "--uninstall");

    if args.iter().any(|a| a == "--silent") {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let r = if uninstalling { uninstall(true, &|_| {}) } else { install(true, &|_| {}).map(|_| ()) };
        if let Err(e) = r {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return Ok(());
    }

    let (rgba, w, h) = decode_icon();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(if uninstalling { format!("Uninstall {NAME}") } else { format!("Install {NAME}") })
            .with_inner_size([560.0, 380.0])
            .with_resizable(false)
            .with_icon(egui::IconData { rgba, width: w, height: h }),
        ..Default::default()
    };
    eframe::run_native(
        &format!("{NAME} Setup"),
        options,
        Box::new(move |cc| {
            let mut style = (*cc.egui_ctx.style()).clone();
            style.text_styles.iter_mut().for_each(|(_, f)| f.size *= 1.1);
            cc.egui_ctx.set_style(style);
            Ok(Box::new(Ui {
                uninstalling,
                desktop: true,
                launch: true,
                remove_tools: true,
                stage: Arc::new(Mutex::new(Stage::Ask)),
                exe: Arc::new(Mutex::new(None)),
                logo: None,
            }))
        }),
    )
}
