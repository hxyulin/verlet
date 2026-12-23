//! Keep the core halted while a probe-rs flash session closes.
//!
//! The default shutdown clears `DHCSR`, which releases the core. Firmware
//! would then run after a failed write, or before the final reset.

use std::sync::Arc;

use probe_rs::architecture::arm::ap::CSW;
use probe_rs::architecture::arm::component::TraceSink;
use probe_rs::architecture::arm::dp::DpAddress;
use probe_rs::architecture::arm::memory::{ArmMemoryInterface, CoresightComponent};
use probe_rs::architecture::arm::sequences::{ArmDebugSequence, DebugEraseSequence};
use probe_rs::architecture::arm::{
    ArmDebugInterface, ArmError, DapAccess, DapProbe, FullyQualifiedApAddress,
};
use probe_rs::probe::DebugProbeError;
use probe_rs::{CoreType, MemoryInterface, Permissions, Session};

use super::cortex::{DEMCR, DHCSR};

/// The chip's own sequence, except that closing it never releases the core.
///
/// Forward every method. One left out would silently use the generic Arm
/// default instead of the chip's version, so recheck this on driver upgrades.
#[derive(Debug)]
pub(super) struct HoldHalted(pub Arc<dyn ArmDebugSequence>);

type Result<T = (), E = ArmError> = std::result::Result<T, E>;

impl ArmDebugSequence for HoldHalted {
    /// Run the chip's cleanup, such as its low-power debug bits, without its
    /// writes to the core debug registers.
    fn debug_core_stop(&self, memory: &mut dyn ArmMemoryInterface, core: CoreType) -> Result {
        self.0.debug_core_stop(&mut KeepCore(memory), core)
    }

    /// The final step reopens the port at once and then closes it normally.
    fn debug_port_stop(&self, _: &mut dyn DapProbe, _: DpAddress) -> Result {
        Ok(())
    }

    fn reset_hardware_assert(&self, probe: &mut dyn DapProbe) -> Result {
        self.0.reset_hardware_assert(probe)
    }
    fn reset_hardware_deassert(
        &self,
        probe: &mut dyn ArmDebugInterface,
        ap: &FullyQualifiedApAddress,
    ) -> Result {
        self.0.reset_hardware_deassert(probe, ap)
    }
    fn debug_port_setup(&self, probe: &mut dyn DapProbe, dp: DpAddress) -> Result {
        self.0.debug_port_setup(probe, dp)
    }
    fn debug_port_start(&self, interface: &mut dyn DapAccess, dp: DpAddress) -> Result {
        self.0.debug_port_start(interface, dp)
    }
    fn debug_port_connect(&self, probe: &mut dyn DapProbe, dp: DpAddress) -> Result {
        self.0.debug_port_connect(probe, dp)
    }
    fn debug_core_start(
        &self,
        interface: &mut dyn ArmDebugInterface,
        ap: &FullyQualifiedApAddress,
        core: CoreType,
        debug_base: Option<u64>,
        cti_base: Option<u64>,
    ) -> Result {
        self.0
            .debug_core_start(interface, ap, core, debug_base, cti_base)
    }
    fn reset_catch_set(
        &self,
        memory: &mut dyn ArmMemoryInterface,
        core: CoreType,
        debug_base: Option<u64>,
    ) -> Result {
        self.0.reset_catch_set(memory, core, debug_base)
    }
    fn reset_catch_clear(
        &self,
        memory: &mut dyn ArmMemoryInterface,
        core: CoreType,
        debug_base: Option<u64>,
    ) -> Result {
        self.0.reset_catch_clear(memory, core, debug_base)
    }
    fn reset_system(
        &self,
        memory: &mut dyn ArmMemoryInterface,
        core: CoreType,
        debug_base: Option<u64>,
    ) -> Result {
        self.0.reset_system(memory, core, debug_base)
    }
    fn trace_start(
        &self,
        interface: &mut dyn ArmDebugInterface,
        components: &[CoresightComponent],
        sink: &TraceSink,
    ) -> Result {
        self.0.trace_start(interface, components, sink)
    }
    fn debug_device_unlock(
        &self,
        interface: &mut dyn ArmDebugInterface,
        ap: &FullyQualifiedApAddress,
        permissions: &Permissions,
    ) -> Result {
        self.0.debug_device_unlock(interface, ap, permissions)
    }
    fn recover_support_start(&self, memory: &mut dyn ArmMemoryInterface) -> Result {
        self.0.recover_support_start(memory)
    }
    fn prepare_running_on_ram(
        &self,
        session: &mut Session,
        vector_table: u64,
        core: usize,
    ) -> Result<(), probe_rs::Error> {
        self.0.prepare_running_on_ram(session, vector_table, core)
    }
    fn on_attach(
        &self,
        interface: &mut dyn ArmDebugInterface,
        ap: &FullyQualifiedApAddress,
        core: CoreType,
    ) -> Result {
        self.0.on_attach(interface, ap, core)
    }
    fn debug_erase_sequence(&self) -> Option<Arc<dyn DebugEraseSequence>> {
        self.0.debug_erase_sequence()
    }
    fn allowed_access_ports(&self) -> Vec<u8> {
        self.0.allowed_access_ports()
    }
}

/// Memory access that drops writes to `DHCSR` and `DEMCR`.
struct KeepCore<'a>(&'a mut dyn ArmMemoryInterface);

impl MemoryInterface<ArmError> for KeepCore<'_> {
    fn write_32(&mut self, address: u64, data: &[u32]) -> Result {
        for (address, word) in (address..).step_by(4).zip(data) {
            if !matches!(address, DHCSR | DEMCR) {
                self.0.write_word_32(address, *word)?;
            }
        }
        Ok(())
    }

    fn supports_native_64bit_access(&mut self) -> bool {
        self.0.supports_native_64bit_access()
    }
    fn supports_8bit_transfers(&self) -> Result<bool> {
        self.0.supports_8bit_transfers()
    }
    fn read_64(&mut self, address: u64, data: &mut [u64]) -> Result {
        self.0.read_64(address, data)
    }
    fn read_32(&mut self, address: u64, data: &mut [u32]) -> Result {
        self.0.read_32(address, data)
    }
    fn read_16(&mut self, address: u64, data: &mut [u16]) -> Result {
        self.0.read_16(address, data)
    }
    fn read_8(&mut self, address: u64, data: &mut [u8]) -> Result {
        self.0.read_8(address, data)
    }
    fn write_64(&mut self, address: u64, data: &[u64]) -> Result {
        self.0.write_64(address, data)
    }
    fn write_16(&mut self, address: u64, data: &[u16]) -> Result {
        self.0.write_16(address, data)
    }
    fn write_8(&mut self, address: u64, data: &[u8]) -> Result {
        self.0.write_8(address, data)
    }
    fn flush(&mut self) -> Result {
        self.0.flush()
    }
}

impl ArmMemoryInterface for KeepCore<'_> {
    fn fully_qualified_address(&self) -> FullyQualifiedApAddress {
        self.0.fully_qualified_address()
    }
    fn base_address(&mut self) -> Result<u64> {
        self.0.base_address()
    }
    fn get_arm_debug_interface(&mut self) -> Result<&mut dyn ArmDebugInterface, DebugProbeError> {
        self.0.get_arm_debug_interface()
    }
    fn generic_status(&mut self) -> Result<CSW> {
        self.0.generic_status()
    }
    fn update_core_status(&mut self, state: probe_rs::CoreStatus) {
        self.0.update_core_status(state);
    }
}
