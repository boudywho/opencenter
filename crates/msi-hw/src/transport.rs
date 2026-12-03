//! Transport abstraction.
//!
//! The rest of the crate never touches COM or the EC directly: it talks to an
//! [`EcBus`]. The shipped implementation is [`crate::wmi::WmiAcpi`]; the mock in
//! this module is what the unit tests drive, so every codec, bound and
//! read-modify-write sequence is testable without hardware.

use crate::error::{Abi, Error, Result};
use crate::regs::Method;

/// A byte-level view of the MSI ACPI/EC interface.
pub trait EcBus {
    /// ABI revision reported by `Get_WMI`.
    fn abi(&self) -> Abi;

    /// Invoke one method and return the payload **after** the leading flag byte.
    ///
    /// `data` is the method payload (`Bytes[1..]` for setters, a zero-filled
    /// buffer for getters). Implementations apply the ABI's declared length.
    fn call(&mut self, method: Method, param: u8, data: &[u8]) -> Result<Vec<u8>>;

    /// Invoke a method that takes no in-parameter block (`Get_WMI`, `Get_EC`, …).
    fn call_bare(&mut self, method: Method) -> Result<Vec<u8>>;

    /// Short description for `status`/`probe` output.
    fn describe(&self) -> String;

    /// Read one EC RAM byte (`Get_Data`).
    fn read_ec(&mut self, offset: u8) -> Result<u8> {
        let out = self.call(Method::GetData, offset, &[0u8; 1])?;
        out.first()
            .copied()
            .ok_or(Error::ShortBlock {
                method: "Get_Data",
                expected: 1,
                got: out.len(),
            })
    }

    /// Write one EC RAM byte (`Set_Data`).
    fn write_ec(&mut self, offset: u8, value: u8) -> Result<()> {
        self.call(Method::SetData, offset, &[value]).map(|_| ())
    }

    /// Read a block of `len` bytes for `param`.
    ///
    /// `len` is always supplied by the caller: the vendor code passes an explicit
    /// buffer per call site (`Get_AP(0, 6)`, `Get_AP(1, 3)`, `Get_Thermal(3, 7)`,
    /// `Get_Fan(idx, 8)`), and the ABI table only *declares* a default.
    fn read_block(&mut self, method: Method, param: u8, len: usize) -> Result<Vec<u8>> {
        let out = self.call(method, param, &vec![0u8; len])?;
        if out.len() < len {
            return Err(Error::ShortBlock {
                method: method.name(),
                expected: len,
                got: out.len(),
            });
        }
        Ok(out)
    }
}

/// In-memory bus used by tests and by `--offline` demonstrations.
///
/// It records every call so tests can assert on the exact byte sequence the
/// hardware would have seen — including the order of PL1/PL2 writes.
#[derive(Debug, Default, Clone)]
pub struct MockBus {
    pub abi: Abi,
    pub ec: std::collections::BTreeMap<u8, u8>,
    pub blocks: std::collections::BTreeMap<(u8, u8), Vec<u8>>,
    /// `(method index, param, payload)` for every invocation, in order.
    pub log: Vec<(u8, u8, Vec<u8>)>,
    /// When set, `call` returns this error instead of touching the map.
    pub fail_with: Option<String>,
}

impl MockBus {
    pub fn new(abi: Abi) -> Self {
        let mut bus = MockBus {
            abi,
            ..Default::default()
        };
        // Sensible power-on defaults so read-modify-write has something to preserve.
        bus.ec.insert(crate::regs::ec::COOLER_BOOST, 0x00);
        bus.ec.insert(crate::regs::ec::FAN_CURVE_ENABLE, 0x00);
        bus.ec.insert(crate::regs::ec::SHIFT_MODE, 0xC0);
        bus.ec.insert(crate::regs::ec::KEYBOARD_BACKLIGHT, 0xE4);
        bus.ec.insert(crate::regs::ec::CHARGE_LIMIT, 0xE4);
        bus.ec.insert(crate::regs::ec::PL1, 45);
        bus.ec.insert(crate::regs::ec::PL2, 60);
        bus.ec.insert(crate::regs::ec::DYNAMIC_BOOST, 25);
        bus.ec.insert(crate::regs::ec::THERMAL_TARGET, 87);
        // Get_AP(0) mirrors EC 0xD2 at [2] and EC 0xD3 at [3].
        bus.blocks.insert((Method::GetAp as u8, 0), vec![0, 0, 0xC0, 0xE4, 0, 0]);
        // Get_AP(1) bit7 = custom fan curve active.
        bus.blocks.insert((Method::GetAp as u8, 1), vec![0, 0, 0]);
        // Get_Thermal(3)[0] mirrors EC 0x98.
        bus.blocks
            .insert((Method::GetThermal as u8, 3), vec![0; 7]);
        // Fan block 0 = four big-endian 16-bit tach counters (CPU, GPU, chassis…).
        bus.blocks
            .insert((Method::GetFan as u8, 0), vec![0x00, 0xC8, 0x01, 0x0B, 0, 0, 0, 0]);
        // Fan blocks 1..3: [0] and [7] opaque, [1..6] the six duty curve points.
        for idx in 1..4u8 {
            bus.blocks.insert(
                (Method::GetFan as u8, idx),
                vec![0, 30, 40, 50, 60, 80, 95, 0],
            );
        }
        // Get_Device(1): [0] bit1 webcam, bit6 VGA type; [1] bit2 QC3; [2] bit3 backlight.
        bus.blocks
            .insert((Method::GetDevice as u8, 1), vec![0x40, 0x42, 0x00, 0, 0, 0]);
        // Get_Temperature(0): [0] CPU °C, [1] GPU °C, [2] unused.
        bus.blocks
            .insert((Method::GetTemperature as u8, 0), vec![65, 58, 0]);
        // Get_Temperature(1|2): six curve breakpoints at [0],[3],[4],[5],[6],[7].
        bus.blocks.insert(
            (Method::GetTemperature as u8, 1),
            vec![40, 0, 0, 50, 60, 70, 80, 90],
        );
        bus.blocks.insert(
            (Method::GetTemperature as u8, 2),
            vec![45, 0, 0, 55, 65, 75, 85, 95],
        );
        bus.blocks
            .insert((Method::GetWmi as u8, 0), vec![abi.major(), 0]);
        bus
    }

