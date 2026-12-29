//! What each window looks like. Layout units are the same at every size; the caller scales them to the window.
use crate::draw::*;
use crate::sensors::*;
use crate::store::{self, EnergyLog, Settings, Usage};

/// One fixed colour for each component, whatever its size or order. Indexed by component id.
const COLORS: [u32; 9] = [0x338CED, 0xA8569A, 0xE76624, 0x00A888, 0xD28E05, 0xE24D8B, 0x0AAC23, 0x9887EF, 0xEB6263];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Action { OpenSettings, CloseSettings, Daily, Monthly, Toggle(usize), SavePrice, SaveEstimates, InstallDriver }

/// Names and order match the edit boxes made in main.rs.
pub const FIELDS: usize = 6;

pub struct Page<'a> {
    pub sample: Option<&'a Sample>,
    pub settings: &'a Settings,
    pub log: &'a EnergyLog,
    pub started: f64,
    pub average: f64,
    pub peak: f64,
    pub session_kwh: f64,
    pub history: &'a [(f64, f64)],
    pub monthly: bool,
    pub in_settings: bool,
    pub start_with_windows: bool,
    pub installed: bool,
    pub installing: bool,
    /// Beside Save price, beside Apply, and under Install driver.
    pub messages: [&'a str; 3],
    pub mouse: Option<(f32, f32)>,
    pub focus: Option<Action>,
}

#[derive(Default)]
pub struct Output { pub hits: Vec<(Rect, Action)>, pub fields: Vec<Rect>, /** Where the picture follows the mouse. */ pub charts: Vec<Rect> }

pub fn watts(w: f64) -> String { if w < 9.95 { format!("{w:.1} W") } else { format!("{w:.0} W") } }
pub fn whole(w: f64) -> String { format!("{w:.0} W") }
pub fn energy(kwh: f64) -> String {
    if kwh < 0.09995 { format!("{:.1} Wh", kwh * 1000.0) } else if kwh < 9.995 { format!("{kwh:.2} kWh") } else { format!("{kwh:.1} kWh") }
}
fn degrees(t: Option<f64>) -> String { t.map_or("--".into(), |t| format!("{t:.0} °C")) }
fn percent(p: Option<f64>) -> String { p.map_or("--".into(), |p| format!("{p:.0}%")) }

pub const WIDTH: f32 = 1240.0;
const MARGIN: f32 = 20.0;
const TOP: f32 = 12.0;
const RIGHT: f32 = 690.0;
const ROW: f32 = 27.0;
const PART: f32 = 17.0;
const TABLE: f32 = 18.0;

fn missing(s: &Sample) -> String {
    let names: Vec<&str> = s.components.iter().filter(|c| c.source == Source::Unavailable).map(|c| c.name).collect();
    if names.is_empty() { String::new() } else { format!("⚠ No reading from: {}. The total is too low while this lasts.", names.join(", ")) }
}

fn needs_service(s: &Sample) -> bool { s.components.iter().any(|c| (c.id == CPU || c.id == IGPU) && c.temp.is_none()) }

/// Height the page needs at full width, so the caller can choose a scale at which everything fits.
pub fn height(p: &Page) -> f32 {
    if p.in_settings { return 420.0; }
    let mut top = TOP + 88.0;
    if let Some(s) = p.sample { if !missing(s).is_empty() { top += 20.0; } }
    if !p.log.healthy() { top += 20.0; }
    let right = p.sample.map_or(0.0, |s| {
        62.0 + s.components.iter().map(|c| ROW + if c.parts.is_empty() { 0.0 } else { c.parts.len() as f32 * PART + 4.0 }).sum::<f32>() + if needs_service(s) { 22.0 } else { 0.0 }
    });
    top + right.max(22.0 + 130.0 + 42.0 + 13.0 * TABLE + 40.0) + TOP
}

fn button(c: &Canvas, out: &mut Output, p: &Page, r: Rect, label: &str, action: Action, on: bool) {
    let hot = p.mouse.is_some_and(|m| r.has(m));
    c.fill(r, 4.0, if on || hot { 0x3A3A3A } else { 0x2A2A2A });
    c.outline(r, 4.0, if p.focus == Some(action) { TEXT } else if on { MUTED } else { 0x6A6A6A });
    c.text(r.x, r.y + (r.h - 17.3) / 2.0, r.w, label, 13.0, false, TEXT, Align::Center);
    out.hits.push((r, action));
}

