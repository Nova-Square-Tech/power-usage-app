//! Reads every sensor once a second on a background thread. Nothing here needs administrator rights.
use crate::link;
use crate::store::{self, EnergyLog, Settings};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};
use windows::core::{w, PCWSTR};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
use windows::Win32::System::Registry::*;

pub const CPU: usize = 0;
pub const IGPU: usize = 1;
pub const GPU: usize = 2;
pub const MEMORY: usize = 3;
pub const STORAGE: usize = 4;
pub const BOARD: usize = 5;
pub const FANS: usize = 6;
pub const PSU: usize = 7;
pub const MONITOR: usize = 8;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Source { Measured, Estimated, Unavailable }

#[derive(Clone, Debug, Default)]
pub struct Part { pub name: String, pub space: String, pub live: String, pub temp: Option<f64>, pub watts: f64 }

#[derive(Clone, Debug)]
pub struct Component {
    pub id: usize,
    pub name: &'static str,
    pub hardware: String,
    pub source: Source,
    pub watts: f64,
    /// How busy it is, 0 to 100.
    pub percent: Option<f64>,
    /// Real-time values such as "14.2 of 31.8 GB".
    pub live: String,
    pub temp: Option<f64>,
    /// Breakdown of watts. Never added to the total a second time.
    pub parts: Vec<Part>,
}

impl Component {
    fn new(id: usize, name: &'static str, hardware: String, source: Source, watts: f64) -> Self {
        Component { id, name, hardware, source, watts, percent: None, live: String::new(), temp: None, parts: vec![] }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Sample {
    pub time: f64,
    pub components: Vec<Component>,
    /// Busiest hard drive and busiest solid state drive. None when the PC has none.
    pub hdd: Option<f64>,
    pub ssd: Option<f64>,
    pub ssd_label: &'static str,
    /// Memory in use, such as "12.5/32 GB (39%)".
    pub memory: String,
    /// Hottest drive of each kind.
    pub hdd_temp: Option<f64>,
    pub ssd_temp: Option<f64>,
}

impl Sample {
    pub fn total(&self) -> f64 { self.components.iter().map(|c| c.watts).sum() }
    pub fn measured(&self) -> f64 { self.components.iter().filter(|c| c.source == Source::Measured).map(|c| c.watts).sum() }
    pub fn get(&self, id: usize) -> Option<&Component> { self.components.iter().find(|c| c.id == id) }
    pub fn temp(&self, id: usize) -> Option<f64> { self.get(id).and_then(|c| c.temp) }
    pub fn percent(&self, id: usize) -> Option<f64> { self.get(id).and_then(|c| c.percent) }
}

#[derive(Default)]
pub struct Stats { pub started: f64, pub peak: f64, pub watt_seconds: f64, pub seconds: f64, pub history: VecDeque<(f64, f64)> }

/// What the sensor thread and the windows share.
pub struct Shared {
    pub sample: Mutex<Option<Arc<Sample>>>,
    pub stats: Mutex<Stats>,
    pub settings: Mutex<Settings>,
    pub log: EnergyLog,
}

impl Shared {
    pub fn record(&self, s: Sample) {
        let total = s.total();
        let mut st = self.stats.lock().unwrap();
        match st.history.back() {
            None => st.started = s.time,
            Some(&(last, _)) => {
                let dt = s.time - last;
                // A longer gap means the PC was asleep, so nothing was measured in it.
                if dt > 0.0 && dt < 5.0 {
                    st.watt_seconds += total * dt;
                    st.seconds += dt;
                    self.log.add(store::local_now().day, total * dt, dt);
                }
            }
        }
        st.peak = st.peak.max(total);
        st.history.push_back((s.time, total));
        while st.history.len() > 600 { st.history.pop_front(); }
        drop(st);
        *self.sample.lock().unwrap() = Some(Arc::new(s));
    }
}

// ---------------------------------------------------------------- Windows calls used only here

#[repr(C)]
struct PdhItem { name: *const u16, status: u32, value: f64 }
#[link(name = "pdh")]
extern "system" {
    fn PdhOpenQueryW(source: *const u16, user: usize, query: *mut *mut c_void) -> u32;
    fn PdhAddEnglishCounterW(query: *mut c_void, path: *const u16, user: usize, counter: *mut *mut c_void) -> u32;
    fn PdhCollectQueryData(query: *mut c_void) -> u32;
    fn PdhGetFormattedCounterArrayW(counter: *mut c_void, format: u32, size: *mut u32, count: *mut u32, items: *mut c_void) -> u32;
}
#[repr(C)]
#[derive(Default)]
struct MemoryStatus { length: u32, load: u32, total: u64, free: u64, rest: [u64; 5] }
#[link(name = "kernel32")]
extern "system" {
    fn CreateFileW(name: *const u16, access: u32, share: u32, sec: *const c_void, disposition: u32, flags: u32, template: *const c_void) -> isize;
    fn DeviceIoControl(h: isize, code: u32, input: *const c_void, in_len: u32, out: *mut c_void, out_len: u32, got: *mut u32, overlapped: *const c_void) -> i32;
    fn GetDevicePowerState(h: isize, on: *mut i32) -> i32;
    fn CloseHandle(h: isize) -> i32;
    fn GlobalMemoryStatusEx(m: *mut MemoryStatus) -> i32;
    fn GetDiskFreeSpaceExW(dir: *const u16, free: *mut u64, total: *mut u64, total_free: *mut u64) -> i32;
    fn GetSystemFirmwareTable(provider: u32, id: u32, buf: *mut u8, size: u32) -> u32;
    fn LoadLibraryExW(name: *const u16, file: isize, flags: u32) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    fn OpenFileMappingW(access: u32, inherit: i32, name: *const u16) -> isize;
    fn MapViewOfFile(h: isize, access: u32, high: u32, low: u32, size: usize) -> *const u8;
    fn UnmapViewOfFile(p: *const u8) -> i32;
}

fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }

/// Windows performance counters.
struct Pdh { query: *mut c_void, buf: Vec<u64> }
struct Counter(*mut c_void);

impl Pdh {
    fn new() -> Pdh {
        let mut query = std::ptr::null_mut();
        unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut query) };
        Pdh { query, buf: vec![] }
    }
    fn add(&self, path: &str) -> Counter {
        let mut c = std::ptr::null_mut();
        unsafe { PdhAddEnglishCounterW(self.query, wide(path).as_ptr(), 0, &mut c) };
        Counter(c)
    }
    fn collect(&self) { unsafe { PdhCollectQueryData(self.query) }; }
    /// Current valid values with lower-case instance names.
    fn read(&mut self, c: &Counter) -> Vec<(String, f64)> {
        const DOUBLE_NO_CAP: u32 = 0x200 | 0x8000;
        if c.0.is_null() { return vec![]; }
        let (mut size, mut count) = (0u32, 0u32);
        unsafe {
            if PdhGetFormattedCounterArrayW(c.0, DOUBLE_NO_CAP, &mut size, &mut count, std::ptr::null_mut()) != 0x8000_07D2 { return vec![]; }
            self.buf.resize(size as usize / 8 + 1, 0);
            if PdhGetFormattedCounterArrayW(c.0, DOUBLE_NO_CAP, &mut size, &mut count, self.buf.as_mut_ptr() as _) != 0 { return vec![]; }
            std::slice::from_raw_parts(self.buf.as_ptr() as *const PdhItem, count as usize).iter()
                .filter(|i| i.status <= 1) // 0 = valid, 1 = new data
                .map(|i| (PCWSTR(i.name).to_string().unwrap_or_default().to_lowercase(), i.value)).collect()
        }
    }
}

