use std::ffi::CString;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use hidapi::{HidApi, HidDevice, MAX_REPORT_DESCRIPTOR_SIZE};
use rays_core::Profile;

use crate::device::{Error, Snapshot, Transport};
use crate::protocol::{PRODUCT_ID, REPORT_ID, VENDOR_ID};
use crate::session::{Check, Session};
use crate::sim::SimDevice;

const POLL: Duration = Duration::from_millis(1500);
/// Calma necesaria tras el último cambio antes de releer para verificar.
const QUIET: Duration = Duration::from_millis(300);
/// Intentos automáticos si la lectura falla justo al conectar.
const RETRIES: u8 = 3;

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Descarta la vista previa y vuelve a leer el dispositivo.
    Refresh,
    /// Relee por si otro programa cambió los auriculares. No interrumpe una vista previa.
    Sync,
    /// Usa el dispositivo simulado en vez del USB.
    Simulate(bool),
    /// Hace sonar un perfil sin guardarlo.
    Preview(Box<Profile>),
    /// Vuelve a lo guardado en flash.
    Restore,
    /// Guarda en flash lo que suena.
    Save,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Link {
    Searching,
    Reading,
    Ready { snapshot: Box<Snapshot>, simulated: bool },
    Failed(Error),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Link(Link),
    /// La vista previa está sonando y se releyó.
    Previewing(Check),
    /// Otro programa cambió los auriculares.
    Changed(Box<Snapshot>),
    /// Se guardó en flash y se releyó.
    Saved(Box<Snapshot>),
    /// Falló una escritura. Se intentó volver a lo guardado.
    WriteFailed(Error),
}

/// Hilo dueño del USB. La interfaz solo envía órdenes y recibe estados.
/// Al soltarlo se descarta la vista previa, para que lo que suene sea siempre lo guardado.
pub struct Worker {
    commands: Option<Sender<Command>>,
    events: Receiver<Event>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    /// `wake` se llama tras cada evento, para que la interfaz se redibuje.
    pub fn spawn(simulate: bool, wake: impl Fn() + Send + 'static) -> Self {
        let (commands, inbox) = channel();
        let (outbox, events) = channel();
        let emit = move |event| {
            let _ = outbox.send(event);
            wake();
        };
        let work = move || Usb { emit: &emit, simulate, session: None, known: None, searching: false, failures: 0 }.run(&inbox);
        let thread = thread::Builder::new().name("rays-usb".into()).spawn(work).expect("no se pudo crear el hilo USB");
        Self { commands: Some(commands), events, thread: Some(thread) }
    }

    pub fn send(&self, command: Command) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(command);
        }
    }

    pub fn poll(&self) -> impl Iterator<Item = Event> + '_ {
        self.events.try_iter()
    }
}