pub fn page(c: &Canvas, p: &Page, w: f32, h: f32) -> Output {
    let mut out = Output::default();
    if p.in_settings { settings_page(c, p, w, &mut out); return out; }
    let Some(s) = p.sample else {
        c.text(MARGIN, TOP, 400.0, "Reading sensors", 24.0, true, TEXT, Align::Left);
        return out;
    };

    let label = |x: f32, y: f32, w: f32, t: &str| { c.text(x, y, w, t, 12.0, false, MUTED, Align::Left); };
    let stat = |x: f32, name: &str, value: &str| { label(x, TOP, 180.0, name); c.text(x, TOP + 17.0, 180.0, value, 17.0, true, TEXT, Align::Left); };
    label(MARGIN, TOP, 300.0, "Estimated total power draw");
    c.text(MARGIN - 2.0, TOP + 9.0, 300.0, &whole(s.total()), 36.0, true, TEXT, Align::Left);
    label(MARGIN, TOP + 58.0, 300.0, &format!("{} measured by sensors, {} estimated", whole(s.measured()), whole(s.total() - s.measured())));
    stat(340.0, "Average", &whole(p.average));
    stat(450.0, "Peak", &whole(p.peak));
    stat(560.0, "Energy used", &energy(p.session_kwh));
    label(340.0, TOP + 45.0, 320.0, &format!("Since Rigjoule started at {}", store::clock(p.started, false)));
    let today = store::local_now().day;
    let cost = |kwh: f64| p.settings.cost(kwh).unwrap_or_else(|| "Set a price in Settings".into());
    for (x, name, u) in [(700.0, "Today, estimated", p.log.days(today, 1)[0]), (890.0, "This month, estimated", p.log.months(today, 1)[0])] {
        stat(x, name, &energy(u.kwh));
        label(x, TOP + 45.0, 180.0, &cost(u.kwh));
    }
    button(c, &mut out, p, Rect::new(w - MARGIN - 78.0, TOP, 78.0, 30.0), "Settings", Action::OpenSettings, false);

    let mut top = TOP + 88.0;
    for t in [missing(s), if p.log.healthy() { String::new() } else { "⚠ The energy history can't be saved right now. Rigjoule.log has the reason.".into() }] {
        if !t.is_empty() { c.text(MARGIN, top - 8.0, w - 2.0 * MARGIN, &t, 13.0, false, WARN, Align::Left); top += 20.0; }
    }

    let right = w - MARGIN - RIGHT;
    components(c, p.installed, s, right, top);

    // Left column: live chart, then energy use and cost. The charts take whatever height is spare.
    let lw = right - 30.0 - MARGIN;
    let bottom = h - TOP;
    let spare = bottom - top - 22.0 - 42.0 - 40.0;
    let live = (spare * 0.38).max(130.0);
    c.text(MARGIN, top, lw, "Total draw, last 10 minutes", 14.0, true, TEXT, Align::Left);
    let chart = Rect::new(MARGIN, top + 22.0, lw, live);
    live_chart(c, chart, p.history, p.mouse);
    let y = top + 22.0 + live + 10.0;
    c.text(MARGIN, y + 3.0, 300.0, "Estimated energy use and cost", 14.0, true, TEXT, Align::Left);
    button(c, &mut out, p, Rect::new(MARGIN + lw - 134.0, y, 58.0, 26.0), "Daily", Action::Daily, !p.monthly);
    button(c, &mut out, p, Rect::new(MARGIN + lw - 70.0, y, 70.0, 26.0), "Monthly", Action::Monthly, p.monthly);
    let data = if p.monthly { p.log.months(today, 12) } else { p.log.days(today, 30) };
    let y = y + 32.0;
    let table = 268.0;
    let area = Rect::new(MARGIN, y, lw - table - 10.0, bottom - 36.0 - y);
    usage_table(c, &data, p, Rect::new(MARGIN + lw - table, y, table, 0.0));
    let note = format!("Based on the estimated total{}. Counted only while Rigjoule is running{}.",
        if p.settings.monitor_watts > 0.0 { ", including the monitor allowance" } else { "" },
        p.log.first_day().map_or(String::new(), |d| format!(", since {}", store::long_date(d))));
    c.paragraph(MARGIN, bottom - 32.0, lw, &note, 12.0, MUTED);
    usage_chart(c, area, &data, p);
    out.charts = vec![chart, area];
    out
}