fn find(values: &[(String, f64)], name: &str) -> Option<f64> { values.iter().find(|v| v.0 == name).map(|v| v.1) }

/// Loads a driver library from System32 only.
fn library(name: &str) -> Option<*mut c_void> {
    let h = unsafe { LoadLibraryExW(wide(name).as_ptr(), 0, 0x800) };
    (!h.is_null()).then_some(h)
}
unsafe fn proc<T: Copy>(lib: *mut c_void, name: &[u8]) -> Option<T> {
    debug_assert!(name.ends_with(b"\0") && std::mem::size_of::<T>() == std::mem::size_of::<usize>());
    let p = GetProcAddress(lib, name.as_ptr());
    if p.is_null() { None } else { Some(std::mem::transmute_copy(&p)) }
}

type Handle = *mut c_void;

/// NVIDIA driver library.
struct Nvml {
    init: unsafe extern "C" fn() -> i32,
    shutdown: unsafe extern "C" fn() -> i32,
    count: unsafe extern "C" fn(*mut u32) -> i32,
    device: unsafe extern "C" fn(u32, *mut Handle) -> i32,
    name: unsafe extern "C" fn(Handle, *mut u8, u32) -> i32,
    power: unsafe extern "C" fn(Handle, *mut u32) -> i32,
    usage: unsafe extern "C" fn(Handle, *mut [u32; 2]) -> i32,
    temp: unsafe extern "C" fn(Handle, i32, *mut u32) -> i32,
    memory: unsafe extern "C" fn(Handle, *mut [u64; 5]) -> i32,
    clock: unsafe extern "C" fn(Handle, i32, *mut u32) -> i32,
    ready: bool,
    next_try: f64,
}

