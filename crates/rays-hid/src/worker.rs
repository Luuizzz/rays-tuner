use std::ffi::CString;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::Duration;

use hidapi::{HidApi, HidDevice, MAX_REPORT_DESCRIPTOR_SIZE};

use crate::device::{Error, Snapshot, Transport, read_snapshot};
use crate::protocol::{PRODUCT_ID, REPORT_ID, VENDOR_ID};
use crate::sim::SimDevice;

const POLL: Duration = Duration::from_millis(1500);
/// Intentos automáticos si la lectura falla justo al conectar.
const RETRIES: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// Vuelve a leer el dispositivo conectado.
    Refresh,
    /// Usa el dispositivo simulado en vez del USB.
    Simulate(bool),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Link {
    Searching,
    Reading,
    Ready { snapshot: Box<Snapshot>, simulated: bool },
    Failed(Error),
}

pub type Event = Link;

/// Hilo dueño del USB. La interfaz solo envía órdenes y recibe estados.
pub struct Worker {
    commands: Sender<Command>,
    events: Receiver<Event>,
}

impl Worker {
    /// `wake` se llama tras cada evento, para que la interfaz se redibuje.
    pub fn spawn(simulate: bool, wake: impl Fn() + Send + 'static) -> Self {
        let (commands, inbox) = channel();
        let (outbox, events) = channel();
        let emit = move |event| {
            let alive = outbox.send(event).is_ok();
            wake();
            alive
        };
        thread::Builder::new()
            .name("rays-usb".into())
            .spawn(move || run(simulate, &inbox, &emit))
            .expect("no se pudo crear el hilo USB");
        Self { commands, events }
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    pub fn poll(&self) -> impl Iterator<Item = Event> + '_ {
        self.events.try_iter()
    }
}

fn run(mut simulate: bool, inbox: &Receiver<Command>, emit: &dyn Fn(Event) -> bool) {
    let mut api = HidApi::new();
    let mut known: Option<CString> = None;
    let mut refresh = true;
    let mut searching = false;
    let mut failures = 0;
    loop {
        if simulate {
            if refresh && !(emit(Link::Reading) && emit(result(read_snapshot(&mut SimDevice::default()), true))) {
                return;
            }
        } else {
            match api.as_mut().map_err(|e| Error::Io(e.to_string())).and_then(|api| find(api, known.as_ref())) {
                Ok(Some(path)) => {
                    searching = false;
                    if known.as_ref() != Some(&path) {
                        failures = 0;
                    }
                    if refresh || known.as_ref() != Some(&path) || (1..RETRIES).contains(&failures) {
                        if !emit(Link::Reading) {
                            return;
                        }
                        let outcome = api.as_ref().map_err(|e| Error::Io(e.to_string())).and_then(|api| open(api, &path));
                        let event = result(outcome.and_then(|mut d| read_snapshot(&mut d)), false);
                        known = Some(path);
                        failures = if matches!(event, Link::Failed(_)) { failures.saturating_add(1) } else { 0 };
                        if !emit(event) {
                            return;
                        }
                    }
                }
                Ok(None) => {
                    known = None;
                    if !searching && !emit(Link::Searching) {
                        return;
                    }
                    searching = true;
                }
                Err(e) => {
                    known = None;
                    if refresh && !emit(Link::Failed(e)) {
                        return;
                    }
                }
            }
        }
        refresh = false;
        match inbox.recv_timeout(POLL) {
            Ok(Command::Refresh) => refresh = true,
            Ok(Command::Simulate(on)) => {
                simulate = on;
                known = None;
                searching = false;
                refresh = true;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn result(outcome: Result<Snapshot, Error>, simulated: bool) -> Link {
    match outcome {
        Ok(snapshot) => Link::Ready { snapshot: Box::new(snapshot), simulated },
        Err(e) => Link::Failed(e),
    }
}

/// Los Rays exponen varias interfaces HID. Sirve la que admite el informe 0x4B en ambos sentidos.
/// Si la ya conocida sigue presente no se abre nada, para no molestar mientras se usan.
fn find(api: &mut HidApi, known: Option<&CString>) -> Result<Option<CString>, Error> {
    api.reset_devices().and_then(|()| api.add_devices(VENDOR_ID, PRODUCT_ID)).map_err(io)?;
    if let Some(known) = known.filter(|k| api.device_list().any(|info| info.path() == k.as_c_str())) {
        return Ok(Some(known.clone()));
    }
    let mut fallback = None;
    for info in api.device_list() {
        let path = info.path().to_owned();
        let Ok(device) = api.open_path(&path) else { continue };
        let mut buf = vec![0; MAX_REPORT_DESCRIPTOR_SIZE];
        match device.get_report_descriptor(&mut buf) {
            Ok(n) if carries_report(&buf[..n], REPORT_ID) => return Ok(Some(path)),
            Ok(_) => {}
            Err(_) if info.interface_number() == 3 => fallback = Some(path),
            Err(_) => {}
        }
    }
    Ok(fallback)
}

/// Recorre un descriptor HID y comprueba si `id` tiene informe de entrada y de salida.
fn carries_report(descriptor: &[u8], id: u8) -> bool {
    let (mut at, mut current, mut input, mut output) = (0, 0, false, false);
    while let Some(&prefix) = descriptor.get(at) {
        if prefix == 0xFE {
            at += 3 + usize::from(descriptor.get(at + 1).copied().unwrap_or(0));
            continue;
        }
        let size = [0, 1, 2, 4][usize::from(prefix & 3)];
        match prefix & 0xFC {
            0x84 => current = descriptor.get(at + 1).copied().unwrap_or(0),
            0x80 => input |= current == id,
            0x90 => output |= current == id,
            _ => {}
        }
        at += 1 + size;
    }
    input && output
}

fn open(api: &HidApi, path: &CString) -> Result<UsbDevice, Error> {
    api.open_path(path).map(UsbDevice).map_err(io)
}

fn io(e: hidapi::HidError) -> Error {
    Error::Io(e.to_string())
}

struct UsbDevice(HidDevice);

impl Transport for UsbDevice {
    fn send(&mut self, frame: &[u8]) -> Result<(), Error> {
        self.0.write(frame).map(|_| ()).map_err(io)
    }

    fn receive(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize, Error> {
        self.0.read_timeout(buf, timeout.as_millis() as i32).map_err(io)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_interface_with_both_directions() {
        let both = [0x06, 0x00, 0xFF, 0x85, 0x4B, 0x75, 0x08, 0x81, 0x02, 0x09, 0x02, 0x91, 0x02];
        assert!(carries_report(&both, 0x4B));
        assert!(!carries_report(&both, 0x4C));
        assert!(!carries_report(&both[..9], 0x4B));
        assert!(!carries_report(&[0x85], 0x4B));
        assert!(!carries_report(&[0xFE], 0x4B));
    }

    #[test]
    fn the_simulated_device_reaches_the_interface() {
        let worker = Worker::spawn(true, || {});
        let ready = worker.events.iter().find(|e| *e != Link::Reading).unwrap();
        assert!(matches!(ready, Link::Ready { simulated: true, .. }));
    }
}
