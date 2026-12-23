//! RTT and raw serial share one output path. Each reader owns its cursor and decoder.

use std::io::Write;
use std::num::NonZeroU64;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use clap::{Args, ValueEnum};
use serde_json::json;
use verlet_core::console::{Decoder, Table, Text};
use verlet_daemon::{Access, SessionId};

use super::{Cli, CliError, Command, INTERRUPTED, hardware, install_interrupt_handler, service};

#[derive(Debug, Args)]
pub(super) struct Rtt {
    #[command(flatten)]
    stream: Stream,
    /// Control block in RAM if the firmware lacks _SEGGER_RTT
    #[arg(long, conflicts_with = "session", value_parser = hardware::address)]
    rtt_address: Option<u64>,
    /// Zero-based up channel
    #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u32).range(0..i64::from(verlet_core::RTT_CHANNEL_LIMIT)))]
    channel: u32,
}

#[derive(Debug, Args)]
pub(super) struct Stream {
    /// Reuse a running console session
    #[arg(long)]
    session: Option<SessionId>,
    /// Use raw for byte-exact capture. Defmt requires the matching --elf
    #[arg(long, value_enum, default_value_t = Format::Text)]
    format: Format,
    /// Emit JSON Lines (byte arrays for raw, one record per decoded defmt frame)
    #[arg(long)]
    jsonl: bool,
    /// Stop after this many milliseconds, even on an idle channel
    #[arg(long)]
    duration_ms: Option<NonZeroU64>,
}

#[derive(Debug, Clone, Copy, ValueEnum, PartialEq, Eq)]
enum Format {
    Text,
    Raw,
    Defmt,
}

fn resolve(image: Option<&[u8]>, address: Option<u64>) -> Result<u64, CliError> {
    let symbol = image
        .map(verlet_core::elf::rtt_address)
        .transpose()?
        .flatten();
    match (symbol, address) {
        (Some(a), Some(b)) if a != b => Err(CliError::Arguments(
            "--rtt-address disagrees with _SEGGER_RTT",
        )),
        (Some(a), _) | (_, Some(a)) => Ok(a),
        (None, None) => Err(CliError::Arguments(
            "provide --elf with _SEGGER_RTT or --rtt-address",
        )),
    }
}

fn table(
    format: Format,
    image: Option<&[u8]>,
    error: fn(String) -> CliError,
) -> Result<Option<Table>, CliError> {
    if format != Format::Defmt {
        return Ok(None);
    }
    let bytes = image.ok_or(CliError::Arguments("defmt requires the matching --elf"))?;
    let table = Table::parse(bytes)
        .map_err(error)?
        .ok_or(CliError::Arguments("no defmt table in this ELF"))?;
    Ok(Some(table))
}

pub(super) fn serial(cli: &Cli, args: &Stream, out: &mut impl Write) -> Result<(), CliError> {
    #[cfg(any(feature = "mock", test))]
    if cli.mocked() {
        return Err(CliError::Arguments("console cannot use --mock"));
    }
    if args.session.is_some() == cli.serial.is_some() {
        return Err(CliError::Arguments(
            "console requires either --serial PORT or --session ID",
        ));
    }
    if args.session.is_some() && (cli.baud.is_some() || cli.target.is_some()) {
        return Err(CliError::Arguments(
            "console --session takes no --baud or --target",
        ));
    }
    cli.hardware.check_console_options()?;
    if args.format != Format::Defmt && !cli.hardware.elf.is_empty() {
        return Err(CliError::Arguments(
            "serial console accepts --elf only for defmt",
        ));
    }
    let image = cli.hardware.elf.console_image()?;
    let table = table(args.format, image.as_deref(), CliError::Console)?;
    install_interrupt_handler()?;
    let session = if let Some(port) = &cli.serial {
        let target = service::serial_target(cli, port, true)?;
        let client = service::connect_or_start()?;
        let attached = client.attach(target, Access::Private, false)?;
        client.open(attached.id)?
    } else {
        service::open(args.session.expect("one console source"))?
    };
    if session.target().connection.interface != verlet_core::Interface::Console {
        return Err(CliError::Arguments(
            "console needs a serial session opened with attach --console",
        ));
    }
    stream(&session, args, None, table.as_ref(), out)
}

