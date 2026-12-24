//! Acceso a los Rays en solo lectura.
//!
//! Este crate no contiene ningún comando de escritura: `protocol::Read` es lo único
//! que se puede enviar, y todas sus tramas empiezan por la operación de lectura.

mod device;
mod protocol;
mod sim;
mod worker;

pub use device::{Error, Snapshot, Transport, read_snapshot};
pub use protocol::{PRODUCT_ID, RawBand, VENDOR_ID, firmware_at_least};
pub use sim::SimDevice;
pub use worker::{Command, Event, Link, Worker};