    /// Every EC byte write recorded, as `(offset, value)`.
    pub fn ec_writes(&self) -> Vec<(u8, u8)> {
        self.log
            .iter()
            .filter(|(m, _, _)| *m == Method::SetData as u8)
            .map(|(_, p, d)| (*p, d.first().copied().unwrap_or(0)))
            .collect()
    }

    /// Every `Set_Fan` recorded, as `(index, block)`.
    pub fn fan_writes(&self) -> Vec<(u8, Vec<u8>)> {
        self.log
            .iter()
            .filter(|(m, _, _)| *m == Method::SetFan as u8)
            .map(|(_, p, d)| (*p, d.clone()))
            .collect()
    }
}

impl EcBus for MockBus {
    fn abi(&self) -> Abi {
        self.abi
    }

    fn call(&mut self, method: Method, param: u8, data: &[u8]) -> Result<Vec<u8>> {
        if let Some(msg) = &self.fail_with {
            return Err(Error::Wmi(msg.clone()));
        }
        self.log.push((method as u8, param, data.to_vec()));
        match method {
            Method::GetData => {
                let v = self.ec.get(&param).copied().unwrap_or(0);
                Ok(vec![v])
            }
            Method::SetData => {
                if let Some(&v) = data.first() {
                    self.ec.insert(param, v);
                    use crate::regs::ec;
                    let mirror = match param {
                        ec::SHIFT_MODE => Some((Method::GetAp, 0, 2)),
                        ec::KEYBOARD_BACKLIGHT => Some((Method::GetAp, 0, 3)),
                        ec::SETTINGS_BLOCK_2 => Some((Method::GetAp, 0, 1)),
                        ec::FAN_CURVE_ENABLE => Some((Method::GetAp, 1, 0)),
                        ec::COOLER_BOOST => Some((Method::GetThermal, 3, 0)),
                        ec::WEBCAM => Some((Method::GetDevice, 1, 0)),
                        ec::DEVICE_BACKLIGHT => Some((Method::GetDevice, 1, 2)),
                        _ => None,
                    };
                    if let Some((method, index, offset)) = mirror {
                        if let Some(byte) = self.blocks.get_mut(&(method as u8, index)).and_then(|block| block.get_mut(offset)) {
                            *byte = v;
                        }
                    }
                }
                Ok(vec![])
            }
            Method::GetFan => Ok(self
                .blocks
                .get(&(Method::GetFan as u8, param))
                .cloned()
                .unwrap_or_else(|| vec![0; 8])),
            Method::SetFan => {
                let mut block = data.to_vec();
                block.resize(8, 0);
                self.blocks.insert((Method::GetFan as u8, param), block);
                Ok(vec![])
            }
            Method::GetAp | Method::GetThermal | Method::GetDevice | Method::GetTemperature => {
                Ok(self
                    .blocks
                    .get(&(method as u8, param))
                    .cloned()
                    .unwrap_or_default())
            }
            _ => Ok(vec![]),
        }
    }

    fn call_bare(&mut self, method: Method) -> Result<Vec<u8>> {
        if let Some(msg) = &self.fail_with {
            return Err(Error::Wmi(msg.clone()));
        }
        self.log.push((method as u8, 0, vec![]));
        match method {
            Method::GetWmi => Ok(vec![self.abi.major(), 0]),
            _ => Ok(self.blocks.get(&(method as u8, 0)).cloned().unwrap_or_default()),
        }
    }

    fn describe(&self) -> String {
        "mock bus".to_string()
    }
}

/// Boxed transports are transparent, so `Hardware<Box<dyn EcBus>>` works everywhere.
impl<T: EcBus + ?Sized> EcBus for alloc_box::Box<T> {
    fn abi(&self) -> Abi {
        (**self).abi()
    }
    fn call(&mut self, method: Method, param: u8, data: &[u8]) -> Result<Vec<u8>> {
        (**self).call(method, param, data)
    }
    fn call_bare(&mut self, method: Method) -> Result<Vec<u8>> {
        (**self).call_bare(method)
    }
    fn describe(&self) -> String {
        (**self).describe()
    }
}

mod alloc_box {
    pub use std::boxed::Box;
}
