//! Settings, energy history and error log. All are plain text files beside the exe, so the app stays portable.
use std::collections::BTreeMap;
use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::sync::Mutex;
use windows::core::{w, PCWSTR};
use windows::Win32::System::Registry::*;

pub fn beside(name: &str) -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join(name))).unwrap_or_else(|| name.into())
}

pub fn log(message: &str) {
    let path = beside("Rigjoule.log");
    if std::fs::metadata(&path).map(|m| m.len() > 500_000).unwrap_or(false) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let t = local_now();
        let _ = writeln!(f, "{}T{:02}:{:02}:{:02} {}", iso(t.day), t.hour, t.minute, t.second, message);
    }
}

// ---------------------------------------------------------------- dates

#[derive(Clone, Copy)]
pub struct Local { pub day: i64, pub hour: u32, pub minute: u32, pub second: u32 }

pub fn unix_now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

#[repr(C)]
#[derive(Default)]
struct SystemTime { year: u16, month: u16, weekday: u16, day: u16, hour: u16, minute: u16, second: u16, ms: u16 }
#[link(name = "kernel32")]
extern "system" { fn GetLocalTime(t: *mut SystemTime); }

pub fn local_now() -> Local {
    let mut t = SystemTime::default();
    unsafe { GetLocalTime(&mut t) };
    Local { day: day_number(t.year as i64, t.month as i64, t.day as i64), hour: t.hour as u32, minute: t.minute as u32, second: t.second as u32 }
}

/// Clock time of a recent moment, such as "10:29:05 PM".
pub fn clock(unix: f64, seconds: bool) -> String {
    let t = local_now();
    let now = (t.hour * 3600 + t.minute * 60 + t.second) as i64;
    let s = (now - (unix_now() - unix).round() as i64).rem_euclid(86400);
    let (h, m) = (s / 3600, s / 60 % 60);
    let h12 = if h % 12 == 0 { 12 } else { h % 12 };
    let half = if h < 12 { "AM" } else { "PM" };
    if seconds { format!("{h12}:{m:02}:{:02} {half}", s % 60) } else { format!("{h12}:{m:02} {half}") }
}

/// Days since 1 January 1970 in the Gregorian calendar.
pub fn day_number(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
}

pub fn civil(day: i64) -> (i64, i64, i64) {
    let z = day + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, doy - (153 * mp + 2) / 5 + 1)
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
fn iso(day: i64) -> String { let (y, m, d) = civil(day); format!("{y:04}-{m:02}-{d:02}") }
pub fn short_month(day: i64) -> &'static str { &MONTHS[civil(day).1 as usize - 1][..3] }
pub fn day_month(day: i64) -> String { format!("{} {}", civil(day).2, short_month(day)) }
pub fn week_day(day: i64) -> String { format!("{} {}", WEEKDAYS[day.rem_euclid(7) as usize], day_month(day)) }
pub fn month_year(day: i64) -> String { format!("{} {}", short_month(day), civil(day).0) }
pub fn long_date(day: i64) -> String { let (y, m, d) = civil(day); format!("{d} {} {y}", MONTHS[m as usize - 1]) }

// ---------------------------------------------------------------- settings

#[derive(Clone)]
pub struct Settings {
    pub psu_efficiency: f64,
    pub board_watts: f64,
    pub fan_watts: f64,
    pub monitor_watts: f64,
    pub widget: Option<(f64, f64)>,
    /// Price of one kWh, unset until the user enters one.
    pub price: Option<f64>,
    pub currency: String,
    pub show_widget: bool,
    pub show_taskbar: bool,
    pub widget_on_top: bool,
}


impl Default for Settings {
    fn default() -> Self {
        Settings { psu_efficiency: 87.0, board_watts: 14.0, fan_watts: 8.0, monitor_watts: 0.0, widget: None, price: None, currency: String::new(), show_widget: true, show_taskbar: true, widget_on_top: true }
    }
}

impl Settings {
    pub fn load() -> Settings {
        match std::fs::read_to_string(beside("Rigjoule.settings.txt")) {
            Ok(text) => Settings::parse(&text),
            Err(e) => {
                if e.kind() != ErrorKind::NotFound { log(&format!("Could not read settings: {e}")); }
                Settings::default()
            }
        }
    }