fn components(c: &Canvas, installed: bool, s: &Sample, x: f32, mut y: f32) {
    c.text(x, y, 200.0, "Components", 14.0, true, TEXT, Align::Left);
    y += 24.0;
    let total: f32 = s.components.iter().map(|i| i.watts as f32).sum();
    let mut at = x;
    for i in &s.components {
        let w = i.watts as f32 / total.max(1.0) * RIGHT;
        if w > 2.5 { c.fill(Rect::new(at, y, w - 2.0, 8.0), 2.0, COLORS[i.id]); }
        at += w;
    }
    y += 14.0;
    // Right edges of the columns.
    let (live, temp, tag, power) = (x + 490.0, x + 548.0, x + 626.0, x + RIGHT);
    let cell = |edge: f32, w: f32, y: f32, t: &str, size: f32, bold: bool, ink: u32| { c.text(edge - w, y, w, t, size, bold, ink, Align::Right); };
    cell(live, 200.0, y, "Right now", 11.0, false, MUTED);
    cell(temp, 54.0, y, "Temp.", 11.0, false, MUTED);
    cell(power, 60.0, y, "Power", 11.0, false, MUTED);
    y += 18.0;
    for i in &s.components {
        c.line((x, y), (x + RIGHT, y), 1.0, LINE);
        c.dot(x + 5.0, y + 14.0, 5.0, COLORS[i.id]);
        let live_width = if i.live.is_empty() { 0.0 } else { c.measure(&i.live, 12.0, false) + 12.0 };
        let name = c.text(x + 20.0, y + 4.0, 200.0, i.name, 14.0, false, TEXT, Align::Left);
        c.text(x + 28.0 + name, y + 6.0, live - live_width - x - 28.0 - name, &i.hardware, 12.0, false, MUTED, Align::Left);
        cell(live, 240.0, y + 5.0, &i.live, 12.0, false, TEXT);
        if matches!(i.id, CPU | IGPU | GPU) { cell(temp, 54.0, y + 5.0, &degrees(i.temp), 12.0, false, TEXT); }
        cell(tag, 74.0, y + 5.0, match i.source { Source::Measured => "Measured", Source::Estimated => "Estimated", _ => "No reading" }, 12.0, false, MUTED);
        cell(power, 60.0, y + 4.0, &if i.source == Source::Unavailable { "--".into() } else { watts(i.watts) }, 14.0, true, TEXT);
        y += ROW;
        for q in &i.parts {
            c.text(x + 20.0, y - 1.0, 196.0, &q.name, 12.0, false, MUTED, Align::Left);
            cell(x + 336.0, 118.0, y - 1.0, &q.space, 12.0, false, MUTED);
            cell(live, 146.0, y - 1.0, &q.live, 12.0, false, MUTED);
            if i.id == STORAGE { cell(temp, 54.0, y - 1.0, &degrees(q.temp), 12.0, false, MUTED); }
            cell(power, 60.0, y - 1.0, &watts(q.watts), 12.0, false, MUTED);
            y += PART;
        }
        if !i.parts.is_empty() { y += 4.0; }
    }
    if needs_service(s) {
        let t = if installed { "No processor or integrated graphics temperature right now. Restarting Windows may help." } else { "Processor and integrated graphics temperatures need a driver. Install it under Settings." };
        c.text(x, y + 4.0, RIGHT, t, 12.0, false, MUTED, Align::Left);
    }
}

