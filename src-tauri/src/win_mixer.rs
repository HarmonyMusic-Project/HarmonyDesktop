//! Names Harmony's sound in the Windows volume mixer. The webview plays it from its own `msedgewebview2.exe` process, so
//! Windows lists it as "Microsoft Edge WebView2" with Edge's icon; WebView2 has no setting for that, but the audio sessions
//! can be renamed through Core Audio. Only sessions of this app's own webview processes are touched, so other programs and
//! browsers keep their names. The idea is from Drapondur/ChangeVolumeMixerForWebView (MIT).

use std::{collections::HashMap, time::Duration};

use windows::{
    core::{Interface, PCWSTR},
    Win32::{
        Media::Audio::{
            eRender, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, MMDeviceEnumerator,
            DEVICE_STATE_ACTIVE,
        },
        System::{
            Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED},
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
            },
        },
    },
};

const NAME: &str = "Harmony";
/// How often the sessions are looked through: a song's sound starts a session, and the name should be there within moments.
const EVERY: Duration = Duration::from_secs(2);

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Every running process: its parent and the name of its program.
fn processes() -> HashMap<u32, (u32, String)> {
    let mut all = HashMap::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return all };
        let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            let length = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            let exe = String::from_utf16_lossy(&entry.szExeFile[..length]).to_lowercase();
            all.insert(entry.th32ProcessID, (entry.th32ParentProcessID, exe));
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = windows::Win32::Foundation::CloseHandle(snapshot);
    }
    all
}

/// Whether `pid` is one of this app's webview processes: a `msedgewebview2.exe` with this process further up its parents.
fn is_ours(pid: u32, ours: u32, all: &HashMap<u32, (u32, String)>) -> bool {
    match all.get(&pid) {
        Some((_, exe)) if exe == "msedgewebview2.exe" => {}
        _ => return false,
    }
    let mut at = pid;
    // The depth is bounded: a stale parent id can loop back on itself.
    for _ in 0..16 {
        let Some((parent, _)) = all.get(&at) else { return false };
        if *parent == ours {
            return true;
        }
        at = *parent;
    }
    false
}

fn rename(icon: &[u16]) -> windows::core::Result<()> {
    unsafe {
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let devices = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        let ours = std::process::id();
        let name = wide(NAME);
        let mut all: Option<HashMap<u32, (u32, String)>> = None;

        for index in 0..devices.GetCount()? {
            let Ok(manager) = devices.Item(index)?.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
            let sessions = manager.GetSessionEnumerator()?;
            for at in 0..sessions.GetCount()? {
                let Ok(control) = sessions.GetSession(at)?.cast::<IAudioSessionControl2>() else { continue };
                let Ok(pid) = control.GetProcessId() else { continue };
                if pid == 0 {
                    continue;
                }
                // Looked at once per round, and only when there is a session that could be ours.
                let table = all.get_or_insert_with(processes);
                if !is_ours(pid, ours, table) {
                    continue;
                }
                let current = control.GetDisplayName().ok().map(|text| text.to_string().unwrap_or_default());
                if current.as_deref() == Some(NAME) {
                    continue;
                }
                let _ = control.SetDisplayName(PCWSTR(name.as_ptr()), std::ptr::null());
                let _ = control.SetIconPath(PCWSTR(icon.as_ptr()), std::ptr::null());
            }
        }
    }
    Ok(())
}

/// Keeps the webview's sound named after the app for as long as it runs.
pub fn start() {
    let Ok(exe) = std::env::current_exe() else { return };
    // The first icon of the program, which is the app's own.
    let icon = wide(&format!("{},0", exe.display()));
    std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        loop {
            if let Err(error) = rename(&icon) {
                log::debug!("Could not name the sound in the volume mixer: {error}");
            }
            std::thread::sleep(EVERY);
        }
    });
}
