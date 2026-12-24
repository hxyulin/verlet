//! One independent reader per open console. Only the probe owner touches RAM.
//! Never poll USB, the daemon or an ELF from the UI thread.
use crate::shell;
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use web_time::{Duration, Instant};

use crate::{Desk, Session, actions::Control, hardware::Image};
use verlet_core::console::{Table, Text};

const LINES: usize = 2048;
const WIDTH: usize = 1024;
const PUBLISH: Duration = Duration::from_millis(33);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Text,
    Hex,
    Defmt,
}

pub struct Line {
    pub text: String,
    pub level: Option<&'static str>,
}

#[derive(Default)]
struct Batch {
    lines: VecDeque<Line>,
    partial: String,
    bytes: u64,
    expired: usize,
    done: bool,
    error: Option<String>,
}

impl Batch {
    fn line(&mut self, text: String, level: Option<&'static str>) {
        if self.lines.len() == LINES {
            self.lines.pop_front();
            self.expired += 1;
        }
        self.lines.push_back(Line { text, level });
    }

    fn text(&mut self, text: &str, level: Option<&'static str>) {
        for c in text.chars() {
            if c == '\n' {
                let line = std::mem::take(&mut self.partial);
                self.line(line, level);
            } else if c != '\r' {
                if self.partial.len() + c.len_utf8() > WIDTH {
                    let line = std::mem::take(&mut self.partial);
                    self.line(line, level);
                }
                self.partial.push(c);
            }
        }
    }
}

#[derive(Default)]
struct Reader {
    stop: AtomicBool,
    batch: Mutex<Batch>,
}