#[derive(Default)]
struct Card { name: String, watts: Option<f64>, percent: Option<f64>, temp: Option<f64>, memory: Option<(f64, f64)>, mhz: Option<u32> }

impl Nvml {
    fn load() -> Option<Nvml> {
        let l = library("nvml.dll")?;
        unsafe {
            Some(Nvml {
                init: proc(l, b"nvmlInit_v2\0")?, shutdown: proc(l, b"nvmlShutdown\0")?, count: proc(l, b"nvmlDeviceGetCount_v2\0")?,
                device: proc(l, b"nvmlDeviceGetHandleByIndex_v2\0")?, name: proc(l, b"nvmlDeviceGetName\0")?, power: proc(l, b"nvmlDeviceGetPowerUsage\0")?,
                usage: proc(l, b"nvmlDeviceGetUtilizationRates\0")?, temp: proc(l, b"nvmlDeviceGetTemperature\0")?,
                memory: proc(l, b"nvmlDeviceGetMemoryInfo_v2\0")?, clock: proc(l, b"nvmlDeviceGetClockInfo\0")?, ready: false, next_try: 0.0,
            })
        }
    }

    fn read(&mut self) -> Vec<Card> {
        unsafe {
            if !self.ready {
                if store::unix_now() < self.next_try { return vec![]; }
                self.next_try = store::unix_now() + 15.0;
                if (self.init)() != 0 { return vec![]; }
                self.ready = true;
            }
            let mut n = 0;
            if (self.count)(&mut n) != 0 { self.reset(); return vec![]; }
            let mut cards = vec![];
            for i in 0..n {
                let mut d = std::ptr::null_mut();
                if (self.device)(i, &mut d) != 0 { continue; }
                let mut name = [0u8; 96];
                (self.name)(d, name.as_mut_ptr(), 96);
                let len = name.iter().position(|b| *b == 0).unwrap_or(0);
                let (mut mw, mut use_, mut t, mut mhz) = (0u32, [0u32; 2], 0u32, 0u32);
                let mut mem = [0u64; 5];
                mem[0] = 40 | 2 << 24; // structure size and version
                let rc = (self.power)(d, &mut mw);
                cards.push(Card {
                    name: String::from_utf8_lossy(&name[..len]).into_owned(),
                    watts: (rc == 0).then(|| mw as f64 / 1000.0),
                    percent: ((self.usage)(d, &mut use_) == 0).then(|| use_[0] as f64),
                    temp: ((self.temp)(d, 0, &mut t) == 0).then(|| t as f64),
                    memory: ((self.memory)(d, &mut mem) == 0).then(|| (gib(mem[4]), gib(mem[1]))),
                    mhz: ((self.clock)(d, 0, &mut mhz) == 0).then_some(mhz),
                });
                if rc != 0 && rc != 3 { self.reset(); break; } // 3 = not supported; anything else may be a driver restart
            }
            cards
        }
    }

    unsafe fn reset(&mut self) { (self.shutdown)(); self.ready = false; }
}

/// Intel graphics driver library. Usage comes from two running totals: time busy and time passed.
struct Igcl { init: unsafe extern "C" fn(*mut u32, *mut Handle) -> u32, devices: unsafe extern "C" fn(Handle, *mut u32, *mut Handle) -> u32, telemetry: unsafe extern "C" fn(Handle, *mut u64) -> u32, device: Handle, last: Option<(f64, f64)>, next_try: f64 }

impl Igcl {
    fn load() -> Option<Igcl> {
        let l = library("ControlLib.dll")?;
        unsafe { Some(Igcl { init: proc(l, b"ctlInit\0")?, devices: proc(l, b"ctlEnumerateDevices\0")?, telemetry: proc(l, b"ctlPowerTelemetryGet\0")?, device: std::ptr::null_mut(), last: None, next_try: 0.0 }) }
    }

