//! English / Thai text, Thai font loading and saved settings.

use eframe::egui;
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Lang {
    En,
    Th,
}

/// (English, Thai). The English text is also the lookup key.
static TABLE: &[(&str, &str)] = &[
    ("Paste YouTube links, they download as MP3, then press Burn.", "วางลิงก์ YouTube ระบบจะดาวน์โหลดเป็น MP3 ให้ แล้วกดเบิร์น"),
    ("Paste YouTube links here (one or many, playlists work too)", "วางลิงก์ YouTube ที่นี่ (ลิงก์เดียวหรือหลายลิงก์ เพลย์ลิสต์ก็ได้)"),
    ("➕ Add", "➕ เพิ่ม"),
    ("No songs yet. Paste a link above 🎵", "ยังไม่มีเพลง วางลิงก์ด้านบนได้เลย 🎵"),
    ("⏳ Waiting", "⏳ รอคิว"),
    ("Finding…", "กำลังค้นหา…"),
    ("✔ Ready", "✔ พร้อม"),
    ("✖ Failed", "✖ ล้มเหลว"),
    ("⛔ Won't fit", "⛔ ใส่ไม่พอ"),
    ("The disc is full. Remove songs above, or make an MP3 disc.", "แผ่นเต็มแล้ว ลบเพลงด้านบนออก หรือทำแผ่น MP3 แทน"),
    ("Move up", "เลื่อนขึ้น"),
    ("Move down", "เลื่อนลง"),
    ("Remove", "ลบ"),
    ("Retry", "ลองใหม่"),
    ("Disc:", "แผ่น:"),
    ("No blank disc in the drive (insert a blank CD-R)", "ไม่มีแผ่นเปล่าในไดรฟ์ (ใส่แผ่น CD-R เปล่า)"),
    ("blank", "แผ่นเปล่า"),
    ("NOT blank", "ไม่ใช่แผ่นเปล่า"),
    ("⚠ Audio CDs need a CD-R. That's a DVD: switch to MP3 disc, or insert a CD-R.", "⚠ ซีดีเพลงต้องใช้แผ่น CD-R แผ่นนี้เป็น DVD ให้เปลี่ยนเป็นแผ่น MP3 หรือใส่แผ่น CD-R"),
    ("⚠ Most car stereos can't play DVDs. Use a CD-R for the car.", "⚠ เครื่องเล่นในรถส่วนใหญ่เล่น DVD ไม่ได้ ใช้แผ่น CD-R สำหรับรถ"),
    ("⚠ Car players often can't read CD-RW. Use a CD-R for the car.", "⚠ เครื่องเล่นในรถมักอ่านแผ่น CD-RW ไม่ได้ ใช้แผ่น CD-R สำหรับรถ"),
    ("{n} songs", "{n} เพลง"),
    ("{used} of {limit} used ({pct}%)", "ใช้ไป {used} จาก {limit} ({pct}%)"),
    ("{t} on this {kind}", "{t} บนแผ่น {kind}"),
    ("⛔ Disc full: {n} song(s) won't fit and will be left off.", "⛔ แผ่นเต็ม: {n} เพลงใส่ไม่พอ และจะไม่ถูกเบิร์น"),
    ("⚠ Disc almost full.", "⚠ แผ่นใกล้เต็มแล้ว"),
    ("Make:", "ทำแผ่น:"),
    ("🎵 Audio CD", "🎵 ซีดีเพลง"),
    ("Plays in every CD player, including any car stereo. Up to 80 minutes. CD-R only.", "เล่นได้กับเครื่องเล่นซีดีทุกเครื่อง รวมถึงในรถทุกรุ่น สูงสุด 80 นาที ใช้แผ่น CD-R เท่านั้น"),
    ("📁 MP3 disc", "📁 แผ่น MP3"),
    ("About 120 songs on one CD-R. Needs a car stereo that plays MP3 (most made after 2005).", "ใส่ได้ประมาณ 120 เพลงต่อแผ่น CD-R ต้องใช้เครื่องเล่นในรถที่รองรับ MP3 (รุ่นหลังปี 2005 ส่วนใหญ่รองรับ)"),
    ("Eject when done", "ดันแผ่นออกเมื่อเสร็จ"),
    ("Even volume", "เสียงดังเท่ากันทุกเพลง"),
    ("Every song plays at the same loudness, so you don't have to touch the volume while driving.", "ปรับให้ทุกเพลงดังเท่ากัน ไม่ต้องคอยปรับเสียงขณะขับรถ"),
    ("Auto clean up", "ล้างพื้นที่อัตโนมัติ"),
    ("Deletes the burned songs' MP3s and temporary files when the burn finishes, to free disk space.", "ลบไฟล์ MP3 ของเพลงที่เบิร์นแล้วและไฟล์ชั่วคราวเมื่อเบิร์นเสร็จ เพื่อคืนพื้นที่ดิสก์"),
    ("Burner:", "เครื่องเบิร์น:"),
    ("Look for drives again", "ค้นหาไดรฟ์อีกครั้ง"),
    ("📂 Open MP3 folder", "📂 เปิดโฟลเดอร์ MP3"),
    ("🔍 Check burner", "🔍 ตรวจเครื่องเบิร์น"),
    ("Tests the burner and disc without writing anything.", "ทดสอบเครื่องเบิร์นและแผ่น โดยไม่เขียนอะไรลงแผ่น"),
    ("🗑 Clean up {size}", "🗑 ล้างพื้นที่ {size}"),
    ("Delete all saved MP3s now.", "ลบไฟล์ MP3 ที่บันทึกไว้ทั้งหมดตอนนี้"),
    ("🔥 Burn {n} songs", "🔥 เบิร์น {n} เพลง"),
    (" (after downloads)", " (หลังดาวน์โหลดเสร็จ)"),
    ("✖ Cancel auto-burn", "✖ ยกเลิกเบิร์นอัตโนมัติ"),
    ("Waiting for downloads, then burning automatically…", "รอดาวน์โหลดเสร็จ แล้วจะเบิร์นให้อัตโนมัติ…"),
    ("No CD/DVD burner found. Plug one in, then press ⟳.", "ไม่พบเครื่องเบิร์น CD/DVD เสียบเครื่องแล้วกด ⟳"),
    ("Can't read CD drives: {e}", "อ่านไดรฟ์ซีดีไม่ได้: {e}"),
    ("💿 Disc is full!", "💿 แผ่นเต็มแล้ว!"),
    ("Song(s) {range} won't fit on the {disc}.\n\nThe disc holds {limit}, the list needs {used}.", "เพลงที่ {range} ใส่แผ่น {disc} ไม่พอ\n\nแผ่นจุได้ {limit} แต่รายการเพลงต้องใช้ {used}"),
    ("Songs that don't fit are marked ⛔ and won't be burned.", "เพลงที่ใส่ไม่พอจะมีเครื่องหมาย ⛔ และจะไม่ถูกเบิร์น"),
    ("OK", "ตกลง"),
    ("🗑 Remove songs that don't fit", "🗑 ลบเพลงที่ใส่ไม่พอ"),
    ("📁 Make an MP3 disc instead (fits ~6× more)", "📁 ทำแผ่น MP3 แทน (ใส่ได้มากกว่าประมาณ 6 เท่า)"),
    ("Starting…", "กำลังเริ่ม…"),
    ("Preparing CD audio {i}/{n}: {title}", "กำลังเตรียมเพลง {i}/{n}: {title}"),
    ("🔥 Burning track {t} of {n}: {title}  (don't open the drive)", "🔥 กำลังเบิร์นเพลงที่ {t} จาก {n}: {title}  (ห้ามเปิดไดรฟ์)"),
    ("Preparing MP3s for the car {i}/{n}: {title}", "กำลังเตรียม MP3 สำหรับรถ {i}/{n}: {title}"),
    ("🔥 Burning {n} MP3s… this takes a few minutes (don't open the drive)", "🔥 กำลังเบิร์น MP3 {n} เพลง… ใช้เวลาสักครู่ (ห้ามเปิดไดรฟ์)"),
    ("Done! {n} songs burned. Enjoy the drive 🎉", "เสร็จแล้ว! เบิร์น {n} เพลง ขอให้สนุกกับการขับรถ 🎉"),
    (" Freed {size}.", " คืนพื้นที่ {size}"),
    ("No songs are ready to burn.", "ยังไม่มีเพลงที่พร้อมเบิร์น"),
    ("Burn failed", "เบิร์นไม่สำเร็จ"),
    ("📋 Copy error", "📋 คัดลอกข้อผิดพลาด"),
    ("🔍 Burner check", "🔍 ผลตรวจเครื่องเบิร์น"),
    ("Checking the burner…", "กำลังตรวจเครื่องเบิร์น…"),
    ("📋 Copy", "📋 คัดลอก"),
    ("✔ Finish disc", "✔ ปิดแผ่นให้เสร็จ"),
    ("🔍 Check", "🔍 ผลตรวจ"),
    ("💿 Check CD", "💿 ตรวจแผ่น CD"),
    ("Reads the disc in the drive: is it finished, how many songs.", "อ่านแผ่นในไดรฟ์: ปิดแผ่นแล้วหรือยัง มีกี่เพลง"),
    ("🎵 Add MP3 files…", "🎵 เพิ่มไฟล์ MP3…"),
    ("Add songs from your computer. You can also drag files onto this window.", "เพิ่มเพลงจากเครื่องของคุณ หรือลากไฟล์มาวางที่หน้าต่างนี้ก็ได้"),
    ("or drag MP3 files here", "หรือลากไฟล์ MP3 มาวางที่นี่"),
    ("Can't read this file", "อ่านไฟล์นี้ไม่ได้"),
    ("📄 Open log", "📄 เปิดไฟล์ log"),
    ("Close", "ปิด"),
    ("Getting ready…", "กำลังเตรียมพร้อม…"),
    ("First-time setup: downloading yt-dlp… {p}%", "ตั้งค่าครั้งแรก: กำลังดาวน์โหลด yt-dlp… {p}%"),
    ("First-time setup: downloading FFmpeg… {p}%", "ตั้งค่าครั้งแรก: กำลังดาวน์โหลด FFmpeg… {p}%"),
    ("First-time setup: unpacking FFmpeg…", "ตั้งค่าครั้งแรก: กำลังแตกไฟล์ FFmpeg…"),
    ("Checking for yt-dlp updates…", "กำลังตรวจหาอัปเดต yt-dlp…"),
    ("↻ Try again", "↻ ลองใหม่"),
    ("Deleted {n} MP3s, freed {size}.", "ลบ MP3 {n} ไฟล์ คืนพื้นที่ {size}"),
];

