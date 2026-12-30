#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui::{self, Color32, RichText};
use std::{
    fs, io::{BufRead, BufReader, Read, Write}, path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex},
    thread, time::Duration,
};

const YTDLP: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";
const DENO: &str = "https://github.com/denoland/deno/releases/latest/download/deno-x86_64-pc-windows-msvc.zip";
const FFMPEG: &str = "https://github.com/yt-dlp/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip";

// ad, arka plan, yazı, vurgu
const THEMES: [(&str, [u8; 3], [u8; 3], [u8; 3]); 4] = [
    ("Siyah-Beyaz", [12, 12, 12], [240, 240, 240], [255, 255, 255]),
    ("Beyaz-Siyah", [248, 248, 248], [20, 20, 20], [0, 0, 0]),
    ("Siyah-Altın", [14, 12, 8], [238, 228, 200], [212, 175, 55]),
    ("Siyah-Yeşil", [10, 14, 11], [220, 240, 225], [29, 185, 84]),
];

#[derive(Default)]
struct State {
    status: String,
    progress: f32,
    log: Vec<String>,
    busy: bool,
}

#[derive(Clone)]
struct Job {
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
    ctx: egui::Context,
}

impl Job {
    fn set(&self, f: impl FnOnce(&mut State)) {
        f(&mut self.state.lock().unwrap());
        self.ctx.request_repaint();
    }
    fn log(&self, t: impl Into<String>) {
        let t = t.into();
        self.set(|s| {
            s.log.push(t);
            if s.log.len() > 500 { s.log.remove(0); }
        });
    }
    fn stopped(&self) -> bool { self.stop.load(Ordering::SeqCst) }