    fn parse(text: &str) -> Settings {
        let map: BTreeMap<&str, &str> = text.trim_start_matches('\u{feff}').lines().filter_map(|l| l.split_once('=')).map(|(k, v)| (k.trim(), v.trim())).collect();
        let number = |key: &str, low: f64, high: f64| map.get(key).and_then(|v| v.parse::<f64>().ok()).filter(|v| *v >= low && *v <= high);
        let flag = |key: &str| map.get(key).map_or(true, |v| !v.eq_ignore_ascii_case("false"));
        let d = Settings::default();
        let currency = map.get("Currency").unwrap_or(&"").to_string();
        let price = number("PricePerKwh", 0.0, 100_000.0).filter(|_| !currency.is_empty());
        Settings {
            psu_efficiency: number("PsuEfficiency", 50.0, 100.0).unwrap_or(d.psu_efficiency),
            board_watts: number("BoardWatts", 0.0, 500.0).unwrap_or(d.board_watts),
            fan_watts: number("FanWatts", 0.0, 500.0).unwrap_or(d.fan_watts),
            monitor_watts: number("MonitorWatts", 0.0, 500.0).unwrap_or(d.monitor_watts),
            widget: number("WidgetX", -1e6, 1e6).zip(number("WidgetY", -1e6, 1e6)),
            currency: if price.is_some() { currency } else { String::new() },
            price,
            show_widget: flag("ShowWidget"),
            show_taskbar: flag("ShowTaskbar"),
            widget_on_top: flag("WidgetOnTop"),
        }
    }

    fn write(&self) -> String {
        let flag = |b: bool| if b { "True" } else { "False" };
        let (x, y) = self.widget.unwrap_or((f64::NAN, f64::NAN));
        format!("PsuEfficiency={}\r\nBoardWatts={}\r\nFanWatts={}\r\nMonitorWatts={}\r\nWidgetX={}\r\nWidgetY={}\r\nPricePerKwh={}\r\nCurrency={}\r\nShowWidget={}\r\nShowTaskbar={}\r\nWidgetOnTop={}\r\n",
            self.psu_efficiency, self.board_watts, self.fan_watts, self.monitor_watts, x, y, self.price.unwrap_or(f64::NAN), self.currency,
            flag(self.show_widget), flag(self.show_taskbar), flag(self.widget_on_top))
    }

    pub fn save(&self) -> bool {
        match replace_file(&beside("Rigjoule.settings.txt"), &self.write()) {
            Ok(()) => true,
            Err(e) => { log(&format!("Could not save settings: {e}")); false }
        }
    }

    /// Cost of some energy at the current price: "$1.20" for symbols, "NPR 1.20" for codes.
    pub fn cost(&self, kwh: f64) -> Option<String> {
        let price = self.price?;
        let gap = if self.currency.ends_with(|c: char| c.is_alphabetic() || c == '.') { " " } else { "" };
        Some(format!("{}{gap}{}", self.currency, thousands(kwh * price)))
    }
}

fn thousands(v: f64) -> String {
    let s = format!("{v:.2}");
    let (whole, cents) = s.split_once('.').unwrap();
    let mut out = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 { out.push(','); }
        out.push(c);
    }
    format!("{out}.{cents}")
}

/// Writes a new file and swaps it in, so a power cut cannot leave half a file.
fn replace_file(path: &PathBuf, text: &str) -> std::io::Result<()> {
    let mut temp = path.clone().into_os_string();
    temp.push(".tmp");
    let mut f = std::fs::File::create(&temp)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&temp, path)
}

// ---------------------------------------------------------------- start with Windows

const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
fn start_command() -> Vec<u16> {
    format!("\"{}\" --tray\0", std::env::current_exe().unwrap_or_default().display()).encode_utf16().collect()
}

fn startup_entry(name: PCWSTR) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut size = 2048u32;
    let rc = unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, name, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as _), Some(&mut size)) };
    rc.is_ok().then(|| String::from_utf16_lossy(&buf[..size as usize / 2]))
}

pub fn starts_with_windows() -> bool { startup_entry(w!("Rigjoule")).is_some_and(|c| c.eq_ignore_ascii_case(&String::from_utf16_lossy(&start_command()))) }

/// Rigjoule was called WattBar up to 2.2.0. Takes over what that version left in the same folder.
pub fn take_over() {
    take_over_files(&beside(""));
    let old = format!("\"{}\"", beside("WattBar.exe").display()).to_lowercase();
    if startup_entry(w!("WattBar")).is_some_and(|c| c.to_lowercase().starts_with(&old)) && set_start_with_windows(true) {
        unsafe { let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("WattBar")); }
    }
}

fn take_over_files(dir: &std::path::Path) {
    for end in ["settings.txt", "history.csv"] {
        let (old, new) = (dir.join(format!("WattBar.{end}")), dir.join(format!("Rigjoule.{end}")));
        if old.exists() && !new.exists() {
            if let Err(e) = std::fs::rename(&old, &new) { log(&format!("Could not take over {}: {e}", old.display())); }
        }
    }
}