pub(super) fn rtt(cli: &Cli, out: &mut impl Write) -> Result<(), CliError> {
    #[cfg(any(feature = "mock", test))]
    if cli.mocked() {
        return Err(CliError::Arguments("RTT cannot use --mock"));
    }
    if cli.serial.is_some() || cli.baud.is_some() {
        return Err(CliError::Arguments("RTT cannot use serial options"));
    }
    let image = cli.hardware.elf.console_image()?;
    let image = image.as_deref();
    let target = |address| cli.hardware.rtt_target(cli.target.clone(), image, address);
    let args = match &cli.command {
        Command::Attach {
            rtt_address, json, ..
        } => {
            let address = resolve(image, *rtt_address)?;
            let spec = target(address)?;
            let client = service::connect_or_start()?;
            let attached = client.attach_rtt(spec, Access::User, true, address)?;
            return service::report_attach(attached, *json, out);
        }
        Command::Rtt(args) => args,
        _ => unreachable!("RTT commands"),
    };
    let table = table(args.stream.format, image, CliError::Rtt)?;
    install_interrupt_handler()?;
    let session = if let Some(id) = args.stream.session {
        cli.hardware.check_console_options()?;
        if cli.target.is_some() || (image.is_some() && table.is_none()) {
            return Err(CliError::Arguments(
                "RTT --session accepts --elf only for defmt and no --target",
            ));
        }
        let session = service::open(id)?;
        if let Some(image) = image
            && let Some(status) = session.status()?.firmware
        {
            let index = verlet_core::elf::ElfIndex::from_bytes(image)?;
            if index.artifact().identity() != Some(status.expected) {
                return Err(CliError::Rtt(
                    "defmt ELF does not match the session firmware".into(),
                ));
            }
        }
        session
    } else {
        let address = resolve(image, args.rtt_address)?;
        let spec = target(address)?;
        let client = service::connect_or_start()?;
        let attached = client.attach_rtt(spec, Access::Private, false, address)?;
        client.open(attached.id)?
    };
    stream(
        &session,
        &args.stream,
        Some(args.channel),
        table.as_ref(),
        out,
    )
}

fn stream(
    session: &verlet_daemon::Session,
    args: &Stream,
    channel: Option<u32>,
    table: Option<&Table>,
    out: &mut impl Write,
) -> Result<(), CliError> {
    let mut output = Output::new(args, channel, table);
    let start = Instant::now();
    let mut cursor = 0;
    while !INTERRUPTED.load(Ordering::Relaxed) {
        let chunk = match channel {
            Some(index) => session.read_rtt(index, cursor)?,
            None => session.read_serial(cursor)?,
        };
        if cursor == 0 {
            // A new console joins at the oldest retained byte.
            cursor = chunk.offset;
        }
        if chunk.offset != cursor {
            // Never concatenate data across an overrun, especially for binary captures.
            let lost = chunk.offset - cursor;
            return Err(if channel.is_some() {
                CliError::Rtt(format!("RTT history overrun: lost {lost} bytes"))
            } else {
                CliError::Console(format!("serial history overrun: lost {lost} bytes"))
            });
        }
        if chunk.bytes.is_empty() {
            std::thread::sleep(Duration::from_millis(5));
        } else {
            output.push(out, cursor, &chunk.bytes)?;
            cursor += chunk.bytes.len() as u64;
            out.flush()?;
        }
        if args
            .duration_ms
            .is_some_and(|n| start.elapsed() >= Duration::from_millis(n.get()))
        {
            break;
        }
    }
    output.finish(out, cursor)?;
    Ok(out.flush()?)
}

struct Output<'a> {
    args: &'a Stream,
    channel: Option<u32>,
    decoder: Option<Decoder<'a>>,
    utf8: Text,
}

impl<'a> Output<'a> {
    fn new(args: &'a Stream, channel: Option<u32>, table: Option<&'a Table>) -> Self {
        Self {
            args,
            channel,
            decoder: table.map(Table::decoder),
            utf8: Text::default(),
        }
    }

    fn record(channel: Option<u32>, mut row: serde_json::Value) -> serde_json::Value {
        if let Some(channel) = channel {
            row["channel"] = json!(channel);
        }
        row
    }

