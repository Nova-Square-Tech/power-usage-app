//! The low-level half of Rigjoule. A small Windows service that reads the CPU package and
//! integrated GPU temperature registers once a second and publishes them for Rigjoule to read.
//!
//! Only kernel code can reach these registers, so each read goes through the signed PawnIO driver. The driver
//! runs two of its own signed modules, built in here, and this service calls only their read functions.
use crate::link::{self, Block, Temps};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::*};
use std::time::Duration;
use windows::core::{w, HSTRING, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Security::Authorization::*;
use windows::Win32::Security::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Services::*;
use windows::Win32::System::IO::DeviceIoControl;

const DEVICE: u32 = 41394 << 16;
const LOAD_MODULE: u32 = DEVICE | 0x821 << 2;
const EXECUTE: u32 = DEVICE | 0x841 << 2;

const PACKAGE_THERM_STATUS: u64 = 0x1B1;
const TEMPERATURE_TARGET: u64 = 0x1A2;
/// GT_THERM_STATUS, in the processor's memory-mapped registers. 12th Gen Core datasheet, volume 2.
const GT_THERM_STATUS: u64 = 0x59C0;

/// One signed module loaded into the driver.
struct Module(HANDLE);

impl Module {
    fn load(name: &str, code: &[u8]) -> Result<Module, String> {
        unsafe {
            let h = CreateFileW(w!(r"\\?\GLOBALROOT\Device\PawnIO"), (GENERIC_READ | GENERIC_WRITE).0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, None).map_err(|e| format!("PawnIO driver: {e}"))?;
            let m = Module(h);
            DeviceIoControl(h, LOAD_MODULE, Some(code.as_ptr() as _), code.len() as u32, None, 0, None, None).map_err(|e| format!("{name}: {e}"))?;
            Ok(m)
        }
    }

    /// Calls a function that takes one number and returns one.
    fn call(&self, function: &str, input: u64) -> Option<u64> {
        let mut data = [0u8; 40];
        data[..function.len()].copy_from_slice(function.as_bytes());
        data[32..].copy_from_slice(&input.to_le_bytes());
        let (mut out, mut got) = (0u64, 0u32);
        unsafe { DeviceIoControl(self.0, EXECUTE, Some(data.as_ptr() as _), 40, Some(&mut out as *mut _ as _), 8, Some(&mut got), None) }.ok()?;
        (got == 8).then_some(out)
    }
}

impl Drop for Module { fn drop(&mut self) { unsafe { let _ = CloseHandle(self.0); } } }

/// Both registers count degrees below the processor's limit, in bits 16 to 23.
fn below_limit(limit: u64, status: u64) -> Option<f64> {
    let limit = limit >> 16 & 0xFF;
    let t = limit as f64 - (status >> 16 & 0xFF) as f64;
    ((60..=130).contains(&limit) && t > 0.0).then_some(t)
}

struct Chip { msr: Module, limit: u64, mmio: Result<Module, String> }

impl Chip {
    fn open() -> Result<Chip, String> {
        let msr = Module::load("IntelMSR", include_bytes!("../modules/IntelMSR.bin"))?;
        let limit = msr.call("ioctl_read_msr", TEMPERATURE_TARGET).ok_or("temperature limit not readable")?;
        Ok(Chip { msr, limit, mmio: Module::load("IntelMCHBAR", include_bytes!("../modules/IntelMCHBAR.bin")) })
    }
    fn package(&self) -> Option<u64> { self.msr.call("ioctl_read_msr", PACKAGE_THERM_STATUS) }
    fn graphics(&self) -> Option<u64> { self.mmio.as_ref().ok()?.call("ioctl_read_dword", GT_THERM_STATUS) }
    fn read(&self) -> Temps {
        // Bit 31 of the graphics register says whether its reading is valid.
        (self.package().and_then(|v| below_limit(self.limit, v)), self.graphics().filter(|v| v >> 31 & 1 == 1).and_then(|v| below_limit(self.limit, v)))
    }
}

/// Shared memory that this service can write and signed-in users can only read.
unsafe fn publish() -> windows::core::Result<&'static Block> {
    let mut sd = PSECURITY_DESCRIPTOR::default();
    ConvertStringSecurityDescriptorToSecurityDescriptorW(w!("D:P(A;;GA;;;SY)(A;;GR;;;IU)"), SDDL_REVISION_1, &mut sd, None)?;
    let access = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0, bInheritHandle: false.into() };
    let h = CreateFileMappingW(INVALID_HANDLE_VALUE, Some(&access), PAGE_READWRITE, 0, 4096, &HSTRING::from(link::NAME))?;
    let p = MapViewOfFile(h, FILE_MAP_WRITE, 0, 0, 0);
    if p.Value.is_null() { return Err(windows::core::Error::from_thread()); }
    Ok(&*(p.Value as *const Block))
}

