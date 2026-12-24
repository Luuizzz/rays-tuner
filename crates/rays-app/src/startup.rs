//! Inicio con Windows, mediante la entrada del usuario en el registro. No necesita administrador.

/// Con este argumento la app empieza escondida en la bandeja.
pub const HIDDEN: &str = "--oculto";

#[cfg(windows)]
mod imp {
    use std::path::PathBuf;
    use std::ptr::null_mut;
    use std::{env, io};

    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
    };
    use windows_sys::core::{PCWSTR, w};

    const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    /// Aquí anota Windows lo que se desactiva desde el Administrador de tareas.
    const APPROVED: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run");
    const NAME: PCWSTR = w!("RaysTuner");

    fn check(code: WIN32_ERROR) -> io::Result<()> {
        if code == ERROR_SUCCESS { Ok(()) } else { Err(io::Error::from_raw_os_error(code as i32)) }
    }

    fn command() -> Option<String> {
        let mut text = [0_u16; 1024];
        let mut size = size_of_val(&text) as u32;
        // SAFETY: `size` es el tamaño real del destino. La función garantiza el cero final.
        let code =
            unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, NAME, RRF_RT_REG_SZ, null_mut(), text.as_mut_ptr().cast(), &mut size) };
        let end = text.iter().position(|c| *c == 0)?;
        (code == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&text[..end]))
    }

    fn blocked() -> bool {
        let mut data = [0_u8; 32];
        let mut size = data.len() as u32;
        // SAFETY: `size` es el tamaño real del destino.
        let code = unsafe {
            RegGetValueW(HKEY_CURRENT_USER, APPROVED, NAME, RRF_RT_REG_BINARY, null_mut(), data.as_mut_ptr().cast(), &mut size)
        };
        // Un primer byte impar significa desactivado.
        code == ERROR_SUCCESS && data[0] & 1 == 1
    }

    pub fn is_on() -> bool {
        command().is_some() && !blocked()
    }

    fn remove(key: PCWSTR) -> io::Result<()> {
        // SAFETY: las cadenas son constantes con cero final.
        match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key, NAME) } {
            ERROR_FILE_NOT_FOUND => Ok(()),
            code => check(code),
        }
    }

    pub fn set(on: bool) -> io::Result<()> {
        if !on {
            return remove(RUN);
        }
        let line = format!("\"{}\" {}", env::current_exe()?.display(), super::HIDDEN);
        let wide: Vec<u16> = line.encode_utf16().chain([0]).collect();
        // SAFETY: el tamaño, en bytes, incluye el cero final.
        check(unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, RUN, NAME, REG_SZ, wide.as_ptr().cast(), (wide.len() * 2) as u32) })?;
        remove(APPROVED)
    }

    /// Si el `.exe` se movió, la entrada pasa a apuntar al que se acaba de abrir.
    pub fn repair() {
        let gone = |line: String| line.split('"').nth(1).is_some_and(|path| !PathBuf::from(path).exists());
        if is_on() && command().is_some_and(gone) {
            let _ = set(true);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn is_on() -> bool {
        false
    }

    pub fn set(_: bool) -> std::io::Result<()> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    pub fn repair() {}
}

pub use imp::{is_on, repair, set};
