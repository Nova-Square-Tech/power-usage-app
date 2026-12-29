//! Installs the PawnIO driver and Rigjoule's sensor service from the Settings page. Rigjoule starts a second copy
//! of itself as administrator with `--setup-sensors`, and that copy reports back through its exit code.
use crate::{link, sensors};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Com::Urlmon::URLDownloadToFileW;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Services::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;

const INSTALLER: &str = "PawnIO_setup.exe";
const URL: &str = "https://github.com/namazso/PawnIO.Setup/releases/download/2.2.0/PawnIO_setup.exe";
/// SHA-256 of the 2.2.0 installer, as published on GitHub. A new version needs both lines changed.
const SHA256: &str = "1f519a22e47187f70a1379a48ca604981c4fcf694f4e65b734aaa74a9fba3032";
const SERVICE: PCWSTR = w!("RigjouleSensor");
/// The service and folder from before the app was renamed. Setup replaces them.
const OLD_SERVICE: PCWSTR = w!("WattBarSensor");
const OLD_FOLDER: &str = "WattBar";

const DONE: u32 = 0;
const NO_FOLDER: u32 = 10;
const NO_DOWNLOAD: u32 = 11;
const BAD_DOWNLOAD: u32 = 12;
const DRIVER_FAILED: u32 = 13;
const SERVICE_FAILED: u32 = 14;
const RESTART: u32 = 3010;
const REFUSED: u32 = 1223; // what Windows returns when the prompt is declined

pub fn message(code: u32) -> &'static str {
    match code {
        DONE => "Installed.",
        RESTART => "Installed. Restart Windows to finish.",
        REFUSED => "Not installed. The Windows prompt was declined.",
        NO_FOLDER => "Could not write to Program Files.",
        NO_DOWNLOAD => "Could not download the driver. Check the connection.",
        BAD_DOWNLOAD => "The download was damaged, so it was not used.",
        DRIVER_FAILED => "The driver could not be installed.",
        SERVICE_FAILED => "The driver is in, but the service did not start.",
        _ => "Setup stopped unexpectedly. Try again.",
    }
}

fn driver_installed() -> bool {
    let key = w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\PawnIO");
    let mut b = [0u16; 32];
    let mut size = 64u32;
    if unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, key, w!("DisplayVersion"), RRF_RT_REG_SZ, None, Some(b.as_mut_ptr() as _), Some(&mut size)) }.is_err() { return false; }
    recent(String::from_utf16_lossy(&b[..size as usize / 2]).trim_end_matches('\0'))
}

fn recent(version: &str) -> bool {
    let mut n = version.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    (n.next().unwrap_or(0), n.next().unwrap_or(0)) >= (2, 2)
}

/// Closes a service handle when it goes out of use.
struct Handle(SC_HANDLE);
impl Drop for Handle { fn drop(&mut self) { unsafe { let _ = CloseServiceHandle(self.0); } } }

unsafe fn open(name: PCWSTR, manager: u32, access: u32) -> windows::core::Result<(Handle, windows::core::Result<Handle>)> {
    let m = Handle(OpenSCManagerW(None, None, manager)?);
    let s = OpenServiceW(m.0, name, access).map(Handle);
    Ok((m, s))
}

/// True when the driver and the service are both set up. Cheap enough to ask once a second.
pub fn installed() -> bool { driver_installed() && matches!(unsafe { open(SERVICE, SC_MANAGER_CONNECT, SERVICE_QUERY_STATUS) }, Ok((_, Ok(_)))) }

/// Shows the Windows administrator prompt, waits for the setup to end and returns its exit code.
pub fn run_elevated(argument: PCWSTR, window: isize) -> u32 {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Ok(exe) = std::env::current_exe() else { return 1 };
        let exe = HSTRING::from(exe.as_path());
        let mut i = SHELLEXECUTEINFOW { cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32, fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC, hwnd: HWND(window as _), lpVerb: w!("runas"), lpFile: PCWSTR(exe.as_ptr()), lpParameters: argument, ..Default::default() };
        if let Err(e) = ShellExecuteExW(&mut i) { return WIN32_ERROR::from_error(&e).map_or(1, |e| e.0); }
        WaitForSingleObject(i.hProcess, INFINITE);
        let mut code = 1;
        let _ = GetExitCodeProcess(i.hProcess, &mut code);
        let _ = CloseHandle(i.hProcess);
        code
    }
}

// ------------------------------------------------------------ everything below runs as administrator

/// Program Files, because a service must not run a file that ordinary programs can replace.
fn folder(name: &str) -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        Some(Path::new(&s?).join(name))
    }
}

fn genuine(file: &Path) -> bool {
    let Ok(data) = std::fs::read(file) else { return false };
    let mut hash = [0u8; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, &data, &mut hash) }.is_ok() && hash.iter().map(|b| format!("{b:02x}")).collect::<String>() == SHA256
}

/// Puts a checked installer in the protected folder: the copy beside Rigjoule.exe, or else the one on GitHub.
fn fetch(beside: &Path, to: &Path, url: &str) -> Result<(), u32> {
    if std::fs::copy(beside, to).is_ok() && genuine(to) { return Ok(()); }
    let _ = std::fs::remove_file(to);
    if unsafe { URLDownloadToFileW(None, &HSTRING::from(url), &HSTRING::from(to), 0, None) }.is_err() { return Err(NO_DOWNLOAD); }
    if genuine(to) { return Ok(()); }
    let _ = std::fs::remove_file(to);
    Err(BAD_DOWNLOAD)
}

unsafe fn stop(service: &Handle) {
    let mut s = SERVICE_STATUS::default();
    let _ = ControlService(service.0, SERVICE_CONTROL_STOP, &mut s);
    for _ in 0..50 {
        if QueryServiceStatus(service.0, &mut s).is_err() || s.dwCurrentState == SERVICE_STOPPED { break; }
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_millis(300)); // until Windows lets go of the file
}