fn tip(c: &Canvas, r: Rect, x: f32, text: &str) {
    let w = c.measure(text, 11.0, false) + 16.0;
    let x = if x + 10.0 + w > r.x + r.w { (x - 10.0 - w).max(r.x) } else { x + 10.0 };
    c.fill(Rect::new(x, r.y, w, 23.0), 4.0, 0x2E2E2E);
    c.text(x + 8.0, r.y + 4.0, w - 16.0, text, 11.0, false, TEXT, Align::Left);
}

/// Smallest of 1, 2, 2.5 or 5 times a power of ten that covers the value in four steps.
fn step(top: f64) -> f64 {
    if top <= 0.0 { return 0.25; }
    let p = 10f64.powf((top / 4.0).log10().floor());
    [1.0, 2.0, 2.5, 5.0].iter().map(|m| m * p).find(|s| s * 4.0 >= top * 0.999_999).unwrap_or(p * 10.0)
}

fn number(v: f64) -> String { let s = format!("{v:.5}"); s.trim_end_matches('0').trim_end_matches('.').to_string() }

/// Grid lines with labels. Returns the plot area and the value at its top.
fn axis(c: &Canvas, r: Rect, left: f32, top: f64, unit: &str) -> (Rect, f64) {
    let plot = Rect::new(r.x + left, r.y + 8.0, r.w - left - 6.0, r.h - 28.0);
    let step = step(top);
    let n = if top <= 0.0 { 4 } else { (top / step - 1e-9).ceil().max(1.0) as i32 };
    for i in 0..=n {
        let y = (plot.y + plot.h * (1.0 - i as f32 / n as f32)).round() + 0.5;
        c.line((plot.x, y), (plot.x + plot.w, y), 1.0, LINE);
        c.text(r.x, y - 7.5, left - 8.0, &format!("{}{}", number(step * i as f64), if i == n { unit } else { "" }), 11.0, false, MUTED, Align::Right);
    }
    (plot, step * n as f64)
}

fn live_chart(c: &Canvas, r: Rect, data: &[(f64, f64)], mouse: Option<(f32, f32)>) {
    let top = data.iter().map(|d| d.1).fold(0.0, f64::max) * 1.05;
    let (plot, max) = axis(c, r, 46.0, if data.is_empty() { 100.0 } else { top }, " W");
    let y = plot.y + plot.h + 5.0;
    c.text(plot.x, y, 80.0, "10 min ago", 11.0, false, MUTED, Align::Left);
    c.text(plot.x, y, plot.w, "5 min ago", 11.0, false, MUTED, Align::Center);
    c.text(plot.x, y, plot.w, "Now", 11.0, false, MUTED, Align::Right);
    let Some(&(end, _)) = data.last() else { return };
    let at = |d: &(f64, f64)| (plot.x + plot.w * (1.0 - (end - d.0) as f32 / 600.0), plot.y + plot.h * (1.0 - (d.1 / max) as f32));
    c.clip(Rect::new(plot.x, r.y, plot.w + 6.0, r.h), || {
        // Break the line where the PC was asleep instead of drawing across the gap.
        let mut from = 0;
        for i in 1..=data.len() {
            if i < data.len() && data[i].0 - data[i - 1].0 < 5.0 { continue; }
            c.path(&data[from..i].iter().map(at).collect::<Vec<_>>(), Some(plot.y + plot.h), 2.0, ACCENT);
            from = i;
        }
    });
    let Some(m) = mouse.filter(|m| plot.has(*m)) else { return };
    let near = data.iter().min_by(|a, b| (at(a).0 - m.0).abs().total_cmp(&(at(b).0 - m.0).abs())).unwrap();
    let q = at(near);
    if q.0 < plot.x { return; }
    c.line((q.0, plot.y), (q.0, plot.y + plot.h), 1.0, MUTED);
    c.dot(q.0, q.1, 6.0, SURFACE);
    c.dot(q.0, q.1, 4.5, ACCENT);
    tip(c, r, q.0, &format!("{}   {}", whole(near.1), store::clock(near.0, true)));
}

fn period(u: &Usage, monthly: bool) -> String { if monthly { store::month_year(u.start) } else { store::week_day(u.start) } }

