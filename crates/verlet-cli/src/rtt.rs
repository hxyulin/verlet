//! RTT is a byte stream. The daemon owns the target cursor, while each
//! console owns its output format, ELF and incremental decoder.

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
pub(super) struct Console {
    /// Reuse an attachment created with 'attach --rtt'
    #[arg(long)]
    session: Option<SessionId>,
    /// Control block in RAM if the firmware lacks _SEGGER_RTT
    #[arg(long, conflicts_with = "session", value_parser = hardware::address)]
    rtt_address: Option<u64>,
    /// Zero-based up channel
    #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u32).range(0..i64::from(verlet_core::RTT_CHANNEL_LIMIT)))]
    channel: u32,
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

pub(super) fn run(cli: &Cli, out: &mut impl Write) -> Result<(), CliError> {
    #[cfg(any(feature = "mock", test))]
    if cli.mock {
        return Err(CliError::Arguments("RTT cannot use --mock"));
    }
    if cli.serial.is_some() || cli.baud.is_some() {
        return Err(CliError::Arguments("RTT cannot use serial options"));
    }
    let image = cli.hardware.elf.rtt_image()?;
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
    let table = if args.format == Format::Defmt {
        let bytes = image.ok_or(CliError::Arguments("defmt requires the matching --elf"))?;
        Some(
            Table::parse(bytes)
                .map_err(CliError::Rtt)?
                .ok_or(CliError::Arguments("no defmt table in this ELF"))?,
        )
    } else {
        None
    };
    install_interrupt_handler()?;
    let session = if let Some(id) = args.session {
        cli.hardware.check_rtt_session()?;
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
    let mut output = Output::new(args, table.as_ref());
    let start = Instant::now();
    let mut cursor = 0;
    while !INTERRUPTED.load(Ordering::Relaxed) {
        let chunk = session.read_rtt(args.channel, cursor)?;
        if cursor == 0 {
            // A new console joins at the oldest retained byte.
            cursor = chunk.offset;
        }
        if chunk.offset != cursor {
            // Never concatenate data across an overrun, especially for binary captures.
            return Err(CliError::Rtt(format!(
                "RTT history overrun: lost {} bytes",
                chunk.offset - cursor
            )));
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
    args: &'a Console,
    decoder: Option<Decoder<'a>>,
    utf8: Text,
}

impl<'a> Output<'a> {
    fn new(args: &'a Console, table: Option<&'a Table>) -> Self {
        Self {
            args,
            decoder: table.map(Table::decoder),
            utf8: Text::default(),
        }
    }

    fn push(&mut self, out: &mut impl Write, offset: u64, bytes: &[u8]) -> Result<(), CliError> {
        let channel = self.args.channel;
        match self.args.format {
            Format::Raw if self.args.jsonl => writeln!(
                out,
                "{}",
                json!({"channel": channel, "offset": offset, "bytes": bytes})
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
                    match (self.args.jsonl, frame.map_err(CliError::Rtt)?) {
                        (false, Some(log)) => writeln!(out, "{log}")?,
                        (false, None) => writeln!(out, "[malformed defmt frame]")?,
                        (true, Some(log)) => writeln!(
                            out,
                            "{}",
                            json!({
                                "channel": channel, "level": log.level,
                                "timestamp": log.timestamp, "message": log.message,
                            })
                        )?,
                        (true, None) => writeln!(
                            out,
                            "{}",
                            json!({"channel": channel, "error": "malformed_defmt_frame"})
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
                    json!({"channel": self.args.channel, "offset": offset, "text": text})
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

    fn console(format: Format, jsonl: bool) -> Console {
        Console {
            session: None,
            channel: 0,
            format,
            jsonl,
            duration_ms: None,
            rtt_address: None,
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
        Output::new(&args, None)
            .push(&mut out, 0, &[0xff, 0, 1, 0x80])
            .unwrap();
        assert_eq!(out, [0xff, 0, 1, 0x80]);
        let args = console(Format::Text, false);
        let mut output = Output::new(&args, None);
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
        let mut decoder = Output::new(&args, Some(&table));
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