impl Reader {
    fn run(
        &self,
        session: Session,
        channel: Option<u32>,
        format: Format,
        table: Option<Arc<Table>>,
        wake: &impl Fn(),
    ) -> Result<(), String> {
        let mut decoder = table.as_ref().map(|t| t.decoder());
        let mut text = Text::default();
        let mut cursor = 0;
        let mut dirty = false;
        let mut published = None::<Instant>;
        while !self.stop.load(Ordering::Acquire) {
            let chunk = session.read_console(channel, cursor)?;
            if cursor != 0 && chunk.offset != cursor {
                return Err(format!(
                    "Console history overrun. Lost {} bytes.",
                    chunk.offset - cursor
                ));
            }
            let idle = chunk.bytes.is_empty();
            if !idle {
                match format {
                    Format::Text => {
                        let fragment = text.push(&chunk.bytes);
                        self.batch.lock().unwrap().text(&fragment, None);
                    }
                    Format::Hex => {
                        let mut batch = self.batch.lock().unwrap();
                        for (i, bytes) in chunk.bytes.chunks(16).enumerate() {
                            let offset = chunk.offset + (i * 16) as u64;
                            let bytes = bytes
                                .iter()
                                .map(|b| format!("{b:02x}"))
                                .collect::<Vec<_>>()
                                .join(" ");
                            batch.line(format!("{offset:08x}  {bytes}"), None);
                        }
                    }
                    Format::Defmt => {
                        for frame in decoder
                            .as_mut()
                            .expect("format table checked")
                            .push(&chunk.bytes)
                        {
                            if let Some(log) = frame? {
                                let line = format!("{log}\n");
                                self.batch.lock().unwrap().text(&line, log.level);
                            } else {
                                self.batch
                                    .lock()
                                    .unwrap()
                                    .line("[malformed defmt frame]".into(), Some("warn"));
                            }
                        }
                    }
                }
                self.batch.lock().unwrap().bytes += chunk.bytes.len() as u64;
                cursor = chunk.offset + chunk.bytes.len() as u64;
                dirty = true;
            }
            if dirty && published.is_none_or(|at| at.elapsed() >= PUBLISH) {
                wake();
                published = Some(Instant::now());
                dirty = false;
            }
            if idle {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        self.batch.lock().unwrap().text(&text.finish(), None);
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub enum Source {
    Rtt { address: u64 },
    Serial { baud: u32 },
}

pub struct Console {
    pub source: Source,
    pub channel: String,
    pub format: Format,
    pub table: Option<Arc<Table>>,
    pub elf: Option<String>,
    pub picker: Option<shell::DialogTask>,
    pub loading: Option<rxui::Task>,
    pub scroll: rxui::ScrollHandle,
    pub frozen: bool,
    pub error: Option<String>,
    pub lines: VecDeque<Line>,
    pub partial: String,
    pub bytes: u64,
    pub expired: usize,
    reader: Option<Arc<Reader>>,
}

impl Console {
    pub fn new(
        address: u64,
        image: Option<&Image>,
        expected: Option<verlet_core::Identity>,
    ) -> Self {
        let image = image.filter(|i| i.check_rtt(address, expected).is_ok());
        Self::from_source(Source::Rtt { address }, image)
    }

    pub fn serial(baud: u32) -> Self {
        Self::from_source(Source::Serial { baud }, None)
    }

    fn from_source(source: Source, image: Option<&Image>) -> Self {
        let table = image.and_then(|i| i.defmt.as_ref().ok()?.clone());
        Self {
            source,
            channel: "0".into(),
            format: if table.is_some() {
                Format::Defmt
            } else {
                Format::Text
            },
            elf: image.filter(|_| table.is_some()).map(|i| i.label()),
            table,
            picker: None,
            loading: None,
            scroll: rxui::ScrollHandle::new(),
            frozen: false,
            error: None,
            lines: VecDeque::new(),
            partial: String::new(),
            bytes: 0,
            expired: 0,
            reader: None,
        }
    }

    pub fn running(&self) -> bool {
        self.reader.is_some()
    }

    fn start(
        &mut self,
        session: Session,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<(), String> {
        if self.running() {
            return Ok(());
        }
        let channel = match self.source {
            Source::Rtt { .. } => Some(self.selected()?),
            Source::Serial { .. } => None,
        };
        let format = self.format;
        let table = if format == Format::Defmt {
            Some(
                self.table
                    .clone()
                    .ok_or("Choose the running firmware ELF for defmt")?,
            )
        } else {
            None
        };
        let reader = Arc::new(Reader::default());
        let worker = reader.clone();
        std::thread::Builder::new()
            .name("verlet-console".into())
            .spawn(move || {
                let update = || {
                    if let Some(wake) = &wake {
                        wake()
                    }
                };
                let result = worker.run(session, channel, format, table, &update);
                let mut batch = worker.batch.lock().unwrap();
                batch.error = result.err();
                batch.done = true;
                drop(batch);
                update();
            })
            .map_err(|e| e.to_string())?;
        self.clear();
        self.error = None;
        self.frozen = false;
        self.reader = Some(reader);
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(reader) = &self.reader {
            reader.stop.store(true, Ordering::Release);
        }
        self.frozen = false;
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.partial.clear();
        self.bytes = 0;
        self.expired = 0;
        self.scroll = rxui::ScrollHandle::new();
        if let Some(reader) = &self.reader {
            let mut batch = reader.batch.lock().unwrap();
            batch.lines.clear();
            batch.partial.clear();
            batch.expired = 0;
            batch.bytes = 0;
        }
    }

    pub fn sync(&mut self) {
        let Some(reader) = &self.reader else { return };
        let mut batch = reader.batch.lock().unwrap();
        if self.frozen && !batch.done {
            return;
        }
        if self.bytes != batch.bytes || batch.done {
            self.bytes = batch.bytes;
            self.partial.clone_from(&batch.partial);
            let remove = (self.lines.len() + batch.lines.len()).saturating_sub(LINES);
            self.expired += remove + std::mem::take(&mut batch.expired);
            self.lines.drain(..remove);
            self.lines.append(&mut batch.lines);
        }
        if batch.done {
            self.error = batch.error.take();
            self.frozen = false;
            drop(batch);
            self.reader = None;
        }
    }

    pub fn copy_text(&self) -> String {
        let mut text = String::new();
        for line in &self.lines {
            text.push_str(&line.text);
            text.push('\n');
        }
        text.push_str(&self.partial);
        text
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Desk {
    pub fn toggle_console(&mut self) {
        let wake = self.inspect_wake.clone();
        let tab = self.active();
        let actions = tab.work.session.actions();
        if let Some(console) = &mut tab.console {
            // The owner checks the channel again on every read.
            match console.control(tab.connected, &actions) {
                Control::Stop => console.stop(),
                Control::Start => {
                    if let Err(error) = console.start(tab.work.session.clone(), wake) {
                        console.error = Some(error);
                    }
                }
                Control::Blocked(reason) => console.error = Some(reason),
            }
        }
    }

    pub fn sync_console(&mut self) {
        for tab in &mut self.tabs {
            if let Some(console) = &mut tab.console {
                if !tab.connected {
                    console.stop();
                }
                console.sync();
            }
        }
    }

    pub fn pick_console_elf(&mut self, cx: &mut rxui::Context<'_, Self>) {
        let tab = self.active();
        let view = tab.work.charts.document.view_id;
        let Some(console) = &mut tab.console else {
            return;
        };
        let picker = shell::pick_file(
            cx,
            shell::FileDialog::new().title("Open defmt ELF"),
            move |app, result, cx| {
                let Some(tab) = app
                    .tabs
                    .iter_mut()
                    .find(|t| t.work.charts.document.view_id == view)
                else {
                    return;
                };
                let Some(console) = &mut tab.console else {
                    return;
                };
                console.picker = None;
                let path = match result {
                    Ok(Some(path)) => path,
                    Ok(None) => return,
                    Err(e) => {
                        console.error = Some(e.to_string());
                        return;
                    }
                };
                let source = console.source;
                let expected = tab.work.session.firmware_status().map(|s| s.expected);
                console.loading = Some(cx.spawn_blocking(
                    move || {
                        let image = Image::indexed(path)?;
                        if let Source::Rtt { address } = source {
                            image.check_rtt(address, expected)?;
                        }
                        let name = image.label();
                        let table = image.defmt?.ok_or("No defmt table in this ELF")?;
                        Ok((name, table))
                    },
                    move |app, result, _| {
                        let Some(console) = app
                            .tabs
                            .iter_mut()
                            .find(|t| t.work.charts.document.view_id == view)
                            .and_then(|t| t.console.as_mut())
                        else {
                            return;
                        };
                        console.loading = None;
                        match result.map_err(|e| e.to_string()).and_then(|r| r) {
                            Ok((name, table)) => {
                                console.table = Some(table);
                                console.elf = Some(name);
                                console.error = None;
                            }
                            Err(error) => console.error = Some(error),
                        }
                    },
                ));
            },
        );
        match picker {
            Ok(task) => console.picker = Some(task),
            Err(e) => console.error = Some(e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freeze_bounds_pending_lines_and_clear_keeps_the_reader() {
        let reader = Arc::new(Reader::default());
        let mut c = Console::new(0, None, None);
        c.reader = Some(reader.clone());
        {
            let mut batch = reader.batch.lock().unwrap();
            batch.text("old\r\npar", None);
            batch.bytes = 8;
        }
        c.sync();
        c.frozen = true;
        {
            let mut batch = reader.batch.lock().unwrap();
            batch.text("tial\n", None);
            for n in 0..LINES {
                batch.line(n.to_string(), None);
            }
            batch.bytes += 5 + LINES as u64;
        }
        c.sync();
        assert_eq!(c.copy_text(), "old\npar");
        c.frozen = false;
        c.sync();
        assert_eq!(c.lines.len(), LINES);
        assert_eq!(c.expired, 2);
        assert_eq!(c.lines[0].text, "0");
        c.clear();
        c.sync();
        assert!(c.running());
        assert_eq!(c.expired, 0);
        assert_eq!(c.copy_text(), "");
    }
}