fn usage_chart(c: &Canvas, r: Rect, data: &[Usage], p: &Page) {
    let (plot, max) = axis(c, r, 54.0, data.iter().map(|u| u.kwh).fold(0.0, f64::max), " kWh");
    let slot = plot.w / data.len() as f32;
    let bar = (slot - 2.0).min(24.0);
    let hit = p.mouse.filter(|m| plot.has(*m)).map(|m| ((m.0 - plot.x) / slot) as usize).filter(|i| *i < data.len());
    if let Some(i) = hit { c.fill_alpha(Rect::new(plot.x + i as f32 * slot, plot.y, slot, plot.h), 0.0, 0xFFFFFF, 0.08); }
    // As many labels as fit: every second month, or every one, two or more weeks.
    let every = if p.monthly { 2 } else { 7 * (52.0 / (slot * 7.0)).ceil().max(1.0) as usize };
    let base = plot.y + plot.h;
    for (i, u) in data.iter().enumerate() {
        let mid = plot.x + (i as f32 + 0.5) * slot;
        let bh = (u.kwh / max) as f32 * plot.h;
        if bh > 0.0 {
            // Rounded at the top only: the lower corners are clipped off at the baseline.
            let round = (bar / 2.0).min(4.0).min(bh);
            c.clip(Rect::new(mid - bar / 2.0 - 1.0, plot.y - 1.0, bar + 2.0, plot.h + 1.0), || c.fill(Rect::new(mid - bar / 2.0, base - bh, bar, bh + round), round, ACCENT));
        }
        // Count back from the newest bar, so the current period is always labelled.
        if (data.len() - 1 - i) % every == 0 {
            let t = if p.monthly { store::short_month(u.start).to_string() } else { store::day_month(u.start) };
            let w = c.measure(&t, 11.0, false) + 1.0;
            c.text((mid - w / 2.0).min(r.x + r.w - w), base + 5.0, w, &t, 11.0, false, MUTED, Align::Left);
        }
    }
    if let Some(i) = hit {
        let u = &data[i];
        let value = if u.hours == 0.0 { "nothing recorded".into() } else { energy(u.kwh) + &p.settings.cost(u.kwh).map_or(String::new(), |t| format!("   {t}")) };
        tip(c, Rect::new(r.x, r.y, r.w + 278.0, r.h), plot.x + (i as f32 + 0.5) * slot, &format!("{}   {value}", period(u, p.monthly)));
    }
}

fn usage_table(c: &Canvas, data: &[Usage], p: &Page, r: Rect) {
    let mut y = r.y;
    let mut row = |cells: [&str; 4], ink: u32| {
        c.text(r.x, y, 70.0, cells[0], 12.0, false, ink, Align::Left);
        for (edge, w, t) in [(122.0, 52.0, cells[1]), (190.0, 64.0, cells[2]), (r.w, 74.0, cells[3])] { c.text(r.x + edge - w, y, w, t, 12.0, false, ink, Align::Right); }
        y += TABLE;
    };
    row([if p.monthly { "Month" } else { "Day" }, "Recorded", "Energy", "Cost"], MUTED);
    // Newest first, skipping periods with nothing recorded. The chart shows the full range.
    for u in data.iter().rev().filter(|u| u.hours > 0.0).take(if p.monthly { 12 } else { 7 }) {
        let time = if u.hours < 1.0 { format!("{:.0} min", u.hours * 60.0) } else { format!("{:.1} h", u.hours) };
        row([&period(u, p.monthly), &time, &energy(u.kwh), &p.settings.cost(u.kwh).unwrap_or("--".into())], TEXT);
    }
}

fn tick(c: &Canvas, area: Rect, on: bool, hot: bool, label: &str) {
    let r = Rect::new(area.x, area.y + 4.0, 18.0, 18.0);
    c.fill(r, 4.0, if on { ACCENT } else { 0x262626 });
    c.outline(r, 4.0, if hot { TEXT } else if on { ACCENT } else { 0x8A8A8A });
    if on { c.path(&[(r.x + 4.0, r.y + 9.0), (r.x + 8.0, r.y + 13.0), (r.x + 14.0, r.y + 5.0)], None, 2.0, 0x101010); }
    c.text(r.x + 28.0, r.y, area.w - 28.0, label, 13.0, false, TEXT, Align::Left);
}