unsafe fn start_service(dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let exe = dir.join("RigjouleSensor.exe");
    let command = HSTRING::from(format!("\"{}\" --service", exe.display()));
    let (manager, old) = open(SERVICE, SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE, SERVICE_ALL_ACCESS)?;
    if let Ok(s) = &old { stop(s); }
    std::fs::copy(std::env::current_exe()?, &exe)?;
    let service = match old {
        Ok(s) => { ChangeServiceConfigW(s.0, SERVICE_WIN32_OWN_PROCESS, SERVICE_AUTO_START, SERVICE_ERROR_NORMAL, &command, None, None, None, None, None, None)?; s }
        Err(_) => Handle(CreateServiceW(manager.0, SERVICE, w!("Rigjoule sensor service"), SERVICE_ALL_ACCESS, SERVICE_WIN32_OWN_PROCESS, SERVICE_AUTO_START, SERVICE_ERROR_NORMAL, &command, None, None, None, None, None)?),
    };
    let mut text: Vec<u16> = "Reads the processor and integrated graphics temperatures for Rigjoule.\0".encode_utf16().collect();
    let _ = ChangeServiceConfig2W(service.0, SERVICE_CONFIG_DESCRIPTION, Some(&SERVICE_DESCRIPTIONW { lpDescription: windows::core::PWSTR(text.as_mut_ptr()) } as *const _ as _));
    let mut restart = SC_ACTION { Type: SC_ACTION_RESTART, Delay: 60_000 };
    let _ = ChangeServiceConfig2W(service.0, SERVICE_CONFIG_FAILURE_ACTIONS, Some(&SERVICE_FAILURE_ACTIONSW { dwResetPeriod: 86_400, cActions: 1, lpsaActions: &mut restart, ..Default::default() } as *const _ as _));
    StartServiceW(service.0, None)?;
    Ok(())
}

fn install() -> Result<u32, u32> {
    let dir = folder("Rigjoule").ok_or(NO_FOLDER)?;
    std::fs::create_dir_all(&dir).map_err(|_| NO_FOLDER)?;
    let mut result = DONE;
    if !driver_installed() {
        let to = dir.join(INSTALLER);
        fetch(&crate::store::beside(INSTALLER), &to, URL)?;
        let ran = std::process::Command::new(&to).args(["-install", "-silent"]).creation_flags(CREATE_NO_WINDOW.0).status();
        let _ = std::fs::remove_file(&to);
        match ran.ok().and_then(|s| s.code()) { Some(0) => {} Some(3010) => result = RESTART, _ => return Err(DRIVER_FAILED) }
    }
    if let Err(e) = unsafe { start_service(&dir) } { crate::store::log(&format!("Sensor service: {e}")); return Err(SERVICE_FAILED); }
    delete(OLD_SERVICE, OLD_FOLDER, &["WattBarSensor.exe", "WattBar.log", "IntelMSR.bin", "IntelMCHBAR.bin"]);
    for _ in 0..20 {
        if sensors::chip_temps(link::NAME).0.is_some() { return Ok(result); }
        std::thread::sleep(Duration::from_millis(500));
    }
    Ok(RESTART) // installed, but nothing to read until Windows restarts
}

/// `--setup-sensors`
pub fn setup() -> u32 {
    unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); }
    install().unwrap_or_else(|code| code)
}

/// `--remove-sensors`. Leaves the driver, which other programs may use.
pub fn remove() -> u32 { delete(SERVICE, "Rigjoule", &["RigjouleSensor.exe", "Rigjoule.log"]) }

fn delete(service: PCWSTR, dir: &str, files: &[&str]) -> u32 {
    unsafe {
        if let Ok((_, Ok(s))) = open(service, SC_MANAGER_CONNECT, SERVICE_ALL_ACCESS) {
            stop(&s);
            if DeleteService(s.0).is_err() { return SERVICE_FAILED; }
        }
    }
    let Some(dir) = folder(dir) else { return NO_FOLDER };
    for f in files { let _ = std::fs::remove_file(dir.join(f)); }
    let _ = std::fs::remove_dir(dir); // only succeeds when empty
    DONE
}

#[cfg(test)]
mod tests {
    use super::*;
    fn temp(name: &str) -> PathBuf { std::env::temp_dir().join(format!("rigjoule-{name}-{}", std::process::id())) }

    #[test]
    fn versions() {
        assert!(recent("2.2.0") && recent("2.10") && recent("3.0.1"));
        assert!(!recent("2.1.9") && !recent("") && !recent("1.9"));
    }

    #[test]
    fn local_installer_is_used_and_checked() {
        let to = temp("local");
        let nowhere = "https://rigjoule.invalid/x.exe";
        assert_eq!(fetch(Path::new("driver/PawnIO_setup.exe"), &to, nowhere), Ok(()));
        assert!(genuine(&to));
        assert_eq!(fetch(Path::new("Cargo.toml"), &to, nowhere), Err(NO_DOWNLOAD), "a wrong file is never kept");
        assert!(!to.exists());
    }

    /// Needs the internet: cargo test --offline -- --ignored
    #[test]
    #[ignore]
    fn downloads_when_missing() {
        let to = temp("download");
        assert_eq!(fetch(Path::new("not-there.exe"), &to, URL), Ok(()));
        assert!(genuine(&to));
        assert_eq!(fetch(Path::new("not-there.exe"), &to, "https://github.com/namazso/PawnIO.Setup/raw/HEAD/README.md"), Err(BAD_DOWNLOAD));
        assert!(!to.exists());
    }
}