impl Worker {
    /// Descarta la vista previa, cierra el dispositivo y espera al hilo.
    pub fn stop(&mut self) {
        self.commands = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Usb<'a> {
    emit: &'a dyn Fn(Event),
    simulate: bool,
    session: Option<Session<Box<dyn Transport>>>,
    known: Option<CString>,
    searching: bool,
    failures: u8,
}

impl Usb<'_> {
    fn run(mut self, inbox: &Receiver<Command>) {
        let mut api = HidApi::new();
        let mut next_look = Instant::now();
        let mut verify_at: Option<Instant> = None;
        let mut queued: Option<Command> = None;
        loop {
            if Instant::now() >= next_look {
                self.look(&mut api);
                next_look = Instant::now() + POLL;
            }
            if self.session.is_none() {
                verify_at = None;
            }
            let wake = verify_at.map_or(next_look, |at| at.min(next_look));
            let command = match queued.take() {
                Some(command) => Ok(command),
                None => inbox.recv_timeout(wake.saturating_duration_since(Instant::now())),
            };
            match command {
                Ok(Command::Preview(mut profile)) => {
                    // Al arrastrar llegan muchas: solo importa la última.
                    queued = loop {
                        match inbox.try_recv() {
                            Ok(Command::Preview(newer)) => profile = newer,
                            Ok(other) => break Some(other),
                            Err(_) => break None,
                        }
                    };
                    if self.write(|s| s.preview(&profile)).is_some() {
                        verify_at = Some(Instant::now() + QUIET);
                    }
                }
                Ok(Command::Restore) => {
                    verify_at = None;
                    self.write(Session::restore);
                }
                Ok(Command::Save) => {
                    verify_at = None;
                    if self.write(Session::save).is_some()
                        && let Some(session) = &self.session
                    {
                        (self.emit)(Event::Saved(Box::new(session.saved().clone())));
                    }
                }
                Ok(Command::Sync) => {
                    if self.write(Session::sync) == Some(true)
                        && let Some(session) = &self.session
                    {
                        (self.emit)(Event::Changed(Box::new(session.saved().clone())));
                    }
                }
                Ok(command @ (Command::Refresh | Command::Simulate(_))) => {
                    self.write(Session::restore);
                    if let Command::Simulate(on) = command {
                        self.simulate = on;
                    }
                    (self.session, self.known, self.searching, self.failures) = (None, None, false, 0);
                    next_look = Instant::now();
                }
                Err(RecvTimeoutError::Timeout) => {
                    if verify_at.is_some_and(|at| Instant::now() >= at) {
                        verify_at = None;
                        if let Some(check) = self.write(Session::verify) {
                            (self.emit)(Event::Previewing(check));
                        }
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    if let Some(session) = &mut self.session {
                        let _ = session.restore();
                    }
                    return;
                }
            }
        }
    }

    /// Ejecuta una escritura. Si falla, avisa e intenta dejar los auriculares como estaban.
    fn write<R>(&mut self, work: impl FnOnce(&mut Session<Box<dyn Transport>>) -> Result<R, Error>) -> Option<R> {
        let session = self.session.as_mut()?;
        let error = match work(session) {
            Ok(done) => return Some(done),
            Err(error) => error,
        };
        if session.restore().is_err() {
            self.session = None;
            self.known = None;
        }
        (self.emit)(Event::WriteFailed(error));
        None
    }

    /// Busca los auriculares y abre la sesión si acaban de aparecer.
    fn look(&mut self, api: &mut Result<HidApi, hidapi::HidError>) {
        if self.simulate {
            if self.session.is_none() {
                self.start(Ok(Box::new(SimDevice::default())));
            }
            return;
        }
        match api.as_mut().map_err(|e| Error::Io(e.to_string())).and_then(|api| find(api, self.known.as_ref())) {
            Ok(Some(path)) => {
                self.searching = false;
                if self.known.as_ref() != Some(&path) {
                    self.failures = 0;
                    self.session = None;
                }
                if self.session.is_none() && self.failures < RETRIES {
                    let io = api.as_ref().map_err(|e| Error::Io(e.to_string())).and_then(|api| open(api, &path));
                    self.known = Some(path);
                    self.start(io.map(|io| Box::new(io) as Box<dyn Transport>));
                }
            }
            Ok(None) => {
                (self.session, self.known) = (None, None);
                if !self.searching {
                    (self.emit)(Event::Link(Link::Searching));
                }
                self.searching = true;
            }
            Err(e) => {
                if self.failures < RETRIES {
                    self.failures += 1;
                    (self.emit)(Event::Link(Link::Failed(e)));
                }
            }
        }
    }

    fn start(&mut self, io: Result<Box<dyn Transport>, Error>) {
        (self.emit)(Event::Link(Link::Reading));
        let link = match io.and_then(Session::open) {
            Ok(session) => {
                let snapshot = Box::new(session.saved().clone());
                self.session = Some(session);
                self.failures = 0;
                Link::Ready { snapshot, simulated: self.simulate }
            }
            Err(e) => {
                self.failures += 1;
                Link::Failed(e)
            }
        };
        (self.emit)(Event::Link(link));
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

    fn next(worker: &Worker) -> Event {
        let limit = Duration::from_secs(5);
        loop {
            let event = worker.events.recv_timeout(limit).expect("evento");
            if event != Event::Link(Link::Reading) {
                return event;
            }
        }
    }

    #[test]
    fn preview_and_save_through_the_worker() {
        let worker = Worker::spawn(true, || {});
        assert!(matches!(next(&worker), Event::Link(Link::Ready { simulated: true, .. })));
        let mut profile = Profile::flat("x");
        for gain in 1..=6 {
            profile.bands[1].gain = gain as f32;
            worker.send(Command::Preview(Box::new(profile.clone())));
        }
        assert_eq!(next(&worker), Event::Previewing(Check::default()));
        worker.send(Command::Save);
        let Event::Saved(snapshot) = next(&worker) else { panic!("no guardó") };
        assert_eq!(snapshot.profile().bands[1].gain, 6.0);
    }

    #[test]
    fn a_rejected_profile_is_reported() {
        let worker = Worker::spawn(true, || {});
        next(&worker);
        let mut profile = Profile::flat("x");
        profile.bands[7] = rays_core::Band::peaking(20_000.0, 12.0, 0.3);
        worker.send(Command::Preview(Box::new(profile)));
        assert_eq!(next(&worker), Event::WriteFailed(Error::Rejected(7)));
    }
}