    fn percent(&mut self) -> Option<f64> {
        unsafe {
            if self.device.is_null() {
                if store::unix_now() < self.next_try { return None; }
                self.next_try = store::unix_now() + 15.0;
                let mut args = [0u32; 9];
                args[0] = 36; // structure size
                args[2] = 0x10001; // library version 1.1
                let mut api = std::ptr::null_mut();
                if (self.init)(args.as_mut_ptr(), &mut api) != 0 { return None; }
                let mut list = [std::ptr::null_mut(); 8];
                let mut n = 0;
                if (self.devices)(api, &mut n, std::ptr::null_mut()) != 0 || n == 0 { return None; }
                n = n.min(8);
                if (self.devices)(api, &mut n, list.as_mut_ptr()) != 0 { return None; }
                self.device = list[0];
            }
            // Items are 24 bytes each after an 8-byte header: supported flag, unit, type, value.
            let mut b = [0u64; 512];
            b[0] = 200;
            if (self.telemetry)(self.device, b.as_mut_ptr()) != 0 { self.device = std::ptr::null_mut(); self.last = None; return None; }
            let item = |i: usize| (b[1 + i * 3] & 0xFF != 0).then(|| f64::from_bits(b[3 + i * 3]));
            let now = (item(0)?, item(5)?);
            let before = self.last.replace(now)?;
            let dt = now.0 - before.0;
            (dt > 0.0).then(|| ((now.1 - before.1) / dt * 100.0).clamp(0.0, 100.0))
        }
    }
}

/// CPU and integrated GPU temperatures from Rigjoule's sensor service. Nothing while it is not running.
pub fn chip_temps(name: &str) -> link::Temps {
    unsafe {
        let h = OpenFileMappingW(4, 0, wide(name).as_ptr());
        if h == 0 { return (None, None); }
        let p = MapViewOfFile(h, 4, 0, 0, 0);
        let mut temps = (None, None);
        if !p.is_null() {
            temps = (*(p as *const link::Block)).read(store::unix_now());
            UnmapViewOfFile(p);
        }
        CloseHandle(h);
        temps
    }
}

// ---------------------------------------------------------------- hardware scan

struct Drive {
    index: u32,
    model: String,
    spins: bool,
    nvme: bool,
    standby: f64,
    idle: f64,
    active: f64,
    temp: Option<f64>,
    next_temp: f64,
    space: String,
    next_space: f64,
}

struct Hardware { cpu: String, igpu: String, igpu_luid: String, board: String, memory: String, monitor: String, sticks: usize, drives: Vec<Drive> }

fn registry(path: PCWSTR, name: PCWSTR) -> String {
    let mut buf = [0u16; 256];
    let mut size = 512u32;
    let rc = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, path, name, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as _), Some(&mut size)) };
    if rc.is_err() { return String::new(); }
    String::from_utf16_lossy(&buf[..size as usize / 2]).trim_end_matches('\0').trim().to_string()
}

fn plain(name: &str) -> String { name.replace("(R)", "").replace("(TM)", "").split_whitespace().collect::<Vec<_>>().join(" ") }

fn physical(index: u32) -> Option<isize> {
    let h = unsafe { CreateFileW(wide(&format!(r"\\.\PhysicalDrive{index}")).as_ptr(), 0, 3, std::ptr::null(), 3, 0, std::ptr::null()) };
    (h != -1).then_some(h)
}

/// IOCTL_STORAGE_QUERY_PROPERTY. The drive needs no write or read permission for it.
fn query_drive(h: isize, input: &[u32], out: &mut [u8]) -> bool {
    let mut got = 0;
    unsafe { DeviceIoControl(h, 0x2D1400, input.as_ptr() as _, input.len() as u32 * 4, out.as_mut_ptr() as _, out.len() as u32, &mut got, std::ptr::null()) != 0 }
}

fn is_awake(h: isize) -> bool { let mut on = 1; unsafe { GetDevicePowerState(h, &mut on) == 0 || on != 0 } }

fn drive_temp(h: isize, nvme: bool) -> Option<f64> {
    let mut b = [0u8; 560];
    if nvme {
        // Health log (page 2) from the NVMe controller: header 8 bytes, protocol data 40, then the log.
        let ask = [50u32, 0, 3, 2, 2, 0, 40, 512, 0, 0, 0, 0];
        let mut input = [0u32; 140];
        input[..12].copy_from_slice(&ask);
        if query_drive(h, &input, &mut b) {
            let kelvin = u16::from_le_bytes([b[49], b[50]]) as f64;
            if (200.0..450.0).contains(&kelvin) { return Some(kelvin - 273.0); }
        }
    }
    if query_drive(h, &[52, 0, 0], &mut b) && u16::from_le_bytes([b[12], b[13]]) > 0 {
        let c = i16::from_le_bytes([b[26], b[27]]) as f64;
        if (1.0..150.0).contains(&c) { return Some(c); }
    }
    None
}