pub fn tr(lang: Lang, en: &'static str) -> &'static str {
    if lang == Lang::En {
        return en;
    }
    TABLE.iter().find(|(e, _)| *e == en).map(|(_, th)| *th).unwrap_or(en)
}

/// Thai if Windows is set to Thai, otherwise English.
pub fn system_lang() -> Lang {
    let id = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    if id & 0x3FF == 0x1E { Lang::Th } else { Lang::En }
}

/// egui's built-in fonts have no Thai letters. Add a Thai font that ships with
/// Windows as a fallback so Thai song titles and the Thai UI render.
pub fn install_thai_font(ctx: &egui::Context) {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    let fonts_dir = PathBuf::from(windir).join("Fonts");
    // Tahoma's Thai marks are positioned without needing a text shaper, which suits egui.
    let Some(bytes) = ["tahoma.ttf", "LeelawUI.ttf", "leelawad.ttf"].iter().find_map(|f| std::fs::read(fonts_dir.join(f)).ok()) else {
        return;
    };
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert("thai".into(), std::sync::Arc::new(egui::FontData::from_owned(bytes.clone())));
    // Same font drawn higher: egui has no Thai shaper, so a tone mark that sits on an
    // upper vowel (ที่ พื้น เมื่อ) would land on top of it. We draw those marks with this.
    let up = egui::FontData::from_owned(bytes).tweak(egui::FontTweak { y_offset_factor: -0.24, ..Default::default() });
    fonts.font_data.insert("thai_up".into(), std::sync::Arc::new(up));
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts.families.entry(family).or_default().push("thai".into());
    }
    fonts.families.insert(egui::FontFamily::Name(THAI_UP.into()), vec!["thai_up".into()]);
    ctx.set_fonts(fonts);
}

