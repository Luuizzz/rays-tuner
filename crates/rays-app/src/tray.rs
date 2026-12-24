//! Icono junto al reloj y una sola copia de la app abierta.

/// Lo que se pide desde el icono.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    Open,
    /// Encender o pausar los perfiles automáticos.
    Auto(bool),
    Quit,
}

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Instance {
    First,
    /// Ya había una abierta y se le pidió que se muestre.
    Shown,
    /// Ya había una abierta, pero no contesta.
    Stuck,
}

#[cfg(windows)]
mod imp {
    use std::cell::RefCell;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::Shell::{
        NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_NONE, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIN_BALLOONUSERCLICK,
        NOTIFYICONDATAW, Shell_NotifyIconW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
        DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowThreadProcessId, HICON, IMAGE_ICON,
        KillTimer, LR_SHARED, LoadImageW, MF_CHECKED, MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage,
        RegisterClassW, RegisterWindowMessageW, SM_CXSMICON, SM_CYSMICON, SetForegroundWindow, SetMenuDefaultItem, SetTimer,
        TPM_BOTTOMALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, WM_APP, WM_CLOSE, WM_DESTROY,
        WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_TOOLWINDOW,
    };
    use windows_sys::core::{PCWSTR, w};

    use super::{Ask, Instance};
    use crate::lang::t;

    const CLASS: PCWSTR = w!("RaysTunerTray");
    const FROM_ICON: u32 = WM_APP + 1;
    const UPDATE: u32 = WM_APP + 2;
    const NOTIFY: u32 = WM_APP + 3;
    const SHOW: u32 = WM_APP + 4;
    const RETRY: usize = 1;
    const OPEN: usize = 1;
    const AUTO: usize = 2;
    const QUIT: usize = 3;

    #[derive(Default)]
    struct Face {
        tip: String,
        auto: bool,
        icon: u16,
        note: (String, String),
    }

    struct Shared {
        face: Mutex<Face>,
        window: AtomicIsize,
        /// El icono está puesto. Sin él no se debe esconder la ventana.
        shown: AtomicBool,
    }

    struct Local {
        shared: Arc<Shared>,
        asks: Sender<Ask>,
        wake: Box<dyn Fn()>,
        /// Mensaje con el que Windows avisa de que la barra de tareas se reinició.
        restarted: u32,
    }

    thread_local! {
        static LOCAL: RefCell<Option<Local>> = const { RefCell::new(None) };
    }