fn scan_drive(index: u32) -> Option<Drive> {
    let h = physical(index)?;
    let mut b = [0u8; 1024];
    let mut found = None;
    if query_drive(h, &[0, 0, 0], &mut b) {
        let at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) as usize;
        let text = |o: usize| if o == 0 || o >= b.len() { String::new() } else { String::from_utf8_lossy(b[o..].split(|c| *c == 0).next().unwrap()).into_owned() };
        let model = format!("{} {}", text(at(12)), text(at(16))).split_whitespace().collect::<Vec<_>>().join(" ");
        let nvme = at(28) == 17;
        let mut p = [0u8; 16];
        let spins = !nvme && query_drive(h, &[7, 0, 0], &mut p) && p[8] != 0;
        // Datasheet watts for the drives in this PC, and typical values for any other drive.
        let (standby, idle, active) = if model.contains("ST2000VX016") { (0.25, 2.5, 3.7) }
            else if model.contains("DT01ACA100") { (1.0, 3.7, 6.4) }
            else if model.contains("G325E1TB") { (0.005, 0.03, 3.2) }
            else if spins { (0.8, 4.0, 6.5) }
            else if nvme { (0.01, 0.5, 5.0) }
            else { (0.05, 0.3, 2.5) };
        found = Some(Drive { index, model, spins, nvme, standby, idle, active, temp: None, next_temp: 0.0, space: String::new(), next_space: 0.0 });
    }
    unsafe { CloseHandle(h) };
    found
}

/// Reads memory stick details from the BIOS tables.
fn scan_memory() -> (usize, String) {
    const RSMB: u32 = u32::from_be_bytes(*b"RSMB");
    let size = unsafe { GetSystemFirmwareTable(RSMB, 0, std::ptr::null_mut(), 0) };
    let mut t = vec![0u8; size as usize];
    unsafe { GetSystemFirmwareTable(RSMB, 0, t.as_mut_ptr(), size) };
    let (mut at, mut sticks, mut mb, mut kind, mut speed) = (8, 0, 0u64, 0u8, 0u16);
    while at + 4 <= t.len() {
        let len = t[at + 1] as usize;
        if len < 4 || at + len > t.len() { break; }
        let s = &t[at..at + len];
        let word = |o: usize| if o + 2 <= len { u16::from_le_bytes([s[o], s[o + 1]]) } else { 0 };
        if s[0] == 17 && word(12) != 0 && word(12) != 0xFFFF {
            sticks += 1;
            mb += if word(12) == 0x7FFF && len >= 32 { u32::from_le_bytes(s[28..32].try_into().unwrap()) as u64 } else { word(12) as u64 };
            if len > 18 { kind = s[18]; }
            speed = if word(32) != 0 { word(32) } else { word(21) };
        }
        at += len;
        while at + 1 < t.len() && (t[at] != 0 || t[at + 1] != 0) { at += 1; } // skip the strings
        at += 2;
    }
    if sticks == 0 { return (2, "Memory".into()); }
    let kind = match kind { 34 => "DDR5", 26 => "DDR4", _ => "RAM" };
    (sticks, format!("{} GB {kind}-{speed}, {sticks} sticks", mb / 1024))
}

fn scan_monitors() -> String {
    use windows::Win32::Devices::Display::*;
    unsafe {
        let (mut np, mut nm) = (0, 0);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm).is_err() { return String::new(); }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), None).is_err() { return String::new(); }
        let mut names = vec![];
        for p in &paths[..np as usize] {
            let mut n = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
            n.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
            n.header.size = std::mem::size_of_val(&n) as u32;
            n.header.adapterId = p.targetInfo.adapterId;
            n.header.id = p.targetInfo.id;
            if DisplayConfigGetDeviceInfo(&mut n.header) == 0 {
                let s = String::from_utf16_lossy(n.monitorFriendlyDeviceName.split(|c| *c == 0).next().unwrap());
                if !s.is_empty() { names.push(s); }
            }
        }
        names.join(", ")
    }
}