const THAI_UP: &str = "thai_up";
static BODY_SIZE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x4180_0000); // 16.0

/// Remember the normal text size so `th()` matches the rest of the UI.
pub fn set_body_size(size: f32) {
    BODY_SIZE.store(size.to_bits(), std::sync::atomic::Ordering::Relaxed);
}

fn body_size() -> f32 {
    f32::from_bits(BODY_SIZE.load(std::sync::atomic::Ordering::Relaxed))
}

fn is_upper_vowel(c: char) -> bool {
    matches!(c, '\u{0E31}' | '\u{0E34}'..='\u{0E37}' | '\u{0E47}' | '\u{0E4D}')
}

fn is_tone_mark(c: char) -> bool {
    matches!(c, '\u{0E48}'..='\u{0E4C}')
}

/// Text for a widget, with Thai tone marks lifted above upper vowels.
pub fn th(text: impl Into<String>) -> egui::WidgetText {
    thx(text, body_size(), egui::Color32::PLACEHOLDER)
}

/// Like `th`, with a colour.
pub fn thc(text: impl Into<String>, color: egui::Color32) -> egui::WidgetText {
    thx(text, body_size(), color)
}

/// Like `th`, with a size and colour (PLACEHOLDER = the widget's normal colour).
pub fn thx(text: impl Into<String>, size: f32, color: egui::Color32) -> egui::WidgetText {
    let text: String = text.into();
    let chars: Vec<char> = text.chars().collect();
    let stacked = chars.windows(2).any(|w| is_upper_vowel(w[0]) && is_tone_mark(w[1]));
    if !stacked {
        let mut rt = egui::RichText::new(text).size(size);
        if color != egui::Color32::PLACEHOLDER {
            rt = rt.color(color);
        }
        return rt.into();
    }
    let normal = egui::TextFormat::simple(egui::FontId::proportional(size), color);
    let raised = egui::TextFormat::simple(egui::FontId::new(size, egui::FontFamily::Name(THAI_UP.into())), color);
    let mut job = egui::text::LayoutJob::default();
    let mut run = String::new();
    let mut prev = '\0';
    for c in chars {
        if is_tone_mark(c) && is_upper_vowel(prev) {
            job.append(&std::mem::take(&mut run), 0.0, normal.clone());
            job.append(&c.to_string(), 0.0, raised.clone());
        } else {
            run.push(c);
        }
        prev = c;
    }
    job.append(&run, 0.0, normal);
    job.into()
}