fn settings_page(c: &Canvas, p: &Page, w: f32, out: &mut Output) {
    c.text(MARGIN, TOP, 300.0, "Settings", 24.0, true, TEXT, Align::Left);
    button(c, out, p, Rect::new(w - MARGIN - 140.0, TOP + 2.0, 140.0, 30.0), "Back to power use", Action::CloseSettings, false);
    let y = 76.0;
    let col = (w - 2.0 * MARGIN) / 3.0;
    let (x1, x2, x3) = (MARGIN, MARGIN + col, MARGIN + 2.0 * col);
    let cw = col - 40.0;
    for (x, t) in [(x1, "Display"), (x2, "Electricity price"), (x3, "Estimates")] { c.text(x, y, cw, t, 14.0, true, TEXT, Align::Left); }
    let on = [p.settings.show_widget, p.settings.widget_on_top, p.settings.show_taskbar, p.start_with_windows];
    for (i, t) in ["Show desktop widget", "Keep widget above other windows", "Show readout on the taskbar", "Start with Windows, minimized to the tray"].iter().enumerate() {
        let area = Rect::new(x1, y + 24.0 + i as f32 * 29.0, cw, 27.0);
        tick(c, area, on[i], p.focus == Some(Action::Toggle(i)) || p.mouse.is_some_and(|m| area.has(m)), t);
        out.hits.push((area, Action::Toggle(i)));
    }
    // The tick only reports; the button is what changes it.
    let d = y + 158.0;
    c.text(x1, d, cw, "Temperature driver", 14.0, true, TEXT, Align::Left);
    c.paragraph(x1, d + 26.0, cw, "Lets Rigjoule read the processor and integrated graphics temperatures. Windows will ask for permission.", 13.0, MUTED);
    tick(c, Rect::new(x1, d + 66.0, cw, 27.0), p.installed, false, if p.installed { "Driver installed" } else { "Driver not installed" });
    let r = Rect::new(x1, d + 100.0, 112.0, 30.0);
    if p.installed || p.installing {
        c.outline(r, 4.0, 0x3A3A3A);
        c.text(r.x, r.y + 6.4, r.w, if p.installing { "Installing" } else { "Install driver" }, 13.0, false, 0x6A6A6A, Align::Center);
    } else { button(c, out, p, r, "Install driver", Action::InstallDriver, false); }
    c.paragraph(x1 + 124.0, r.y - 2.0, cw - 124.0, p.messages[2], 13.0, MUTED);
    c.paragraph(x2, y + 26.0, cw, "From your electricity bill. Leave the price empty to show energy only. Past days are priced at the current price too.", 13.0, MUTED);
    c.paragraph(x3, y + 26.0, cw, "This PC has no sensor for these parts. Adjust the allowances if you know better figures.", 13.0, MUTED);
    let mut field = |x: f32, i: usize, label: &str, unit: &str| {
        let r = Rect::new(x + cw - 104.0, y + 74.0 + i as f32 * 37.0, 74.0, 28.0);
        c.text(x, r.y + 5.0, cw - 112.0, label, 13.0, false, TEXT, Align::Left);
        c.fill(r, 0.0, 0x262626);
        c.outline(r, 0.0, 0x6A6A6A);
        c.text(r.x + 82.0, r.y + 5.0, 22.0, unit, 13.0, false, TEXT, Align::Left);
        out.fields.push(r);
    };
    field(x2, 0, "Price per kWh", "");
    field(x2, 1, "Currency symbol or code", "");
    field(x3, 0, "Power supply efficiency (50 to 100)", "%");
    field(x3, 1, "Chipset, network and audio", "W");
    field(x3, 2, "Fans and USB devices", "W");
    field(x3, 3, "Monitor (0 leaves it out of the total)", "W");
    for (x, row, w, label, action, message) in [(x2, 2.0, 86.0, "Save price", Action::SavePrice, p.messages[0]), (x3, 4.0, 62.0, "Apply", Action::SaveEstimates, p.messages[1])] {
        let r = Rect::new(x, y + 78.0 + row * 37.0, w, 30.0);
        button(c, out, p, r, label, action, false);
        c.text(r.x + w + 12.0, r.y + 6.0, cw - w - 12.0, message, 13.0, false, MUTED, Align::Left);
    }
}

