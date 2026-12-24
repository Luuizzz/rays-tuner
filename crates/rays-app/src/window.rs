use eframe::egui::{
    Color32, CursorIcon, Id, PointerButton, Rect, ResizeDirection, Role, Sense, Ui, ViewportCommand, WidgetInfo, pos2, vec2,
};

use crate::lang::t;
use crate::theme::{Style, icon, white};
use crate::widgets::paint_icon_button;

pub const TITLEBAR: f32 = 44.0;
const EDGE: f32 = 5.0;

/// Zona de arrastre y botones de la ventana, en sustitución de la barra de Windows.
pub fn titlebar(ui: &Ui) {
    let area = ui.max_rect();
    let bar = Rect::from_min_size(area.min, vec2(area.width(), TITLEBAR));
    let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
    let drag = ui.interact(bar, Id::unique("titlebar"), Sense::click_and_drag());
    if drag.double_clicked() {
        ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!maximized));
    } else if drag.drag_started_by(PointerButton::Primary) && !on_edge(ui, maximized) {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
    let buttons = [
        (icon::CLOSE, t!("Cerrar"), ViewportCommand::Close),
        (icon::MAXIMIZE, t!("Maximizar"), ViewportCommand::Maximized(!maximized)),
        (icon::MINIMIZE, t!("Minimizar"), ViewportCommand::Minimized(true)),
    ];
    for (n, (glyph, label, command)) in buttons.into_iter().enumerate() {
        let right = area.right() - 8.0 - n as f32 * 36.0;
        let rect = Rect::from_min_max(pos2(right - 32.0, area.top() + 8.0), pos2(right, area.top() + 38.0));
        let response = ui.interact(rect, Id::unique(label), Sense::click());
        let fill = if n == 0 { Color32::from_rgb(214, 60, 64) } else { white(0.10) };
        paint_icon_button(ui, rect, &response, glyph, true, fill);
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
        if response.clicked() {
            ui.ctx().send_viewport_cmd(command);
        }
    }
}

fn direction(ui: &Ui, maximized: bool) -> Option<ResizeDirection> {
    let p = ui.input(|i| i.pointer.latest_pos()).filter(|_| !maximized)?;
    let r = ui.ctx().viewport_rect();
    if !r.contains(p) {
        return None;
    }
    let (w, e) = (p.x < r.left() + EDGE, p.x > r.right() - EDGE);
    let (n, s) = (p.y < r.top() + EDGE, p.y > r.bottom() - EDGE);
    Some(match (n, s, w, e) {
        (true, _, true, _) => ResizeDirection::NorthWest,
        (true, _, _, true) => ResizeDirection::NorthEast,
        (_, true, true, _) => ResizeDirection::SouthWest,
        (_, true, _, true) => ResizeDirection::SouthEast,
        (true, ..) => ResizeDirection::North,
        (_, true, ..) => ResizeDirection::South,
        (_, _, true, _) => ResizeDirection::West,
        (_, _, _, true) => ResizeDirection::East,
        _ => return None,
    })
}

fn on_edge(ui: &Ui, maximized: bool) -> bool {
    direction(ui, maximized).is_some()
}

/// Redimensiona desde los bordes. Se llama al final para que su cursor tenga prioridad.
pub fn resize_edges(ui: &Ui) {
    let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
    let Some(direction) = direction(ui, maximized) else { return };
    let cursor = match direction {
        ResizeDirection::North | ResizeDirection::South => CursorIcon::ResizeVertical,
        ResizeDirection::East | ResizeDirection::West => CursorIcon::ResizeHorizontal,
        ResizeDirection::NorthWest | ResizeDirection::SouthEast => CursorIcon::ResizeNwSe,
        ResizeDirection::NorthEast | ResizeDirection::SouthWest => CursorIcon::ResizeNeSw,
    };
    let (down, pressed) = ui.input(|i| (i.pointer.any_down(), i.pointer.primary_pressed()));
    if pressed {
        ui.ctx().send_viewport_cmd(ViewportCommand::BeginResize(direction));
    }
    if !down || pressed {
        ui.ctx().set_cursor_icon(cursor);
    }
}

/// Oculta la ventana sin esconderla para el sistema, para que no parpadee al arrancar en la bandeja.
#[cfg(windows)]
pub fn cloak(window: &impl raw_window_handle::HasWindowHandle, on: bool) {
    use raw_window_handle::RawWindowHandle;
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute};

    let Ok(RawWindowHandle::Win32(handle)) = window.window_handle().map(|h| h.as_raw()) else { return };
    let value = i32::from(on);
    // SAFETY: el atributo es un BOOL de cuatro bytes.
    unsafe { DwmSetWindowAttribute(handle.hwnd.get() as _, DWMWA_CLOAK as _, (&raw const value).cast(), 4) };
}

#[cfg(not(windows))]
pub fn cloak<W>(_: &W, _: bool) {}

/// Esquinas redondeadas y sombra de Windows 11 en una ventana sin marco.
#[cfg(windows)]
pub fn round_corners(cc: &eframe::CreationContext<'_>) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute};

    let Ok(RawWindowHandle::Win32(handle)) = cc.window_handle().map(|h| h.as_raw()) else { return };
    let preference = DWMWCP_ROUND;
    // En Windows 10 el atributo no existe: la llamada devuelve error y no cambia nada.
    unsafe {
        DwmSetWindowAttribute(
            handle.hwnd.get() as _,
            DWMWA_WINDOW_CORNER_PREFERENCE as _,
            (&raw const preference).cast(),
            size_of_val(&preference) as u32,
        );
    }
}

#[cfg(not(windows))]
pub fn round_corners(_: &eframe::CreationContext<'_>) {}

/// Cambia el icono de la ventana y de la barra de tareas por el del estilo.
#[cfg(windows)]
pub fn set_icon(window: &impl raw_window_handle::HasWindowHandle, style: Style) {
    use std::sync::Mutex;

    use raw_window_handle::RawWindowHandle;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, ICON_BIG, ICON_SMALL, IMAGE_ICON, LoadImageW, SM_CXICON, SM_CXSMICON, SendMessageW, WM_SETICON,
    };

    /// Iconos ya cargados, grande y pequeño. La ventana los usa hasta que se cierra la app.
    static LOADED: Mutex<[[isize; 2]; 3]> = Mutex::new([[0; 2]; 3]);

    let Ok(RawWindowHandle::Win32(handle)) = window.window_handle().map(|h| h.as_raw()) else { return };
    let id = style.icon();
    let mut loaded = LOADED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let icons = &mut loaded[usize::from(id) - 1];
    for (icon, (kind, metric)) in icons.iter_mut().zip([(ICON_BIG, SM_CXICON), (ICON_SMALL, SM_CXSMICON)]) {
        // SAFETY: el icono es un recurso del propio ejecutable y sigue cargado mientras vive la ventana.
        unsafe {
            if *icon == 0 {
                let size = GetSystemMetrics(metric);
                *icon = LoadImageW(GetModuleHandleW(std::ptr::null()), usize::from(id) as _, IMAGE_ICON, size, size, 0) as isize;
            }
            if *icon != 0 {
                SendMessageW(handle.hwnd.get() as _, WM_SETICON, kind as usize, *icon);
            }
        }
    }
}

#[cfg(not(windows))]
pub fn set_icon<W>(_: &W, _: Style) {}