    fn fetch_once(&self, url: &str, part: &Path, name: &str) -> Result<(), String> {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(20))
            .timeout_read(Duration::from_secs(30))
            .build();
        let res = agent.get(url).call().map_err(|e| e.to_string())?;
        let total: u64 = res.header("Content-Length").and_then(|v| v.parse().ok()).unwrap_or(0);
        let mut reader = res.into_reader();
        let mut file = fs::File::create(part).map_err(|e| e.to_string())?;
        let (mut done, mut buf) = (0u64, vec![0u8; 65536]);
        loop {
            if self.stopped() { return Err("Durduruldu".into()); }
            let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 { break; }
            file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            done += n as u64;
            if total > 0 {
                let p = done as f32 / total as f32;
                self.set(|s| { s.progress = p; s.status = format!("{name} indiriliyor: %{:.0}", p * 100.0); });
            }
        }
        if total > 0 && done != total { return Err("İndirme yarıda kesildi".into()); }
        Ok(())
    }

    /// Araç yoksa indirir; bağlantı koparsa 3 kez dener.
    fn tool(&self, dir: &Path, exe: &str, url: &str) -> Result<PathBuf, String> {
        let target = dir.join(exe);
        if target.is_file() { return Ok(target); }
        let part = dir.join(format!("{exe}.part"));
        let mut tries = 0;
        while let Err(e) = self.fetch_once(url, &part, exe) {
            tries += 1;
            if self.stopped() || tries == 3 { return Err(format!("{exe}: {e}")); }
            self.log(format!("{e}. Tekrar deneniyor..."));
        }
        if url.ends_with(".zip") {
            self.set(|s| s.status = format!("{exe} açılıyor..."));
            let mut zip = zip::ZipArchive::new(fs::File::open(&part).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
            // ffmpeg paketinden ffmpeg.exe ve ffprobe.exe alınır
            for i in 0..zip.len() {
                let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
                let name = entry.name().rsplit('/').next().unwrap_or("").to_string();
                if ["deno.exe", "ffmpeg.exe", "ffprobe.exe"].contains(&name.as_str()) {
                    let tmp = dir.join(format!("{name}.tmp"));
                    let mut out = fs::File::create(&tmp).map_err(|e| e.to_string())?;
                    std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
                    drop(out);
                    fs::rename(tmp, dir.join(name)).map_err(|e| e.to_string())?;
                }
            }
            let _ = fs::remove_file(&part);
        } else {
            fs::rename(&part, &target).map_err(|e| e.to_string())?;
        }
        if target.is_file() { Ok(target) } else { Err(format!("{exe} bulunamadı")) }
    }

    fn run(&self, url: &str, folder: &Path) -> Result<bool, String> {
        let dir = app_dir().join("araclar");
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let ytdlp = self.tool(&dir, "yt-dlp.exe", YTDLP)?;
        // Sistemde kurulu olan varsa onu kullan, yoksa indir
        let deno = match on_path("deno.exe") {
            Some(p) => p,
            None => self.tool(&dir, "deno.exe", DENO)?,
        };
        let system_ffmpeg = on_path("ffmpeg.exe")
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .filter(|d| d.join("ffprobe.exe").is_file());
        let ffmpeg_dir = match system_ffmpeg {
            Some(d) => d,
            None => {
                self.tool(&dir, "ffmpeg.exe", FFMPEG)?;
                dir.clone()
            }
        };

        self.set(|s| s.status = "yt-dlp güncelleniyor...".into());
        let _ = hidden(&ytdlp).arg("-U").output();
        if self.stopped() { return Err("Durduruldu".into()); }

        self.set(|s| { s.status = "Bağlantı kuruluyor...".into(); s.progress = 0.0; });
        let mut child = hidden(&ytdlp)
            .args(["--ignore-config", "--encoding", "utf-8", "--newline", "--progress", "--color", "never"])
            .args(["-i", "-f", "bestaudio/best", "-x", "--audio-format", "mp3", "--audio-quality", "0"])
            .args(["--embed-metadata", "--embed-thumbnail", "--convert-thumbnails", "jpg"])
            .arg("--js-runtimes").arg(format!("deno:{}", deno.display()))
            .arg("--ffmpeg-location").arg(&ffmpeg_dir)
            .arg("-P").arg(folder)
            .args(["-o", "%(playlist_index&{:02d} - |)s%(title)s.%(ext)s", "--"])
            .arg(url)
            .stdout(Stdio::piped()).stderr(Stdio::piped())
            .spawn().map_err(|e| e.to_string())?;

        let err = child.stderr.take().unwrap();
        let job = self.clone();
        let errors = thread::spawn(move || lines(err, |l| job.log(l)));
        let out = child.stdout.take().unwrap();
        let job = self.clone();
        let output = thread::spawn(move || lines(out, |l| {
            let percent = l.strip_prefix("[download]")
                .and_then(|r| r.split('%').next())
                .and_then(|v| v.trim().parse::<f32>().ok());
            match percent {
                Some(p) => job.set(|s| { s.progress = p / 100.0; s.status = format!("İndiriliyor: %{p:.0}"); }),
                None => job.log(l),
            }
        }));

        let ok = loop {
            if let Some(status) = child.try_wait().map_err(|e| e.to_string())? { break status.success(); }
            if self.stopped() {
                // ffmpeg gibi alt süreçleri de kapat
                let _ = hidden(Path::new("taskkill")).args(["/T", "/F", "/PID", &child.id().to_string()]).output();
                let _ = child.kill();
                let _ = child.wait();
                return Err("Durduruldu".into());
            }
            thread::sleep(Duration::from_millis(200));
        };
        let _ = errors.join();
        let _ = output.join();
        Ok(ok)
    }
}

fn on_path(exe: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(exe))
        .find(|p| p.is_file())
}

fn lines(r: impl Read, mut f: impl FnMut(String)) {
    let mut reader = BufReader::new(r);
    let mut buf = Vec::new();
    while reader.read_until(b'\n', &mut buf).unwrap_or(0) > 0 {
        f(String::from_utf8_lossy(&buf).trim_end().to_string());
        buf.clear();
    }
}

fn hidden(program: &Path) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000);
    c
}

fn app_dir() -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join("MP3Indirici")
}

struct App {
    url: String,
    folder: PathBuf,
    theme: usize,
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
}

