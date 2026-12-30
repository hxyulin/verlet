//! Recorded fault, register and backtrace captures. Reading a report never contacts the target.
use crate::{hardware::tools::diagnostic_report, media::Playback};
use verlet_core::diagnostic::DiagnosticKind;
use verlet_recording::DiagnosticRecord;
use verlet_ui::style::count;
fn name(kind: &DiagnosticRecord) -> String {
    match kind {
        DiagnosticRecord::Missed { count: n } => format!("{} missed", count(*n, "capture")),
        DiagnosticRecord::Capture(capture) => match &capture.kind {
            DiagnosticKind::Fault(_) => "Faults",
            DiagnosticKind::Core(core) if core.trace.is_some() => "Backtrace",
            _ => "Registers",
        }
        .into(),
    }
}
use super::{C, Desk, Ui, line, mono, row_button, seconds, small};

impl Playback {
    pub(super) fn captures_view(&self, ui: &mut Ui<'_, Desk>) {
        let id = self.charts.document.dock.id();
        let rows = ui.keep(("captures", id), || {
            let rows = rxui::ListValue::<usize>::new();
            rows.extend(0..self.recording.diagnostics().len());
            rows
        });
        let desk = ui.entity().downgrade();
        let current = rxui::derive(move || {
            desk.upgrade()?.read(|d| {
                let p = d.replay_file()?;
                p.capture_at(p.playhead())
            })
        });
        line(ui)
            .fill_width()
            .height(220.)
            .border_top(1.)
            .border_color(C::DIVIDER)
            .key("replay-core")
            .show(|ui| {
                ui.column()
                    .width(200.)
                    .padding(8.)
                    .fill_height()
                    .show(|ui| {
                        let current = current.clone();
                        ui.list(&rows, 28., move |ui| {
                            ui.part(move |d, i, ui| {
                                if let Some(p) = d.replay_file() {
                                    p.capture_row(ui, **i, current.get() == Some(**i));
                                }
                            });
                        })
                        .fill();
                    });
                ui.scroll().fill().axes(rxui::ScrollAxes::Both).show(|ui| {
                    ui.column().padding(10.).show(|ui| {
                        ui.part(move |d, ui| {
                            if let Some(p) = d.replay_file() {
                                p.capture_detail(ui, current.get());
                            }
                        });
                    });
                });
            });
    }

    fn capture_row(&self, ui: &mut Ui<'_, Desk>, i: usize, selected: bool) {
        let Some(entry) = self.recording.diagnostics().get(i) else {
            return;
        };
        let row = row_button(ui, 26.)
            .key(format!("core-capture-{i}"))
            .fill_width()
            .on_click(move |d, cx| {
                d.playback().select_capture(i);
                cx.notify();
            });
        let row = if selected {
            row.background(C::ROW_SELECTED_INACTIVE)
        } else {
            row
        };
        row.show(|ui| {
            line(ui).show(|ui| {
                mono(ui, seconds(entry.elapsed_us));
                ui.label(name(&entry.kind)).font_size(13.);
            });
        });
    }

