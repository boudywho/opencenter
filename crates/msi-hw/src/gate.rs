//! Safety gate.
//!
//! The gate is an [`EcBus`] wrapper, so **every** write path in this crate —
//! including read-modify-write sequences — runs through it unchanged:
//!
//! * [`Mode::DryRun`] (the default) forwards all reads, records what *would* be
//!   written, and forwards nothing.
//! * [`Mode::Apply`] forwards reads and writes, and keeps the same log so the
//!   caller can print exactly what was sent.
//!
//! Because the codec code is identical in both modes, a dry run exercises the
//! real bounds checks, real read-modify-write reads and the real write ordering.

use crate::error::{Abi, Error, Result};
use crate::regs::Method;
use crate::transport::EcBus;

/// Whether writes reach the hardware.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Read everything, write nothing.
    DryRun,
    /// Perform writes.
    Apply,
}

impl Mode {
    pub fn is_apply(self) -> bool {
        matches!(self, Mode::Apply)
    }
}

/// One recorded write attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// `Set_Data(offset, [value])`
    WriteEc {
        offset: u8,
        value: u8,
        field: &'static str,
    },
    /// `Set_Fan(index, block)`
    SetFan { index: u8, block: [u8; 8] },
    /// Any other write method.
    Other { method: &'static str, param: u8 },
}

impl Action {
    pub fn describe(&self) -> String {
        match self {
            Action::WriteEc {
                offset,
                value,
                field,
            } => format!("EC 0x{offset:02X} ({field}) <- 0x{value:02X}"),
            Action::SetFan { index, block } => format!(
                "Set_Fan({index}) <- [{:02X} {:02X} {:02X} {:02X} {:02X} {:02X} {:02X} {:02X}]",
                block[0], block[1], block[2], block[3], block[4], block[5], block[6], block[7]
            ),
            Action::Other { method, param } => format!("{method}(param {param})"),
        }
    }
}

/// A writer that either forwards or drops writes, recording each one.
pub struct Gated<'a, B: EcBus> {
    inner: &'a mut B,
    mode: Mode,
    log: Vec<Action>,
    dropped: usize,
}

impl<'a, B: EcBus> Gated<'a, B> {
    pub fn new(inner: &'a mut B, mode: Mode) -> Self {
        Gated {
            inner,
            mode,
            log: Vec::new(),
            dropped: 0,
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn actions(&self) -> &[Action] {
        &self.log
    }

    pub fn take_actions(&mut self) -> Vec<Action> {
        core::mem::take(&mut self.log)
    }

    /// Number of writes that were suppressed because the gate is in dry-run mode.
    pub fn suppressed(&self) -> usize {
        self.dropped
    }

    pub fn inner(&mut self) -> &mut B {
        self.inner
    }

    fn is_write(method: Method) -> bool {
        matches!(
            method,
            Method::SetBios
                | Method::SetSmbus
                | Method::SetMasterBattery
                | Method::SetSlaveBattery
                | Method::SetTemperature
                | Method::SetThermal
                | Method::SetFan
                | Method::SetDevice
                | Method::SetPower
                | Method::SetDebug
                | Method::SetAp
                | Method::SetData
                | Method::SetPackage
                | Method::Set64Byte
                | Method::Set5Byte
                | Method::SetByte
                | Method::SetRange
        )
    }
}

impl<B: EcBus> EcBus for Gated<'_, B> {
    fn abi(&self) -> Abi {
        self.inner.abi()
    }

    fn call(&mut self, method: Method, param: u8, data: &[u8]) -> Result<Vec<u8>> {
        if !Self::is_write(method) {
            return self.inner.call(method, param, data);
        }
        let action = match method {
            Method::SetData => Action::WriteEc {
                offset: param,
                value: data.first().copied().unwrap_or(0),
                field: crate::regs::field_name(param),
            },
            Method::SetFan => {
                let mut block = [0u8; 8];
                let n = data.len().min(8);
                block[..n].copy_from_slice(&data[..n]);
                Action::SetFan {
                    index: param,
                    block,
                }
            }
            _ => Action::Other {
                method: method.name(),
                param,
            },
        };
        self.log.push(action);
        if self.mode.is_apply() {
            self.inner.call(method, param, data)
        } else {
            self.dropped += 1;
            Ok(Vec::new())
        }
    }

    fn call_bare(&mut self, method: Method) -> Result<Vec<u8>> {
        if Self::is_write(method) {
            self.log.push(Action::Other {
                method: method.name(),
                param: 0,
            });
            if !self.mode.is_apply() {
                self.dropped += 1;
                return Ok(Vec::new());
            }
        }
        self.inner.call_bare(method)
    }

    fn describe(&self) -> String {
        format!(
            "{} ({})",
            self.inner.describe(),
            match self.mode {
                Mode::DryRun => "read-only",
                Mode::Apply => "writes enabled",
            }
        )
    }
}

/// Guard for a write operation: refuses to run at all when the ABI is legacy.
pub fn require_write_abi<B: EcBus>(bus: &B) -> Result<()> {
    match bus.abi() {
        Abi::Legacy => Err(Error::LegacyAbiRequired),
        _ => Ok(()),
    }
}