impl Hardware {
    fn scan() -> Hardware {
        let (sticks, memory) = scan_memory();
        let bios = w!(r"HARDWARE\DESCRIPTION\System\BIOS");
        let maker = registry(bios, w!("BaseBoardManufacturer"));
        let (mut igpu, mut igpu_luid) = (String::new(), String::new());
        unsafe {
            if let Ok(f) = CreateDXGIFactory1::<IDXGIFactory1>() {
                for i in 0.. {
                    let Ok(a) = f.EnumAdapters1(i) else { break };
                    if let Ok(d) = a.GetDesc1() {
                        if d.VendorId == 0x8086 {
                            igpu = plain(&String::from_utf16_lossy(d.Description.split(|c| *c == 0).next().unwrap()));
                            igpu_luid = format!("luid_0x{:08x}_0x{:08x}", d.AdapterLuid.HighPart, d.AdapterLuid.LowPart);
                        }
                    }
                }
            }
        }
        let cpu = plain(&registry(w!(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0"), w!("ProcessorNameString")));
        Hardware {
            cpu: cpu.split(" CPU").next().unwrap_or(&cpu).to_string(),
            igpu, igpu_luid,
            board: format!("{} {}", if maker.starts_with("Gigabyte") { "Gigabyte" } else { &maker }, registry(bios, w!("BaseBoardProduct"))),
            memory, sticks,
            monitor: scan_monitors(),
            drives: (0..32).filter_map(scan_drive).collect(),
        }
    }
}

// ---------------------------------------------------------------- readings

/// Voltage regulators on the motherboard waste roughly a tenth of what the CPU draws.
const VRM_LOSS: f64 = 0.10;
/// Typical DDR5 module: about 1 W idle, about 3 W busy.
const STICK_IDLE: f64 = 1.0;
const STICK_BUSY: f64 = 3.0;

pub struct Sensors { pdh: Pdh, energy: Counter, time: Counter, utility: Counter, mhz: Counter, idle: Counter, read: Counter, write: Counter, shared: Counter, nvml: Option<Nvml>, igcl: Option<Igcl>, hw: Hardware }

fn gib(bytes: u64) -> f64 { bytes as f64 / (1u64 << 30) as f64 }
/// Windows keeps a little memory for itself, so the total is rounded to the size that is installed.
fn memory_text(used: u64, total: u64) -> String { format!("{:.1}/{:.0} GB ({:.0}%)", gib(used), gib(total), used as f64 / total as f64 * 100.0) }
fn percent_text(p: Option<f64>) -> String { p.map_or("--".into(), |p| format!("{p:.0}%")) }

fn rate(bytes: f64) -> String {
    let mb = bytes / 1e6;
    if mb < 0.05 { "0 MB/s".into() } else if mb < 9.95 { format!("{mb:.1} MB/s") } else { format!("{mb:.0} MB/s") }
}

fn space(letters: &str) -> String {
    let (mut free, mut total) = (0u64, 0u64);
    for l in letters.split_whitespace() {
        let (mut f, mut t) = (0, 0);
        if unsafe { GetDiskFreeSpaceExW(wide(&format!("{l}\\")).as_ptr(), std::ptr::null_mut(), &mut t, &mut f) } != 0 { free += f; total += t; }
    }
    if total == 0 { String::new() } else { format!("{:.0} of {:.0} GB", gib(total - free), gib(total)) }
}

impl Sensors {
    pub fn new() -> Sensors {
        let pdh = Pdh::new();
        let s = Sensors {
            energy: pdh.add(r"\Energy Meter(*)\Power"),
            time: pdh.add(r"\Processor(_Total)\% Processor Time"),
            utility: pdh.add(r"\Processor Information(_Total)\% Processor Utility"),
            mhz: pdh.add(r"\Processor Information(_Total)\Actual Frequency"),
            idle: pdh.add(r"\PhysicalDisk(*)\% Idle Time"),
            read: pdh.add(r"\PhysicalDisk(*)\Disk Read Bytes/sec"),
            write: pdh.add(r"\PhysicalDisk(*)\Disk Write Bytes/sec"),
            shared: pdh.add(r"\GPU Adapter Memory(*)\Shared Usage"),
            pdh, nvml: Nvml::load(), igcl: Igcl::load(), hw: Hardware::scan(),
        };
        s.pdh.collect(); // rate counters need two samples
        s
    }

    pub fn read(&mut self, settings: &Settings) -> Sample {
        let now = store::unix_now();
        self.pdh.collect();
        let mut s = Sample { time: now, ssd_label: "SSD", ..Default::default() };
        let (cpu_temp, igpu_temp) = chip_temps(link::NAME);

        // Intel energy counters published by Windows, in milliwatts. The package reading includes the
        // integrated GPU, which is shown on its own, so it is taken out of the CPU here.
        let energy = self.pdh.read(&self.energy);
        let sum = |end: &str| energy.iter().filter(|e| e.0.ends_with(end)).map(|e| e.1).sum::<f64>() / 1000.0;
        let has = |end: &str| energy.iter().any(|e| e.0.ends_with(end));
        let package = sum("_pkg");
        let igpu = sum("_pp1").min(package);
        let mut cpu = Component::new(CPU, "Processor", self.hw.cpu.clone(), if has("_pkg") { Source::Measured } else { Source::Unavailable }, package - igpu);
        if has("_pkg") {
            let cores = sum("_pp0");
            cpu.parts.push(Part { name: "Cores".into(), watts: cores, ..Default::default() });
            cpu.parts.push(Part { name: "Cache, memory controller and I/O".into(), watts: (cpu.watts - cores).max(0.0), ..Default::default() });
        }
        // The same measure Task Manager shows. It can pass 100% while the CPU boosts.
        cpu.percent = self.pdh.read(&self.utility).first().map(|v| v.1.clamp(0.0, 100.0));
        let ghz = self.pdh.read(&self.mhz).first().map(|v| format!("{:.2} GHz · ", v.1 / 1000.0)).unwrap_or_default();
        cpu.live = ghz + &percent_text(cpu.percent);
        cpu.temp = cpu_temp;
        s.components.push(cpu);

        if has("_pkg") && has("_pp1") {
            let mut c = Component::new(IGPU, "Integrated graphics", self.hw.igpu.clone(), Source::Measured, igpu);
            c.percent = self.igcl.as_mut().and_then(|g| g.percent());
            let used = self.pdh.read(&self.shared).into_iter().find(|v| !self.hw.igpu_luid.is_empty() && v.0.starts_with(&self.hw.igpu_luid));
            c.live = used.map(|v| if v.1 < 1e9 { format!("{:.0} MB shared · ", v.1 / 1048576.0) } else { format!("{:.1} GB shared · ", v.1 / (1u64 << 30) as f64) }).unwrap_or_default() + &percent_text(c.percent);
            c.temp = igpu_temp;
            s.components.push(c);
        }

        // Whole graphics card power from the NVIDIA driver.
        let cards = self.nvml.as_mut().map(|n| n.read()).unwrap_or_default();
        let known = cards.iter().any(|c| c.watts.is_some());
        let names = if cards.is_empty() { "No reading from the NVIDIA driver".into() } else { cards.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ") };
        let mut gpu = Component::new(GPU, "Graphics card", names, if known { Source::Measured } else { Source::Unavailable }, cards.iter().filter_map(|c| c.watts).sum());
        if let Some(c) = cards.first() {
            gpu.percent = c.percent;
            gpu.temp = c.temp;
            if let Some((used, total)) = c.memory { gpu.live += &format!("{used:.1} of {total:.0} GB · "); }
            if let Some(m) = c.mhz { gpu.live += &format!("{m} MHz · "); }
            gpu.live += &percent_text(c.percent);
        }
        s.components.push(gpu);

        let load = (find(&self.pdh.read(&self.time), "_total").unwrap_or(0.0) / 100.0).clamp(0.0, 1.0);
        let mut mem = Component::new(MEMORY, "Memory", self.hw.memory.clone(), Source::Estimated, self.hw.sticks as f64 * (STICK_IDLE + (STICK_BUSY - STICK_IDLE) * load));
        let mut m = MemoryStatus { length: 64, ..Default::default() };
        if unsafe { GlobalMemoryStatusEx(&mut m) } != 0 && m.total > 0 {
            let used = m.total - m.free;
            mem.percent = Some(used as f64 / m.total as f64 * 100.0);
            s.memory = memory_text(used, m.total);
            mem.live = format!("{:.1} of {:.1} GB · {}", gib(used), gib(m.total), percent_text(mem.percent));
        }
        s.components.push(mem);
        let storage = self.storage(&mut s, now);
        s.components.push(storage);

        let mut board = Component::new(BOARD, "Motherboard", self.hw.board.clone(), Source::Estimated, settings.board_watts + package * VRM_LOSS);
        board.parts.push(Part { name: "Chipset, network and audio".into(), watts: settings.board_watts, ..Default::default() });
        board.parts.push(Part { name: "CPU voltage regulator losses".into(), watts: package * VRM_LOSS, ..Default::default() });
        s.components.push(board);
        s.components.push(Component::new(FANS, "Fans and USB devices", "Fixed allowance".into(), Source::Estimated, settings.fan_watts));
        let dc = s.total();
        s.components.push(Component::new(PSU, "Power supply losses", format!("Assumes {:.0}% efficiency", settings.psu_efficiency), Source::Estimated, dc / (settings.psu_efficiency / 100.0) - dc));
        if settings.monitor_watts > 0.0 { s.components.push(Component::new(MONITOR, "Monitor", self.hw.monitor.clone(), Source::Estimated, settings.monitor_watts)); }
        s
    }

    fn storage(&mut self, s: &mut Sample, now: f64) -> Component {
        let (idle, read, write) = (self.pdh.read(&self.idle), self.pdh.read(&self.read), self.pdh.read(&self.write));
        let mut c = Component::new(STORAGE, "Storage", format!("{} drives", self.hw.drives.len()), Source::Estimated, 0.0);
        if self.hw.drives.iter().all(|d| d.spins || d.nvme) { s.ssd_label = "NVMe"; }
        let mut bytes = 0.0;
        for d in &mut self.hw.drives {
            // Counter names look like "3 c: d:".
            let mine = |v: &&(String, f64)| v.0.split(' ').next() == Some(d.index.to_string().as_str());
            let letters = idle.iter().find(mine).map(|v| v.0.split_once(' ').map_or("", |x| x.1).to_uppercase()).unwrap_or_default();
            let busy = (100.0 - idle.iter().find(mine).map_or(100.0, |v| v.1)).clamp(0.0, 100.0);
            let moved = read.iter().find(mine).map_or(0.0, |v| v.1) + write.iter().find(mine).map_or(0.0, |v| v.1);
            bytes += moved;
            let handle = physical(d.index);
            let awake = handle.map_or(true, is_awake); // asking does not wake the drive
            if let Some(h) = handle {
                // A sleeping drive is left alone, and hard drives are asked rarely so they can still fall asleep.
                if !awake { d.temp = None; d.next_temp = 0.0; }
                else if now >= d.next_temp || d.next_temp - now > 120.0 { d.temp = drive_temp(h, d.nvme); d.next_temp = now + if d.spins { 60.0 } else { 5.0 }; }
                unsafe { CloseHandle(h) };
            }
            if awake && (now >= d.next_space || d.next_space - now > 120.0) { d.space = space(&letters); d.next_space = now + 30.0; }
            let watts = if awake { d.idle + (d.active - d.idle) * busy / 100.0 } else { d.standby };
            let (class, hottest) = if d.spins { (&mut s.hdd, &mut s.hdd_temp) } else { (&mut s.ssd, &mut s.ssd_temp) };
            *hottest = (*hottest).into_iter().chain(d.temp).reduce(f64::max);
            *class = Some(class.unwrap_or(0.0).max(busy));
            c.parts.push(Part {
                name: if letters.is_empty() { d.model.clone() } else { format!("{} ({letters})", d.model) },
                space: d.space.clone(),
                live: if awake { format!("{} · {busy:.0}%", rate(moved)) } else { "asleep".into() },
                temp: d.temp,
                watts,
            });
        }
        c.watts = c.parts.iter().map(|p| p.watts).sum();
        c.percent = s.hdd.into_iter().chain(s.ssd).reduce(f64::max);
        c.live = rate(bytes);
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_shared_memory() {
        #[link(name = "kernel32")]
        extern "system" { fn CreateFileMappingW(file: isize, sec: *const c_void, protect: u32, high: u32, low: u32, name: *const u16) -> isize; }
        let name = format!("Local\\Rigjoule.Test.{}", std::process::id());
        assert_eq!(chip_temps(&name), (None, None), "service not installed");
        unsafe {
            let h = CreateFileMappingW(-1, std::ptr::null(), 4, 0, 4096, wide(&name).as_ptr());
            let b = &*(MapViewOfFile(h, 2, 0, 0, 0) as *const link::Block);
            b.write(store::unix_now(), (Some(52.0), Some(47.0)));
            assert_eq!(chip_temps(&name), (Some(52.0), Some(47.0)));
            b.write(store::unix_now() - 60.0, (Some(52.0), Some(47.0)));
            assert_eq!(chip_temps(&name), (None, None), "service stopped");
            CloseHandle(h);
        }
    }

    #[test]
    fn memory_shows_used_and_total() {
        let gb = |v: f64| (v * (1u64 << 30) as f64) as u64;
        assert_eq!(memory_text(gb(12.5), gb(31.8)), "12.5/32 GB (39%)");
    }

    #[test]
    fn sleep_is_not_counted() {
        let dir = std::env::temp_dir().join(format!("rigjoule-rec-{}.csv", std::process::id()));
        let shared = Shared { sample: Mutex::new(None), stats: Default::default(), settings: Default::default(), log: EnergyLog::open(dir) };
        for t in [0.0, 1.0, 2.0, 5000.0, 5001.0] {
            shared.record(Sample { time: t, components: vec![Component::new(FANS, "x", String::new(), Source::Estimated, 100.0)], ..Default::default() });
        }
        let st = shared.stats.lock().unwrap();
        assert_eq!((st.watt_seconds, st.seconds), (300.0, 3.0));
    }
}