pub fn set_start_with_windows(on: bool) -> bool {
    let command = start_command();
    let rc = unsafe {
        if on { RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("Rigjoule"), REG_SZ.0, Some(command.as_ptr() as _), command.len() as u32 * 2) }
        else { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("Rigjoule")) }
    };
    if rc.is_err() && on { log(&format!("Could not change startup: error {}", rc.0)); }
    rc.is_ok() || !on
}

// ---------------------------------------------------------------- energy history

/// Energy used in one day or month. Hours is how long Rigjoule was running to count it.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Usage { pub start: i64, pub kwh: f64, pub hours: f64 }

#[derive(Default)]
struct Days { map: BTreeMap<i64, (f64, f64)>, changed: bool, failed: bool }

pub struct EnergyLog {
    path: PathBuf,
    days: Mutex<Days>,
    /// False when the file exists but could not be read. It is then left alone, never overwritten.
    can_save: bool,
}

const HEADER: &str = "date,kwh,hours";

fn parse_line(line: &str) -> Option<(i64, (f64, f64))> {
    let f: Vec<&str> = line.split(',').collect();
    if f.len() != 3 || f[0].len() != 10 { return None; }
    let d: Vec<i64> = f[0].split('-').filter_map(|p| p.parse().ok()).collect();
    if d.len() != 3 { return None; }
    let day = day_number(d[0], d[1], d[2]);
    if civil(day) != (d[0], d[1], d[2]) { return None; }
    let (kwh, hours) = (f[1].parse::<f64>().ok()?, f[2].parse::<f64>().ok()?);
    ((0.0..1000.0).contains(&kwh) && (0.0..=26.0).contains(&hours)).then_some((day, (kwh, hours)))
}

impl EnergyLog {
    pub fn open(path: PathBuf) -> EnergyLog {
        let mut days = Days::default();
        let mut can_save = true;
        match std::fs::read(&path) {
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes);
                let mut bad = 0;
                for line in text.trim_start_matches('\u{feff}').lines().map(str::trim).filter(|l| !l.is_empty() && *l != HEADER) {
                    match parse_line(line) { Some((d, v)) => { days.map.insert(d, v); } None => bad += 1 }
                }
                if bad > 0 {
                    let mut copy = path.clone().into_os_string();
                    copy.push(format!(".damaged-{}", unix_now() as u64));
                    match std::fs::copy(&path, &copy) {
                        Ok(_) => log(&format!("{bad} unreadable lines in the energy history. The original is kept as {}", copy.to_string_lossy())),
                        Err(e) => { can_save = false; log(&format!("The energy history has unreadable lines and could not be backed up: {e}")); }
                    }
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => { can_save = false; log(&format!("Could not read the energy history: {e}")); }
        }
        EnergyLog { path, days: Mutex::new(days), can_save }
    }

    pub fn healthy(&self) -> bool { self.can_save && !self.days.lock().unwrap().failed }

    pub fn add(&self, day: i64, watt_seconds: f64, seconds: f64) {
        let mut d = self.days.lock().unwrap();
        let e = d.map.entry(day).or_default();
        e.0 += watt_seconds / 3_600_000.0;
        e.1 += seconds / 3600.0;
        d.changed = true;
    }

    /// The lock is held while writing, so two saves can never interleave.
    pub fn save(&self) {
        let mut d = self.days.lock().unwrap();
        if !d.changed || !self.can_save { return; }
        let mut text = format!("{HEADER}\r\n");
        for (day, (kwh, hours)) in &d.map { text += &format!("{},{kwh:.6},{hours:.4}\r\n", iso(*day)); }
        match replace_file(&self.path, &text) {
            Ok(()) => { d.changed = false; d.failed = false; }
            Err(e) => { if !d.failed { log(&format!("Could not save the energy history: {e}")); } d.failed = true; }
        }
    }

    pub fn first_day(&self) -> Option<i64> { self.days.lock().unwrap().map.keys().next().copied() }

    fn sum(&self, from: i64, to: i64) -> Usage {
        let d = self.days.lock().unwrap();
        d.map.range(from..to).fold(Usage { start: from, ..Default::default() }, |u, (_, v)| Usage { kwh: u.kwh + v.0, hours: u.hours + v.1, ..u })
    }

    /// The last `count` days up to today, oldest first, including days with nothing recorded.
    pub fn days(&self, today: i64, count: i64) -> Vec<Usage> { (0..count).map(|i| today + i + 1 - count).map(|d| self.sum(d, d + 1)).collect() }

