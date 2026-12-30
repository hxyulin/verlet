//! Prepare one inspection for a free probe or a live session.
use super::{Firmware, Link, Plan, execute};
use crate::hardware::tools::inspect::hex_dump;
use std::fmt::Write;
use verlet_core::probe::inspection::{self, DebugImage};

pub(super) fn memory_plan(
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
        execute: execute(move |_| async move {
            let bytes = endpoint.read_memory(address, length).await?;
            Ok(hex_dump(address, &bytes))
        }),
    }
}

pub(super) fn register_plan(
    chip: &str,
    endpoint: Link,
    mut summary: String,
    path: String,
) -> Result<Plan, String> {
    let (name, field) = path
        .split_once('.')
        .ok_or("Enter a register such as USART1.CR1")?;
    let desc = verlet_chip::Description::builtin(chip).map_err(|e| e.to_string())?;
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
        execute: execute(move |_| async move {
            let value = endpoint.read_register(address, width).await?;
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

pub(super) fn fault_plan(endpoint: Link, summary: String) -> Plan {
    Plan {
        flash: None,
        summary,
        effect: "Read fault status without stopping the core. Flags can describe earlier faults."
            .into(),
        execute: execute(move |_| async move { endpoint.faults().await }),
    }
}

pub(super) async fn inspection_plan(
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
            Some(
                DebugImage::from_bytes(&image.reviewed_bytes().await?)
                    .map_err(|e| e.to_string())?,
            ),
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
        execute: execute(move |mut update| async move {
            update("Capturing core state…".into());
            endpoint.inspect(debug.as_ref(), stack).await
        }),
    })
}
