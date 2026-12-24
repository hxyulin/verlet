//! Prepare one inspection for a free probe or a live session.
use super::{Firmware, Link, Plan, link::dispatch};
use crate::hardware::tools::inspect::*;
use std::fmt::Write;
use verlet_core::diagnostic::Trace;
use verlet_core::probe::inspection::{self, DebugImage, Halt};

pub(super) fn memory_plan(
    chip: String,
    endpoint: Link,
    mut summary: String,
    address: u64,
    length: usize,
) -> Plan {
    write!(
        summary,
        "\n{address:#010X} – {:#010X}   {length} B",
        address + length as u64 - 1
    )
    .unwrap();
    Plan {
        flash: None,
        summary,
        effect: "Read RAM or flash without stopping the core. Bytes can change during the read."
            .into(),
        execute: Box::new(move |_, _| {
            let bytes = match &endpoint {
                Link::Free(e) => e
                    .inspect(&chip)
                    .and_then(|mut i| i.read_memory(address, length))
                    .map_err(|e| e.to_string())?,
                _ => dispatch!(&endpoint, b => b.read_memory(address, length))?,
            };
            Ok(hex_dump(address, &bytes))
        }),
    }
}

pub(super) fn register_plan(
    chip: String,
    endpoint: Link,
    mut summary: String,
    path: String,
) -> Result<Plan, String> {
    let (name, field) = path
        .split_once('.')
        .ok_or("Enter a register such as USART1.CR1")?;
    let desc = verlet_chip::Description::builtin(&chip).map_err(|e| e.to_string())?;
    let peripheral = desc.peripheral(name).map_err(|e| e.to_string())?;
    let (register, address) = desc.locate(peripheral, field).map_err(|e| e.to_string())?;
    if register.access == verlet_chip::Access::Write {
        return Err(format!("{path} is write-only"));
    }
    let width =
        inspection::RegisterWidth::from_bits(register.bits).ok_or("Unsupported register width")?;
    let peripheral = peripheral.clone();
    write!(
        summary,
        "\n{path}   {address:#010X}   {} bits",
        register.bits
    )
    .unwrap();
    let effect = "Reads once without halting. A read can clear a flag or consume FIFO data.";
    Ok(Plan {
        flash: None,
        summary,
        effect: effect.into(),
        execute: Box::new(move |_, _| {
            let value = match &endpoint {
                Link::Free(e) => e
                    .inspect(&chip)
                    .and_then(|mut i| i.read_register(address, width))
                    .map_err(|e| e.to_string())?,
                _ => dispatch!(&endpoint, b => b.read_register(address, width))?,
            };
            let mut text = format!("{path}   {value:#010X}");
            match desc.decode(&peripheral, &register, value.into()) {
                Ok(fields) => {
                    for field in fields {
                        let name = field.variant.as_deref().unwrap_or_default();
                        write!(text, "\n{:<16} {}   {name}", field.name, field.value).unwrap();
                    }
                }
                Err(e) => write!(text, "\nCould not decode fields: {e}").unwrap(),
            }
            Ok(text)
        }),
    })
}

pub(super) fn fault_plan(chip: String, endpoint: Link, summary: String) -> Plan {
    Plan {
        flash: None,
        summary,
        effect: "Read fault status without stopping the core. Flags can describe earlier faults."
            .into(),
        execute: Box::new(move |_, _| {
            let Link::Free(endpoint) = &endpoint else {
                return dispatch!(&endpoint, b => b.faults()).map(|d| diagnostic_report(&d));
            };
            let faults = endpoint
                .inspect(&chip)
                .and_then(|mut i| i.faults())
                .map_err(|e| e.to_string())?;
            Ok(fault_report(&faults))
        }),
    }
}

pub(super) fn inspection_plan(
    chip: String,
    endpoint: Link,
    mut summary: String,
    image: Option<Firmware>,
) -> Result<Plan, String> {
    let (debug, stack) = if let Some(image) = image {
        write!(
            summary,
            "\n{}\nUp to {} bytes per stack",
            image.label(),
            inspection::DEFAULT_STACK_BYTES
        )
        .unwrap();
        (
            Some(DebugImage::from_bytes(&image.reviewed_bytes()?).map_err(|e| e.to_string())?),
            inspection::DEFAULT_STACK_BYTES,
        )
    } else {
        // Capture only one word per stack for a register snapshot.
        (None, 4)
    };
    let effect = "Halts a running core, copies registers and stack data, then resumes it. \
        A stopped core stays stopped. Peripherals and watchdogs can keep running.";
    Ok(Plan {
        flash: None,
        summary,
        effect: effect.into(),
        execute: Box::new(move |update, _| {
            let Link::Free(endpoint) = &endpoint else {
                update("Capturing core state…".into());
                let capture = match &debug {
                    Some(elf) => dispatch!(&endpoint, b => b.backtrace(elf, Halt::Allow, stack)),
                    None => dispatch!(&endpoint, b => b.capture(Halt::Allow, stack)),
                }?;
                return Ok(diagnostic_report(&capture));
            };
            let mut link = endpoint.inspect(&chip).map_err(|e| e.to_string())?;
            let matched = debug
                .as_ref()
                .map(|elf| link.check_image(elf))
                .transpose()
                .map_err(|e| e.to_string())?;
            update("Capturing core state…".into());
            let snapshot = link
                .capture(Halt::Allow, stack)
                .map_err(|e| e.to_string())?;
            drop(link);
            let trace = debug
                .zip(matched)
                .map(|(elf, checked)| Trace::new(checked, elf.backtrace(&snapshot)));
            Ok(core_report(&snapshot.report(trace)))
        }),
    })
}