pub const WIDGET: (f32, f32) = (300.0, 206.0);
pub fn widget(c: &Canvas, s: Option<&Sample>) {
    let r = Rect::new(0.0, 0.0, WIDGET.0, WIDGET.1);
    c.fill_alpha(r, 8.0, SURFACE, 0.95);
    c.outline(r, 8.0, 0x3A3A3A);
    c.text(14.0, 10.0, 200.0, "Total power draw", 12.0, false, MUTED, Align::Left);
    c.text(13.0, 22.0, 200.0, &s.map_or("-- W".into(), |s| whole(s.total())), 30.0, true, TEXT, Align::Left);
    let mut y = 68.0;
    let mut row = |ink: u32, name: &str, busy: &str, temp: &str, power: &str| {
        c.dot(18.0, y + 8.0, 4.0, ink);
        c.text(29.0, y, 122.0, name, 12.0, false, MUTED, Align::Left);
        for (edge, w, t) in [(188.0, 36.0, busy), (238.0, if busy.is_empty() { 150.0 } else { 46.0 }, temp), (286.0, 44.0, power)] { c.text(edge - w, y, w, t, 12.0, false, TEXT, Align::Right); }
        y += 21.0;
    };
    let Some(s) = s else { return };
    let mut shown = 0.0;
    for i in s.components.iter().filter(|i| i.id <= STORAGE) {
        shown += i.watts;
        let temp = match i.id { MEMORY => String::new(), STORAGE => i.parts.iter().filter_map(|p| p.temp).reduce(f64::max).map_or(String::new(), |t| degrees(Some(t))), _ => degrees(i.temp) };
        // Memory has no temperature, so its longer text runs through that column.
        let (busy, temp) = if i.id == MEMORY { (String::new(), s.memory.clone()) } else { (percent(i.percent), temp) };
        row(COLORS[i.id], i.name, &busy, &temp, &if i.source == Source::Unavailable { "--".into() } else { whole(i.watts) });
    }
    row(MUTED, "Other parts", "", "", &whole(s.total() - shown));
}

pub const TASKBAR: (f32, f32) = (412.0, 40.0);
/// Total watts, then how busy each part is.
pub fn taskbar(c: &Canvas, s: Option<&Sample>, light: bool, hover: bool) {
    let (ink, soft) = if light { (0x191919, 0x555555) } else { (0xFFFFFF, 0xC4C4C4) };
    // Nearly invisible fill, so the whole area takes clicks.
    c.fill_alpha(Rect::new(0.0, 0.0, TASKBAR.0, TASKBAR.1), 4.0, 0x808080, if hover { 0.15 } else { 0.01 });
    c.text(4.0, 9.0, 66.0, &s.map_or("-- W".into(), |s| whole(s.total())), 16.0, true, ink, Align::Right);
    let Some(s) = s else { return };
    // Memory sticks report no temperature that Windows can read, so that cell shows the amount in use instead.
    let cells = [
        ("CPU", s.percent(CPU), Some(s.temp(CPU))), ("iGPU", s.percent(IGPU), Some(s.temp(IGPU))), ("HDD", s.hdd, Some(s.hdd_temp)),
        ("GPU", s.percent(GPU), Some(s.temp(GPU))), ("RAM", s.percent(MEMORY), None), (s.ssd_label, s.ssd, Some(s.ssd_temp)),
    ];
    for (i, (name, value, temp)) in cells.iter().enumerate() {
        let (x, y) = ([82.0, 179.0, 320.0][i % 3], 4.0 + (i / 3) as f32 * 15.5);
        c.text(x, y, 34.0, name, 11.0, false, soft, Align::Left);
        let Some(t) = temp else { c.text(x + 30.0, y, 116.0, &s.memory, 11.0, true, ink, Align::Left); continue };
        c.text(x + 30.0, y, 32.0, &percent(*value), 11.0, true, ink, Align::Right);
        c.text(x + 62.0, y, 28.0, &t.map_or("--".into(), |t| format!("{t:.0}°")), 11.0, false, ink, Align::Right);
    }
}