    fn local<R>(use_it: impl FnOnce(&Local) -> R) -> Option<R> {
        LOCAL.with(|l| l.borrow().as_ref().map(use_it))
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    /// Copia un texto en un campo de tamaño fijo, siempre con su cero final.
    fn fill(field: &mut [u16], text: &str) {
        let room = field.len() - 1;
        for (slot, unit) in field[..room].iter_mut().zip(text.encode_utf16()) {
            *slot = unit;
        }
    }

    fn icon_data(window: HWND, flags: u32) -> NOTIFYICONDATAW {
        // SAFETY: la estructura solo tiene números, punteros opcionales y textos vacíos.
        let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        (data.hWnd, data.uID, data.uFlags) = (window, 1, flags);
        data
    }

    fn small_icon(id: u16) -> HICON {
        // SAFETY: los iconos del propio ejecutable son compartidos, no hay que liberarlos.
        unsafe {
            let (cx, cy) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
            LoadImageW(GetModuleHandleW(null()), usize::from(id) as PCWSTR, IMAGE_ICON, cx, cy, LR_SHARED)
        }
    }

    fn put_icon(window: HWND) {
        let mut data = icon_data(window, NIF_ICON | NIF_MESSAGE | NIF_TIP);
        data.uCallbackMessage = FROM_ICON;
        local(|l| {
            let face = l.shared.face.lock().unwrap_or_else(PoisonError::into_inner);
            fill(&mut data.szTip, &face.tip);
            data.hIcon = small_icon(face.icon);
            // SAFETY: los datos están completos y Windows los copia.
            let added = unsafe { Shell_NotifyIconW(NIM_ADD, &data) != 0 };
            l.shared.shown.store(added, Ordering::Relaxed);
            // Al iniciar con Windows la barra de tareas puede no estar lista.
            // SAFETY: temporizador de la ventana de este hilo.
            unsafe { if added { KillTimer(window, RETRY) } else { SetTimer(window, RETRY, 2000, None) as i32 } };
        });
    }

    fn update(window: HWND, note: bool) {
        let mut data = icon_data(window, if note { NIF_TIP | NIF_INFO } else { NIF_TIP | NIF_ICON });
        local(|l| {
            let face = l.shared.face.lock().unwrap_or_else(PoisonError::into_inner);
            fill(&mut data.szTip, &face.tip);
            data.hIcon = small_icon(face.icon);
            if note {
                fill(&mut data.szInfoTitle, &face.note.0);
                fill(&mut data.szInfo, &face.note.1);
                data.dwInfoFlags = NIIF_NONE;
            }
        });
        // SAFETY: los datos están completos y Windows los copia.
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }

    fn ask(what: Ask) {
        local(|l| {
            let _ = l.asks.send(what);
            (l.wake)();
        });
    }

    /// El menú procesa mensajes mientras está abierto, así que aquí no se retiene `LOCAL`.
    fn menu(window: HWND) {
        let auto = local(|l| l.shared.face.lock().unwrap_or_else(PoisonError::into_inner).auto).unwrap_or(false);
        // SAFETY: el menú se crea y se destruye aquí. Los textos viven durante la llamada.
        let chosen = unsafe {
            let menu = CreatePopupMenu();
            AppendMenuW(menu, MF_STRING, OPEN, wide(t!("Abrir Rays Tuner")).as_ptr());
            AppendMenuW(menu, MF_STRING | if auto { MF_CHECKED } else { 0 }, AUTO, wide(t!("Perfiles automáticos")).as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            AppendMenuW(menu, MF_STRING, QUIT, wide(t!("Salir")).as_ptr());
            SetMenuDefaultItem(menu, OPEN as u32, 0);
            let mut at = POINT { x: 0, y: 0 };
            GetCursorPos(&mut at);
            // Sin esto el menú no se cierra al pulsar fuera.
            SetForegroundWindow(window);
            let flags = TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_RETURNCMD | TPM_NONOTIFY;
            let chosen = TrackPopupMenu(menu, flags, at.x, at.y, 0, window, null());
            PostMessageW(window, WM_NULL, 0, 0);
            DestroyMenu(menu);
            chosen as usize
        };
        match chosen {
            OPEN => ask(Ask::Open),
            AUTO => ask(Ask::Auto(!auto)),
            QUIT => ask(Ask::Quit),
            _ => {}
        }
    }

    unsafe extern "system" fn handle(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        match message {
            FROM_ICON => match l as u32 {
                WM_LBUTTONUP | NIN_BALLOONUSERCLICK => ask(Ask::Open),
                WM_RBUTTONUP => menu(window),
                _ => {}
            },
            SHOW => ask(Ask::Open),
            WM_TIMER => put_icon(window),
            UPDATE => update(window, false),
            NOTIFY => update(window, true),
            // SAFETY: la ventana es de este hilo.
            WM_CLOSE => unsafe {
                Shell_NotifyIconW(NIM_DELETE, &icon_data(window, 0));
                DestroyWindow(window);
            },
            // SAFETY: termina el bucle de este hilo.
            WM_DESTROY => unsafe { PostQuitMessage(0) },
            _ if local(|l| l.restarted) == Some(message) => put_icon(window),
            // SAFETY: se reenvían los argumentos tal como llegaron.
            _ => return unsafe { DefWindowProcW(window, message, w, l) },
        }
        0
    }

    pub struct Tray {
        shared: Arc<Shared>,
        asks: Receiver<Ask>,
        thread: Option<JoinHandle<()>>,
    }

    impl Tray {
        /// El icono vive en su propio hilo, para que su menú no detenga la interfaz.
        pub fn spawn(icon: u16, wake: impl Fn() + Send + 'static) -> Self {
            let shared = Arc::new(Shared {
                face: Mutex::new(Face { icon, ..Face::default() }),
                window: AtomicIsize::new(0),
                shown: AtomicBool::new(false),
            });
            let (sender, asks) = channel();
            let theirs = shared.clone();
            let (ready, wait) = channel();
            let thread = thread::Builder::new().name("rays-tray".into()).spawn(move || {
                run(theirs, sender, Box::new(wake), &ready);
            });
            let _ = wait.recv_timeout(Duration::from_secs(2));
            Self { shared, asks, thread: thread.ok() }
        }

        fn post(&self, message: u32) {
            let window = self.shared.window.load(Ordering::Acquire);
            if window != 0 {
                // SAFETY: si la ventana ya no existe la función solo devuelve un error.
                unsafe { PostMessageW(window as HWND, message, 0, 0) };
            }
        }

        pub fn is_shown(&self) -> bool {
            self.shared.shown.load(Ordering::Relaxed)
        }

        pub fn poll(&self) -> Option<Ask> {
            self.asks.try_recv().ok()
        }

        pub fn update(&self, tip: &str, auto: bool, icon: u16) {
            let mut face = self.shared.face.lock().unwrap_or_else(PoisonError::into_inner);
            if face.tip != tip || face.auto != auto || face.icon != icon {
                (face.tip, face.auto, face.icon) = (tip.to_owned(), auto, icon);
                drop(face);
                self.post(UPDATE);
            }
        }

        pub fn notify(&self, title: &str, text: &str) {
            self.shared.face.lock().unwrap_or_else(PoisonError::into_inner).note = (title.to_owned(), text.to_owned());
            self.post(NOTIFY);
        }
    }

    impl Drop for Tray {
        fn drop(&mut self) {
            self.post(WM_CLOSE);
            if let Some(thread) = self.thread.take().filter(|_| self.shared.window.load(Ordering::Acquire) != 0) {
                let _ = thread.join();
            }
        }
    }

    fn run(shared: Arc<Shared>, asks: Sender<Ask>, wake: Box<dyn Fn()>, ready: &Sender<()>) {
        // SAFETY: ventana oculta de este hilo. No es solo de mensajes porque esas no reciben el aviso
        // de que la barra de tareas se reinició.
        unsafe {
            let restarted = RegisterWindowMessageW(w!("TaskbarCreated"));
            LOCAL.with(|l| *l.borrow_mut() = Some(Local { shared: shared.clone(), asks, wake, restarted }));
            let module = GetModuleHandleW(null());
            let class = WNDCLASSW { lpfnWndProc: Some(handle), hInstance: module, lpszClassName: CLASS, ..std::mem::zeroed() };
            RegisterClassW(&class);
            let title = wide("Rays Tuner (bandeja)");
            let window =
                CreateWindowExW(WS_EX_TOOLWINDOW, CLASS, title.as_ptr(), 0, 0, 0, 0, 0, null_mut(), null_mut(), module, null());
            if window.is_null() {
                return;
            }
            put_icon(window);
            shared.window.store(window as isize, Ordering::Release);
            let _ = ready.send(());
            let mut message: MSG = std::mem::zeroed();
            while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                DispatchMessageW(&message);
            }
        }
    }

    /// Si ya hay otra copia abierta le pide que se muestre.
    pub fn instance() -> Instance {
        for _ in 0..30 {
            // SAFETY: el identificador se conserva hasta que termina el proceso, a propósito.
            unsafe {
                let mutex = CreateMutexW(null(), 0, w!("Local\\RaysTuner"));
                if mutex.is_null() || GetLastError() != ERROR_ALREADY_EXISTS {
                    return Instance::First;
                }
                windows_sys::Win32::Foundation::CloseHandle(mutex);
                let window = FindWindowW(CLASS, null());
                if !window.is_null() {
                    let mut pid = 0;
                    GetWindowThreadProcessId(window, &mut pid);
                    AllowSetForegroundWindow(pid);
                    if PostMessageW(window, SHOW, 0, 0) != 0 {
                        return Instance::Shown;
                    }
                }
            }
            // La otra copia puede estar abriéndose o cerrándose.
            thread::sleep(Duration::from_millis(100));
        }
        Instance::Stuck
    }
}

/// En otros sistemas no hay icono: cerrar la ventana cierra la app.
#[cfg(not(windows))]
mod imp {
    use super::{Ask, Instance};

    pub struct Tray;

    impl Tray {
        pub fn spawn(_: u16, _: impl Fn() + Send + 'static) -> Self {
            Self
        }

        pub fn is_shown(&self) -> bool {
            false
        }

        pub fn poll(&self) -> Option<Ask> {
            None
        }

        pub fn update(&self, _: &str, _: bool, _: u16) {}

        pub fn notify(&self, _: &str, _: &str) {}
    }

    pub fn instance() -> Instance {
        Instance::First
    }
}

pub use imp::{Tray, instance};