    fn capture_detail(&self, ui: &mut Ui<'_, Desk>, current: Option<usize>) {
        match current.and_then(|i| {
            self.recording
                .diagnostics()
                .get(i)
                .map(|entry| (i, &entry.kind))
        }) {
            Some((i, DiagnosticRecord::Capture(capture))) => {
                ui.column().key(format!("core-report-{i}")).show(|ui| {
                    if capture.simulated {
                        small(ui, "Simulated board");
                    }
                    super::super::hardware::report_text(ui, &diagnostic_report(capture));
                });
            }
            Some((_, DiagnosticRecord::Missed { .. })) => {
                small(
                    ui,
                    "The recorder fell behind and did not receive these captures",
                )
                .wrap();
            }
            None => {
                small(ui, "No capture yet at this time").wrap();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Desk, Pump, tests::demo_desk};
    use rxui::Find;
    use std::{num::NonZeroU64, path::Path, sync::Arc};
    use verlet_core::{
        Runtime, WatchOptions,
        diagnostic::{
            Backtrace, CoreRegisters, CoreReport, Diagnostic, End, Exception, FaultReport,
            FaultStatus, Frame, Function, ImageMatch, Stop, Trace, Via,
        },
    };
    use verlet_recording::{Capture, Request};
    use web_time::{Duration, Instant};

    fn faults() -> FaultReport {
        let words = [0, 1 << 25, 1 << 30, 0, 0, 0, 0];
        let confirmed = 0;
        FaultReport::decode(0x411f_c271, 3, FaultStatus::Detailed { words, confirmed })
    }

    fn core() -> DiagnosticKind {
        let frame = |pc, via, name: &str, line| Frame {
            pc,
            sp: Some(0x2000_0f00),
            via,
            functions: vec![Function {
                name: name.into(),
                file: Some("src/control.rs".into()),
                line: Some(line),
            }],
        };
        let backtrace = Backtrace {
            frames: vec![
                frame(0x0800_0200, Via::Current, "HardFault_Handler", 90),
                frame(
                    0x0800_0124,
                    Via::Exception(Exception::from_number(3)),
                    "control::divide",
                    12,
                ),
                frame(0x0800_0310, Via::Call, "main", 41),
            ],
            end: End::Outermost,
        };
        DiagnosticKind::Core(Box::new(CoreReport {
            stop: Stop::Halted(Duration::from_micros(850)),
            locked_up: false,
            registers: CoreRegisters {
                r: std::array::from_fn(|i| i as u32),
                sp: 0x2000_0f00,
                lr: 0xffff_fff9,
                pc: 0x0800_0200,
                xpsr: 0x0100_0003,
                msp: 0x2000_0f00,
                psp: 0,
                control: 0,
                faultmask: 0,
                basepri: 0,
                primask: 0,
            },
            faults: faults(),
            trace: Some(Trace::new(ImageMatch::Sampled(2048), backtrace)),
        }))
    }

    #[test]
    fn a_report_names_the_source_of_each_frame_and_nothing_else() {
        let kind = core();
        let DiagnosticKind::Core(report) = &kind else {
            unreachable!()
        };
        let frames = &report.trace.as_ref().unwrap().backtrace.frames;
        let expected: Vec<_> = frames
            .iter()
            .map(|f| (f.functions[0].name.as_str(), f.functions[0].line.unwrap()))
            .collect();
        let text = diagnostic_report(&Diagnostic {
            simulated: false,
            started_us: 0,
            finished_us: None,
            kind: kind.clone(),
        });
        let found: Vec<_> = text
            .lines()
            .filter_map(crate::hardware::tools::source_line)
            .collect();
        assert_eq!(found.len(), expected.len());
        for ((before, path, line), (name, number)) in found.into_iter().zip(expected) {
            assert!(before.ends_with(name));
            assert_eq!((path, line), ("src/control.rs", number));
        }
    }

    /// Signals with a fault read, then a backtrace.
    fn file(path: &Path) -> Playback {
        let mut desk = demo_desk();
        let session = desk.active().work.session.local().clone();
        let request = Request {
            id: "motor.state".parse().unwrap(),
            selection: vec![],
            options: WatchOptions::new(100).binding("telemetry".parse().unwrap()),
            origin_json: None,
        };
        let capture = Capture::subscribe(&session, [request]).unwrap();
        for kind in [DiagnosticKind::Fault(faults()), core()] {
            let started_us = session.now_us().unwrap();
            session
                .publish_diagnostic(Diagnostic {
                    simulated: true,
                    started_us,
                    finished_us: Some(started_us),
                    kind,
                })
                .unwrap();
        }
        capture.write(path, NonZeroU64::new(16), || false).unwrap();
        Playback::open(path).unwrap()
    }

    #[test]
    fn captures_follow_the_playhead_until_one_is_chosen() {
        let dir = tempfile::tempdir().unwrap();
        let mut replay = file(&dir.path().join("core.mcap"));
        let end = replay.recording.duration_us();
        let all: Vec<_> = replay.recording.diagnostics().to_vec();
        assert_eq!(all.len(), 2);
        assert_eq!(
            [name(&all[0].kind), name(&all[1].kind)],
            ["Faults", "Backtrace"]
        );
        assert_eq!(replay.capture_at(end), Some(1));
        if let Some(before) = all[0].elapsed_us.checked_sub(1) {
            assert_eq!(replay.capture_at(before), None);
        }
        // Choosing one moves the charts to it, even if both share one time.
        replay.select_capture(0);
        let now = Instant::now();
        assert_eq!(replay.position(now), all[0].elapsed_us);
        assert_eq!(replay.capture_at(replay.position(now)), Some(0));
        replay.seek(end);
        assert_eq!(replay.capture_at(end), Some(1));
        replay.select_capture(9);
        assert_eq!(replay.position(now), end);
    }

    #[test]
    #[ignore = "requires a GPU adapter and system fonts"]
    fn native_controls_for_recorded_captures() {
        let dir = tempfile::tempdir().unwrap();
        let replay = file(&dir.path().join("core.mcap"));
        let mut desk =
            Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
        desk.media.files.push(replay);
        desk.media.selected = Some(0);
        let size = [1180, 780];
        let mut ui = crate::tests::rendered(desk, size.map(|n| n as f32));
        ui.window().set_theme(crate::view::themes().dark().clone());
        ui.settle();
        ui.click(Find::key("core-capture-1"));
        crate::tests::frame(&mut ui, "core-replay", size);
        assert!(ui.has(Find::key("core-report-1")));
        assert!(ui.has(Find::key("track-0")));
        ui.click(Find::key("core-capture-0"));
        assert!(ui.has(Find::key("core-report-0")));
        ui.click(Find::key("toggle-replay-core"));
        assert!(!ui.has(Find::key("replay-core")));
        assert!(!ui.has(Find::key("toggle-replay-tasks")));
        assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
    }
}