static STOP: AtomicBool = AtomicBool::new(false);
static STATUS: AtomicIsize = AtomicIsize::new(0);

fn report(state: SERVICE_STATUS_CURRENT_STATE, error: u32) {
    let accept = if state == SERVICE_RUNNING { SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN } else { 0 };
    let s = SERVICE_STATUS { dwServiceType: SERVICE_WIN32_OWN_PROCESS, dwCurrentState: state, dwControlsAccepted: accept, dwWin32ExitCode: error, dwWaitHint: 3000, ..Default::default() };
    unsafe { let _ = SetServiceStatus(SERVICE_STATUS_HANDLE(STATUS.load(SeqCst) as _), &s); }
}

unsafe extern "system" fn control(code: u32) {
    if code == SERVICE_CONTROL_STOP || code == SERVICE_CONTROL_SHUTDOWN { STOP.store(true, SeqCst); report(SERVICE_STOP_PENDING, 0); }
}

unsafe extern "system" fn service(_: u32, _: *mut PWSTR) {
    let Ok(h) = RegisterServiceCtrlHandlerW(w!("RigjouleSensor"), Some(control)) else { return };
    STATUS.store(h.0 as isize, SeqCst);
    let block = match publish() { Ok(b) => b, Err(e) => return report(SERVICE_STOPPED, WIN32_ERROR::from_error(&e).map_or(1, |e| e.0)) };
    report(SERVICE_RUNNING, 0);
    let mut chip = None;
    let mut wait = 0;
    while !STOP.load(SeqCst) {
        // The driver may start later or be updated, so keep trying, but not every second.
        if chip.is_none() && wait == 0 { chip = Chip::open().ok(); wait = 30; }
        wait = if wait > 0 { wait - 1 } else { 0 };
        let temps = chip.as_ref().map_or((None, None), |c| c.read());
        if temps.0.is_none() { chip = None; }
        block.write(std::time::SystemTime::UNIX_EPOCH.elapsed().map_or(0.0, |d| d.as_secs_f64()), temps);
        std::thread::sleep(Duration::from_secs(1));
    }
    report(SERVICE_STOPPED, 0);
}

/// `--read-sensors | more`, as administrator.
pub fn once() {
    match Chip::open() {
        Err(e) => println!("Could not read the sensors. {e}"),
        Ok(c) => {
            if let Err(e) = &c.mmio { println!("No integrated GPU register: {e}"); }
            println!("limit {:#x}, package {:x?}, graphics {:x?}, temperatures {:?}", c.limit, c.package(), c.graphics(), c.read());
        }
    }
}

/// `--service`, which only Windows uses.
pub fn run() {
    let mut name: Vec<u16> = "RigjouleSensor\0".encode_utf16().collect();
    let table = [SERVICE_TABLE_ENTRYW { lpServiceName: PWSTR(name.as_mut_ptr()), lpServiceProc: Some(service) }, SERVICE_TABLE_ENTRYW::default()];
    unsafe { let _ = StartServiceCtrlDispatcherW(table.as_ptr()); }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn degrees_from_registers() {
        assert_eq!(below_limit(100 << 16, 0x8000_0000 | 48 << 16 | 0x88), Some(52.0));
        assert_eq!(below_limit(100 << 16 | 5 << 24, 0), Some(100.0), "a lowered fan target is not part of the limit");
        assert_eq!(below_limit(0, 48 << 16), None, "no limit read");
        assert_eq!(below_limit(100 << 16, 100 << 16), None);
    }
}
