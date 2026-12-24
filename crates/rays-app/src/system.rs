//! Lo que la app pregunta a Windows sobre las demás. Nunca abre sus procesos: solo lee la lista
//! pública del sistema, que no necesita permisos de administrador ni toca los juegos.

use std::collections::BTreeMap;

/// Nombres de ejecutable en minúsculas por identificador de proceso.
pub type Processes = BTreeMap<u32, String>;

/// Una app abierta con ventana.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct OpenApp {
    pub app: String,
    pub title: String,
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::Foundation::{CloseHandle, HWND, INVALID_HANDLE_VALUE, LPARAM};
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GWL_EXSTYLE, GetForegroundWindow, GetWindowLongW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
        WS_EX_TOOLWINDOW,
    };
    use windows_sys::core::BOOL;

    use super::Processes;

    fn text(wide: &[u16]) -> String {
        String::from_utf16_lossy(&wide[..wide.iter().position(|c| *c == 0).unwrap_or(wide.len())])
    }

    pub fn processes() -> Option<Processes> {
        let mut found = Processes::new();
        // SAFETY: la entrada declara su tamaño y el identificador se cierra una sola vez.
        unsafe {
            let list = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if list == INVALID_HANDLE_VALUE {
                return None;
            }
            let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..std::mem::zeroed() };
            let mut more = Process32FirstW(list, &mut entry);
            while more != 0 {
                found.insert(entry.th32ProcessID, text(&entry.szExeFile).to_lowercase());
                more = Process32NextW(list, &mut entry);
            }
            CloseHandle(list);
        }
        (!found.is_empty()).then_some(found)
    }

    fn owner(window: HWND) -> Option<u32> {
        let mut pid = 0;
        // SAFETY: con una ventana que ya no existe la función devuelve cero.
        unsafe { GetWindowThreadProcessId(window, &mut pid) };
        (pid != 0).then_some(pid)
    }

    pub fn focused() -> Option<u32> {
        // SAFETY: sin argumentos. Puede devolver nulo mientras cambia el foco.
        let window = unsafe { GetForegroundWindow() };
        (!window.is_null()).then(|| owner(window)).flatten()
    }

    unsafe extern "system" fn collect(window: HWND, out: LPARAM) -> BOOL {
        // SAFETY: `out` es el vector de `windows`, vivo durante toda la enumeración.
        unsafe {
            let out = &mut *(out as *mut Vec<(u32, String)>);
            let mut cloaked = 0_u32;
            DwmGetWindowAttribute(window, DWMWA_CLOAKED as u32, (&raw mut cloaked).cast(), 4);
            let tool = GetWindowLongW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0;
            if IsWindowVisible(window) != 0 && cloaked == 0 && !tool {
                let mut title = [0; 256];
                let length = GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32);
                if let (Some(pid), true) = (owner(window), length > 0) {
                    out.push((pid, text(&title)));
                }
            }
        }
        1
    }

    /// Ventanas visibles con título, como las de la barra de tareas.
    pub fn windows() -> Vec<(u32, String)> {
        let mut out: Vec<(u32, String)> = Vec::new();
        // SAFETY: `collect` solo usa el vector durante esta llamada.
        unsafe { EnumWindows(Some(collect), &raw mut out as LPARAM) };
        out
    }
}

/// En otros sistemas solo se detecta qué está abierto. Sirve para desarrollar.
#[cfg(not(windows))]
mod imp {
    use super::Processes;

    pub fn processes() -> Option<Processes> {
        let entries = std::fs::read_dir("/proc").ok()?.flatten();
        let named = entries.filter_map(|e| {
            let pid = e.file_name().to_str()?.parse().ok()?;
            let name = std::fs::read_to_string(e.path().join("comm")).ok()?;
            Some((pid, name.trim().to_lowercase()))
        });
        Some(named.collect())
    }

    pub fn focused() -> Option<u32> {
        None
    }

    pub fn windows() -> Vec<(u32, String)> {
        Vec::new()
    }
}

pub use imp::{focused, processes};

/// Apps con ventana, sin repetir y sin las del propio sistema.
pub fn open_apps(processes: &Processes) -> Vec<OpenApp> {
    const SYSTEM: [&str; 5] =
        ["explorer.exe", "applicationframehost.exe", "textinputhost.exe", "shellexperiencehost.exe", "searchhost.exe"];
    let mut found: BTreeMap<String, String> = BTreeMap::new();
    for (pid, title) in imp::windows() {
        if let Some(app) = processes.get(&pid).filter(|app| pid != std::process::id() && !SYSTEM.contains(&app.as_str())) {
            found.entry(app.clone()).or_insert(title);
        }
    }
    found.into_iter().map(|(app, title)| OpenApp { app, title }).collect()
}
