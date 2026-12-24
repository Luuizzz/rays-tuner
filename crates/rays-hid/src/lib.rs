//! Comunicación con los Rays.
//!
//! Lo que se envía queda en RAM y se pierde al desconectar. Solo `Session::save` escribe en flash.
//! No hay ningún comando de firmware.

mod device;
mod journal;
mod protocol;
mod session;
mod sim;
mod worker;

pub use device::{Error, Snapshot, Transport, read_snapshot};
pub use protocol::{PRODUCT_ID, RawBand, VENDOR_ID, firmware_at_least};
pub use session::{Check, Session};
pub use sim::SimDevice;
pub use worker::{Command, Event, Link, Worker};
