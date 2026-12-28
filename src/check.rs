//! Command line checks: one reading as text, and pictures of every view at common screen sizes.
use crate::draw::{Canvas, Surface, SURFACE};
use crate::sensors::{Sample, Sensors};
use crate::store::{self, EnergyLog, Settings};
use crate::view::{self, Page};
use std::path::Path;

fn sample(settings: &Settings) -> Sample {
    let mut sensors = Sensors::new();
    sensors.read(settings);
    std::thread::sleep(std::time::Duration::from_millis(1200));
    sensors.read(settings)
}

pub fn dump() {
    let s = sample(&Settings::load());
    let t = |t: Option<f64>| t.map_or(String::new(), |t| format!("{t:.0} C"));
    for c in &s.components {
        println!("{:<22}{:>7.2} W  {:<12}{:<38}{:<6}{}", c.name, c.watts, format!("{:?}", c.source), c.live, t(c.temp), c.hardware);
        for p in &c.parts { println!("    {:<36}{:>6.2} W  {:<20}{:<22}{}", p.name, p.watts, p.space, p.live, t(p.temp)); }
    }
    println!("TOTAL {:.1} W = {:.1} measured + {:.1} estimated", s.total(), s.measured(), s.total() - s.measured());
}

fn save(path: &Path, s: &Surface) -> std::io::Result<()> {
    let bytes = (s.width * s.height * 4) as usize;
    let mut f = b"BM".to_vec();
    for v in [54 + bytes as u32, 0, 54, 40, s.width as u32, (-s.height) as u32, 1 | 32 << 16, 0, bytes as u32, 0, 0, 0, 0] { f.extend(v.to_le_bytes()); }
    f.extend_from_slice(unsafe { std::slice::from_raw_parts(s.bits as *const u8, bytes) });
    std::fs::write(path, f)
}

/// `--render <folder> [history.csv]`. Lists any text that does not fit.
pub fn render(folder: &str, history: Option<&String>) -> windows::core::Result<()> {
    let folder = Path::new(folder);
    let settings = Settings { monitor_watts: 40.0, price: Some(11.0), currency: "NPR".into(), ..Default::default() };
    let mut worst = sample(&settings);
    // The widest values the layout has to hold.
    for (c, live) in worst.components.iter_mut().zip(["5.21 GHz · 100%", "12.4 GB shared · 100%", "11.9 of 12 GB · 2910 MHz · 100%", "31.4 of 31.8 GB · 100%", "7300 MB/s"]) { c.live = live.into(); c.percent = Some(100.0); c.temp = Some(100.0); }
    for p in &mut worst.components[4].parts { p.live = "3500 MB/s · 100%".into(); }
    worst.memory = "127.9/128 GB (100%)".into();
    (worst.hdd, worst.ssd) = (Some(100.0), Some(100.0));
    (worst.hdd_temp, worst.ssd_temp) = (Some(100.0), Some(100.0));
    let live = sample(&settings);
    let log = EnergyLog::open(history.map_or_else(|| store::beside("none.csv"), Into::into));
    let now = store::unix_now();
    let line: Vec<(f64, f64)> = (0..600).map(|i| (now - 599.0 + i as f64, 120.0 + 20.0 * (i as f64 / 30.0).sin())).collect();
    let canvas = Canvas::new()?;
    let mut bad = 0;
    let mut report = |name: &str, scale: f32, canvas: &Canvas| {
        let clipped = canvas.clipped.take();
        bad += clipped.len();
        println!("{name:<34} scale {scale:.2}  cut off: {}", if clipped.is_empty() { "none".into() } else { clipped.join("; ") });
    };
    for (kind, s) in [("live", &live), ("worst", &worst)] {
        for (screen, pw, ph, dpi) in [("720p-100", 1280, 720, 96), ("720p-125", 1280, 720, 120), ("1080p-100", 1920, 1080, 96), ("1080p-150", 1920, 1080, 144), ("1440p-100", 2560, 1440, 96), ("1440p-150", 2560, 1440, 144), ("4k-100", 3840, 2160, 96), ("4k-150", 3840, 2160, 144), ("4k-300", 3840, 2160, 288)] {
            for v in ["daily", "monthly", "settings", "settings-installed"] {
                let p = Page { sample: Some(s), settings: &settings, log: &log, started: now - 700.0, average: 126.0, peak: 1150.0, session_kwh: 12.4, history: &line, monthly: v == "monthly", in_settings: v.starts_with("settings"), installed: v == "settings-installed", installing: false, start_with_windows: true, messages: ["Enter a currency too, such as $ or EUR.", "Applied, but could not be saved to disk", if v == "settings" { "Could not download the driver. Check the connection." } else { "Installed. Restart Windows to finish." }], mouse: None, focus: None };
                let ph = ph - 80 * dpi / 96; // less the taskbar and the title bar
                let need = view::height(&p);
                let scale = (pw as f32 / view::WIDTH).min(ph as f32 / need);
                let surface = Surface::new(pw, ph)?;
                canvas.frame(&surface, scale, Some(SURFACE), |c| { view::page(c, &p, pw as f32 / scale, ph as f32 / scale); })?;
                save(&folder.join(format!("{kind}-{screen}-{v}.bmp")), &surface).unwrap();
                report(&format!("{kind} {screen} {v}"), scale, &canvas);
            }
        }
        let small: [(&str, (f32, f32), &dyn Fn(&Canvas)); 2] = [("widget", view::WIDGET, &|c| view::widget(c, Some(s))), ("taskbar", view::TASKBAR, &|c| view::taskbar(c, Some(s), false, false))];
        for (name, (w, h), paint) in small {
            let surface = Surface::new((w * 2.0) as i32, (h * 2.0) as i32)?;
            canvas.frame(&surface, 2.0, Some(0x202020), |c| paint(c))?;
            save(&folder.join(format!("{kind}-{name}.bmp")), &surface).unwrap();
            report(&format!("{kind} {name}"), 2.0, &canvas);
        }
    }
    println!("{bad} texts cut off");
    Ok(())
}