// ---------------------------------------------------------------- settings

pub struct Settings {
    pub lang: Lang,
    pub mp3: bool,
    pub eject: bool,
    pub even_volume: bool,
    pub auto_clean: bool,
}

fn settings_path() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    let dir = PathBuf::from(base).join("PuirkleCDBurner");
    let _ = std::fs::create_dir_all(&dir);
    dir.join("settings.txt")
}

impl Settings {
    pub fn load() -> Self {
        let mut s = Settings { lang: system_lang(), mp3: false, eject: true, even_volume: true, auto_clean: true };
        if let Ok(text) = std::fs::read_to_string(settings_path()) {
            for line in text.lines() {
                let Some((k, v)) = line.split_once('=') else { continue };
                let on = v.trim() == "1";
                match k.trim() {
                    "lang" => s.lang = if v.trim() == "th" { Lang::Th } else { Lang::En },
                    "mp3" => s.mp3 = on,
                    "eject" => s.eject = on,
                    "even_volume" => s.even_volume = on,
                    "auto_clean" => s.auto_clean = on,
                    _ => {}
                }
            }
        }
        s
    }

    pub fn save(&self) {
        let b = |v: bool| if v { "1" } else { "0" };
        let text = format!(
            "lang={}\nmp3={}\neject={}\neven_volume={}\nauto_clean={}\n",
            if self.lang == Lang::Th { "th" } else { "en" },
            b(self.mp3),
            b(self.eject),
            b(self.even_volume),
            b(self.auto_clean)
        );
        let _ = std::fs::write(settings_path(), text);
    }
}