    fn push(&mut self, out: &mut impl Write, offset: u64, bytes: &[u8]) -> Result<(), CliError> {
        match self.args.format {
            Format::Raw if self.args.jsonl => writeln!(
                out,
                "{}",
                Self::record(self.channel, json!({"offset": offset, "bytes": bytes}))
            )?,
            Format::Raw => out.write_all(bytes)?,
            Format::Text => {
                let offset = offset - self.utf8.pending() as u64;
                let text = self.utf8.push(bytes);
                self.text(out, offset, &text)?;
            }
            Format::Defmt => {
                let decoder = self.decoder.as_mut().expect("defmt preflight");
                for frame in decoder.push(bytes) {
                    match (
                        self.args.jsonl,
                        frame.map_err(if self.channel.is_some() {
                            CliError::Rtt
                        } else {
                            CliError::Console
                        })?,
                    ) {
                        (false, Some(log)) => writeln!(out, "{log}")?,
                        (false, None) => writeln!(out, "[malformed defmt frame]")?,
                        (true, Some(log)) => writeln!(
                            out,
                            "{}",
                            Self::record(
                                self.channel,
                                json!({
                                    "level": log.level,
                                    "timestamp": log.timestamp, "message": log.message,
                                })
                            )
                        )?,
                        (true, None) => writeln!(
                            out,
                            "{}",
                            Self::record(self.channel, json!({"error": "malformed_defmt_frame"}))
                        )?,
                    }
                }
            }
        }
        Ok(())
    }

    fn text(&self, out: &mut impl Write, offset: u64, text: &str) -> Result<(), CliError> {
        if !text.is_empty() {
            if self.args.jsonl {
                writeln!(
                    out,
                    "{}",
                    Self::record(self.channel, json!({"offset": offset, "text": text}))
                )?;
            } else {
                write!(out, "{text}")?;
            }
        }
        Ok(())
    }

    fn finish(&mut self, out: &mut impl Write, cursor: u64) -> Result<(), CliError> {
        let offset = cursor - self.utf8.pending() as u64;
        let text = self.utf8.finish();
        self.text(out, offset, &text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const IMAGE: &[u8] = include_bytes!("../tests/fixtures/rtt/rtt.elf");

    fn console(format: Format, jsonl: bool) -> Stream {
        Stream {
            session: None,
            format,
            jsonl,
            duration_ms: None,
        }
    }

    #[test]
    fn rtt_symbol_needs_no_debug_info_and_conflicts_are_rejected() {
        assert_eq!(resolve(Some(IMAGE), None).unwrap(), 0x2000_0000);
        assert_eq!(resolve(None, Some(0x2000_1000)).unwrap(), 0x2000_1000);
        assert!(resolve(Some(IMAGE), Some(0x2000_1000)).is_err());
        assert!(resolve(None, None).is_err());
    }

    #[test]
    fn raw_is_byte_exact_and_text_joins_split_codepoints() {
        let mut out = vec![];
        let args = console(Format::Raw, false);
        Output::new(&args, Some(0), None)
            .push(&mut out, 0, &[0xff, 0, 1, 0x80])
            .unwrap();
        assert_eq!(out, [0xff, 0, 1, 0x80]);
        let args = console(Format::Text, false);
        let mut output = Output::new(&args, Some(0), None);
        out.clear();
        output.push(&mut out, 0, b"23\xc2").unwrap();
        assert_eq!(out, b"23");
        output.push(&mut out, 3, b"\xb0C\n\xff").unwrap();
        output.finish(&mut out, 7).unwrap();
        assert_eq!(out, "23°C\n�".as_bytes());
    }

    #[test]
    fn defmt_uses_the_elf_table_and_resynchronizes_after_a_bad_frame() {
        // The decoder's object parser requires an aligned ELF header.
        let image = verlet_core::elf::read_image(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/rtt/rtt.elf"
        ))
        .unwrap();
        let table = Table::parse(&image).unwrap().unwrap();
        let args = console(Format::Defmt, true);
        let mut decoder = Output::new(&args, Some(0), Some(&table));
        let mut out = vec![];
        // rzCOBS for little-endian frame index 0 and a u8 argument.
        decoder.push(&mut out, 0, &[0, 42]).unwrap();
        assert!(out.is_empty());
        decoder
            .push(&mut out, 2, &[0x7b, 0, 0xff, 0, 9, 0x7b, 0])
            .unwrap();
        let rows: Vec<serde_json::Value> = std::str::from_utf8(&out)
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(
            rows[0],
            json!({"channel": 0, "level": "info", "message": "speed=42", "timestamp": null})
        );
        assert_eq!(rows[1]["error"], "malformed_defmt_frame");
        assert_eq!(rows[2]["message"], "speed=9");
    }
}