    /// The last `count` calendar months up to this one, oldest first.
    pub fn months(&self, today: i64, count: i64) -> Vec<Usage> {
        let (y, m, _) = civil(today);
        let first = |i: i64| { let n = y * 12 + m - 1 + i; day_number(n.div_euclid(12), n.rem_euclid(12) + 1, 1) };
        (0..count).map(|i| self.sum(first(i + 1 - count), first(i + 2 - count))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_files_are_taken_over_but_never_replace_new_ones() {
        let dir = std::env::temp_dir().join(format!("rigjoule-old-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let put = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
        let get = |name: &str| std::fs::read_to_string(dir.join(name)).ok();
        put("WattBar.history.csv", "old"); put("WattBar.settings.txt", "old"); put("Rigjoule.settings.txt", "new");
        take_over_files(&dir);
        assert_eq!((get("Rigjoule.history.csv").as_deref(), get("WattBar.history.csv")), (Some("old"), None));
        assert_eq!((get("Rigjoule.settings.txt").as_deref(), get("WattBar.settings.txt").as_deref()), (Some("new"), Some("old")));
        std::fs::remove_dir_all(&dir).unwrap();
    }


    fn temp(name: &str, text: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rigjoule-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("h.csv");
        std::fs::write(&p, text).unwrap();
        p
    }

    #[test]
    fn dates_round_trip() {
        assert_eq!(day_number(1970, 1, 1), 0);
        for d in -200_000..200_000 { let (y, m, dd) = civil(d); assert_eq!(day_number(y, m, dd), d); }
        assert_eq!(week_day(day_number(2026, 12, 28)), "Mon 28 Dec");
        assert_eq!(long_date(day_number(2024, 2, 29)), "29 February 2024");
    }

    #[test]
    fn reads_and_rewrites_history_from_the_csharp_version() {
        let p = temp("same", "date,kwh,hours\r\n2026-11-30,1.500000,10.0000\r\n2026-12-28,0.192352,1.5428\r\n");
        let log = EnergyLog::open(p.clone());
        let today = day_number(2026, 12, 28);
        log.add(today, 3_600_000.0, 3600.0);
        log.save();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "date,kwh,hours\r\n2026-11-30,1.500000,10.0000\r\n2026-12-28,1.192352,2.5428\r\n");
        let m = log.months(today, 12);
        assert_eq!((m.len(), m[10].kwh, m[10].hours), (12, 1.5, 10.0));
        assert!((m[11].kwh - 1.192352).abs() < 1e-9);
        assert_eq!(m[0].start, day_number(2026, 1, 1));
        assert_eq!(log.days(today, 30).len(), 30);
    }

    #[test]
    fn damaged_history_is_backed_up() {
        let text = "date,kwh,hours\r\n2026-12-27,1.0,5.0\r\n2026-13-40,1.0,5.0\r\ngarbage\r\n2026-12-26,-4,5\r\n";
        let p = temp("bad", text);
        let log = EnergyLog::open(p.clone());
        assert_eq!(log.sum(0, 100_000).kwh, 1.0);
        let copies: Vec<_> = std::fs::read_dir(p.parent().unwrap()).unwrap().flatten().filter(|f| f.file_name().to_string_lossy().contains("damaged")).collect();
        assert_eq!(copies.len(), 1);
        assert_eq!(std::fs::read_to_string(copies[0].path()).unwrap(), text);
    }

    #[test]
    fn unreadable_history_is_never_overwritten() {
        let p = temp("dir", "").parent().unwrap().to_path_buf(); // a folder cannot be read as a file
        let log = EnergyLog::open(p.clone());
        log.add(1, 1.0, 1.0);
        log.save();
        assert!(!log.healthy() && p.is_dir());
    }

    #[test]
    fn settings_keep_the_csharp_format() {
        let text = "PsuEfficiency=87\r\nBoardWatts=14\r\nFanWatts=8\r\nMonitorWatts=40\r\nWidgetX=2240\r\nWidgetY=1141\r\nPricePerKwh=11\r\nCurrency=NPR\r\nShowWidget=False\r\nShowTaskbar=True\r\nWidgetOnTop=True\r\n";
        let s = Settings::parse(text);
        assert_eq!(s.write(), text);
        assert_eq!(s.cost(100.0).unwrap(), "NPR 1,100.00");
        let bad = Settings::parse("PsuEfficiency=900\nPricePerKwh=NaN\nCurrency=\nWidgetX=NaN\nWidgetY=NaN");
        assert_eq!((bad.psu_efficiency, bad.price, bad.widget), (87.0, None, None));
        assert!(bad.cost(1.0).is_none());
    }
}
