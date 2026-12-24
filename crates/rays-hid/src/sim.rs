use std::collections::VecDeque;
use std::time::Duration;

use rays_core::{BAND_COUNT, Band, log_frequencies};

use crate::device::{Error, Transport};
use crate::protocol::{CUSTOM_PRESET, REPORT_ID, REPORT_LEN, RawBand, encode_gain};

/// Unos Rays simulados que hablan el mismo protocolo, byte a byte, con RAM y flash separadas.
pub struct SimDevice {
    /// Pierde una de cada N respuestas (0 = ninguna).
    pub drop_every: usize,
    /// Mezcla informes ajenos entre las respuestas.
    pub noise: bool,
    /// Ignora la escritura de esta banda.
    pub(crate) stuck_band: Option<usize>,
    /// Redondeos que podría hacer un firmware real.
    pub(crate) pre_gain_step: i16,
    pub(crate) coefficient_mask: u8,
    /// Falla una vez, tras este número de escrituras.
    pub(crate) fail_after: Option<usize>,
    pub(crate) ram: State,
    pub(crate) flash: State,
    /// Pre-gain y mayor pico de la curva tras cada escritura, para detectar subidas de volumen.
    pub(crate) loudest: f64,
    pub(crate) flash_writes: usize,
    pub(crate) asked: usize,
    pub(crate) replies: VecDeque<[u8; REPORT_LEN]>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct State {
    pub preset: u8,
    pub bands: [RawBand; BAND_COUNT],
    pub pre_gain: i16,
}

impl Default for SimDevice {
    fn default() -> Self {
        let bands = [
            Band::peaking(38.0, 3.5, 0.2),
            Band::peaking(120.0, -1.5, 0.9),
            Band::peaking(260.0, -2.0, 1.1),
            Band::peaking(700.0, 0.8, 1.2),
            Band::peaking(1800.0, 1.5, 1.4),
            Band::peaking(3200.0, -2.4, 2.0),
            Band::peaking(5600.0, 2.0, 2.4),
            Band::peaking(11_000.0, 1.8, 1.0),
        ];
        let bands = std::array::from_fn(|i| RawBand::encode(i, &bands[i]).expect("banda válida"));
        let state = State { preset: CUSTOM_PRESET, bands, pre_gain: encode_gain(-4.0) };
        Self {
            drop_every: 0,
            noise: false,
            stuck_band: None,
            pre_gain_step: 1,
            coefficient_mask: 0xFF,
            fail_after: None,
            ram: state.clone(),
            flash: state,
            loudest: f64::MIN,
            flash_writes: 0,
            asked: 0,
            replies: VecDeque::new(),
        }
    }
}

impl SimDevice {
    /// Al desconectar, la RAM vuelve a lo guardado en flash.
    #[cfg(test)]
    pub(crate) fn replug(&mut self) {
        self.ram = self.flash.clone();
    }

    fn push(&mut self, command: u8, payload: &[u8]) {
        let mut report = [0; REPORT_LEN];
        report[..4].copy_from_slice(&[REPORT_ID, 0x80, command, payload.len() as u8]);
        report[4..4 + payload.len()].copy_from_slice(payload);
        self.replies.push_back(report);
    }

    fn write(&mut self, command: u8, payload: &[u8]) {
        match command {
            0x01 => {
                self.flash_writes += 1;
                (self.flash.preset, self.flash.bands) = (self.ram.preset, self.ram.bands);
            }
            0x04 => {
                self.flash_writes += 1;
                self.flash.pre_gain = self.ram.pre_gain;
            }
            0x09 => {
                let index = usize::from(payload[1]);
                if self.stuck_band != Some(index) {
                    let band = &mut self.ram.bands[index].0;
                    band.copy_from_slice(payload);
                    band[4..24].iter_mut().step_by(4).for_each(|low| *low &= self.coefficient_mask);
                }
            }
            0x0F => self.ram.preset = payload[0],
            0x23 => self.ram.pre_gain = i16::from_le_bytes([payload[0], payload[1]]) / self.pre_gain_step * self.pre_gain_step,
            _ => {}
        }
        let filters = self.ram.bands.map(|b| b.biquad());
        let peak = log_frequencies(128).map(|f| filters.iter().map(|b| b.gain_db(f)).sum()).fold(0.0, f64::max);
        self.loudest = self.loudest.max(peak + f64::from(self.ram.pre_gain) / 256.0);
    }
}

impl Transport for SimDevice {
    fn send(&mut self, frame: &[u8]) -> Result<(), Error> {
        let (command, payload) = (frame[2], &frame[4..4 + usize::from(frame[3])]);
        if frame[1] == 0x01 {
            if let Some(left) = self.fail_after {
                self.fail_after = left.checked_sub(1);
                if left == 0 {
                    return Err(Error::Io("corte simulado".into()));
                }
            }
            self.write(command, payload);
            return Ok(());
        }
        self.asked += 1;
        if self.drop_every > 0 && self.asked.is_multiple_of(self.drop_every) {
            return Ok(());
        }
        if self.noise {
            self.push(0x7F, &[1, 2, 3]);
        }
        let reply = match command {
            0x03 => vec![0, 0],
            0x09 => self.ram.bands[usize::from(payload[1])].0.to_vec(),
            0x0C => b"0.6\0".to_vec(),
            0x0F => vec![self.ram.preset],
            0x23 => self.ram.pre_gain.to_le_bytes().to_vec(),
            _ => return Ok(()),
        };
        self.push(command, &reply);
        Ok(())
    }

    fn receive(&mut self, buf: &mut [u8], _timeout: Duration) -> Result<usize, Error> {
        let Some(report) = self.replies.pop_front() else { return Ok(0) };
        buf[..REPORT_LEN].copy_from_slice(&report);
        Ok(REPORT_LEN)
    }

    fn settle(&mut self, _time: Duration) {}
}