fn apply(ctx: &egui::Context, theme: usize) {
    let (_, bg, fg, accent) = THEMES[theme];
    let c = |x: [u8; 3]| Color32::from_rgb(x[0], x[1], x[2]);
    let mut v = if theme == 1 { egui::Visuals::light() } else { egui::Visuals::dark() };
    v.panel_fill = c(bg);
    v.window_fill = c(bg);
    v.override_text_color = Some(c(fg));
    v.selection.bg_fill = c(accent).gamma_multiply(0.55);
    v.selection.stroke.color = c(accent);
    for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] {
        w.bg_stroke = egui::Stroke::new(1.0_f32, c(accent));
    }
    ctx.set_visuals(v);
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        let accent = THEMES[self.theme].3;
        let accent = Color32::from_rgb(accent[0], accent[1], accent[2]);
        let (status, progress, log, busy) = {
            let s = self.state.lock().unwrap();
            (s.status.clone(), s.progress, s.log.join("\n"), s.busy)
        };
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            ui.vertical_centered(|ui| ui.label(RichText::new("MP3 İndirici").size(28.0).strong().color(accent)));
            ui.horizontal(|ui| {
                ui.label("Tema:");
                for (i, t) in THEMES.iter().enumerate() {
                    if ui.selectable_label(self.theme == i, t.0).clicked() {
                        self.theme = i;
                        apply(ctx, i);
                        let _ = fs::create_dir_all(app_dir());
                        let _ = fs::write(app_dir().join("tema.txt"), i.to_string());
                    }
                }
            });
            ui.add(egui::TextEdit::singleline(&mut self.url)
                .hint_text("YouTube video veya çalma listesi linki")
                .desired_width(f32::INFINITY));
            ui.horizontal(|ui| {
                if ui.add_enabled(!busy, egui::Button::new("Klasör Seç")).clicked() {
                    if let Some(f) = rfd::FileDialog::new().pick_folder() { self.folder = f; }
                }
                ui.label(self.folder.display().to_string());
            });
            ui.horizontal(|ui| {
                let start = egui::Button::new(RichText::new("İndirmeyi Başlat").size(16.0));
                if ui.add_enabled(!busy && !self.url.trim().is_empty(), start).clicked() {
                    self.stop.store(false, Ordering::SeqCst);
                    let job = Job { state: self.state.clone(), stop: self.stop.clone(), ctx: ctx.clone() };
                    job.set(|s| { s.busy = true; s.progress = 0.0; s.log.clear(); s.status = "Hazırlanıyor...".into(); });
                    let (url, folder) = (self.url.trim().to_string(), self.folder.clone());
                    thread::spawn(move || {
                        let text = match job.run(&url, &folder) {
                            Ok(true) => "Tamamlandı!".to_string(),
                            Ok(false) => "Bazıları indirilemedi, günlüğe bakın.".to_string(),
                            Err(e) => { job.log(e); if job.stopped() { "Durduruldu".into() } else { "Hata oluştu".into() } }
                        };
                        job.set(|s| { s.status = text; s.busy = false; });
                    });
                }
                if ui.add_enabled(busy, egui::Button::new(RichText::new("Durdur").size(16.0))).clicked() {
                    self.stop.store(true, Ordering::SeqCst);
                }
            });
            ui.add(egui::ProgressBar::new(progress).fill(accent));
            ui.label(status);
            egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink(false).show(ui, |ui| {
                ui.monospace(log);
            });
        });
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([700.0, 540.0]),
        ..Default::default()
    };
    eframe::run_native("MP3 İndirici", options, Box::new(|cc| {
        let theme = fs::read_to_string(app_dir().join("tema.txt")).ok()
            .and_then(|t| t.trim().parse().ok())
            .filter(|&i| i < THEMES.len())
            .unwrap_or(3);
        apply(&cc.egui_ctx, theme);
        Ok(Box::new(App {
            url: String::new(),
            folder: dirs::download_dir().unwrap_or_else(std::env::temp_dir),
            theme,
            state: Arc::new(Mutex::new(State { status: "Hazır".into(), ..Default::default() })),
            stop: Arc::default(),
        }))
    }))
}