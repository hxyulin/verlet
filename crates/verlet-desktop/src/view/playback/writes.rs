//! The recorder only knows the time a write was sent on the host.
use super::*;
use verlet_recording::{Change, ChangeKind, Outcome};
use verlet_ui::style::count;
impl Desk {
    pub(crate) fn page_replay_writes(&self, ui: &mut Ui<'_, Self>) {
        let Some(p) = self.replay_file() else { return };
        panel(ui).background(C::SURFACE).show(|ui| {
            small(ui, "Recorded writes").font_weight(600).padding(12.);
            ui.scroll().fill().show(|ui| {
                ui.column().fill_width().show(|ui| {
                    for (i, change) in p.recording.changes().iter().enumerate() {
                        p.write(ui, i, change);
                    }
                });
            });
        });
    }
}

fn outcome(outcome: &Outcome) -> (String, rxui::Color) {
    match outcome {
        Outcome::Acknowledged => ("Acknowledged".into(), C::TEXT_MUTED),
        Outcome::Rejected(reason) => (format!("Rejected. {reason}"), C::DANGER),
        Outcome::Unknown(reason) => (format!("Outcome unknown. {reason}"), C::WARNING),
    }
}
impl Playback {
    pub(super) fn write_marks(&self, ui: &mut Ui<'_, Desk>) {
        if self.recording.changes().is_empty() {
            return;
        }
        ui.canvas(|d, canvas| {
            let Some(p) = d.replay_file() else { return };
            let duration = p.recording.duration_us().max(1) as f32;
            let [width, height] = canvas.size();
            for c in p.recording.changes() {
                let at = (c.elapsed_us as f32 / duration).clamp(0., 1.);
                canvas.fill_rect([at * (width - 2.), 0., 2., height], 0., C::FOCUS);
            }
        })
        .key("write-marks")
        .fill_width()
        .padding_x(7.)
        .height(5.)
        .accessibility_hidden(true);
    }
    fn write(&self, ui: &mut Ui<'_, Desk>, i: usize, change: &Change) {
        let at = change.elapsed_us;
        let time = format!("{} s", seconds(at));
        let ChangeKind::Write(write) = &change.kind else {
            if let ChangeKind::Missed { count: n } = change.kind {
                line(ui)
                    .fill_width()
                    .padding_x(12.)
                    .padding_y(6.)
                    .show(|ui| {
                        small(ui, format!("{} not recorded", count(n, "write")))
                            .color(C::WARNING)
                            .fill_width();
                        mono(ui, time).color(C::TEXT_MUTED);
                    });
            }
            return;
        };
        let unit = write
            .descriptor
            .unit
            .as_ref()
            .map_or_else(String::new, |u| format!(" {u}"));
        let mut detail = Vec::new();
        let value = match &write.checked {
            Some(checked) => {
                if let Some(Err((code, message))) = &checked.readback {
                    detail.push(format!("Readback failed. {message} ({code})"));
                }
                format!("{} → {}{unit}", checked.before.value, write.value)
            }
            None => format!("→ {}{unit}", write.value),
        };
        let (word, color) = outcome(&write.outcome);
        let verified = write.checked.as_ref().is_some_and(
            |c| matches!(&c.readback, Some(Ok(read)) if read.value.identical(&write.value)),
        );
        let (word, color) = if verified {
            ("Verified".to_owned(), C::SUCCESS)
        } else {
            (word, color)
        };
        let next = self.recording.changes().get(i + 1).map(|c| c.elapsed_us);
        let bg = self.frame.derive(move |&pos| {
            if pos >= at && next.is_none_or(|n| pos < n) {
                C::ROW_SELECTED_INACTIVE
            } else {
                C::SURFACE
            }
        });
        row_button(ui, if detail.is_empty() { 48. } else { 66. })
            .key(format!("write-{i}"))
            .fill_width()
            .padding_x(12.)
            .radius(0.)
            .background(bg)
            .accessibility_label(format!("{} {value}, {word}, at {time}", write.id))
            .tooltip(format!(
                "{}\n{value}\n{word}\nSent at {time}, host clock",
                write.id
            ))
            .on_click(move |d, cx| {
                d.playback().seek(at);
                cx.notify();
            })
            .show(|ui| {
                ui.column().fill_width().gap(3.).show(|ui| {
                    line(ui).fill_width().show(|ui| {
                        ui.label(write.id.to_string())
                            .font_size(12.5)
                            .ellipsis(Ellipsis::End)
                            .fill_width();
                        mono(ui, time).color(C::TEXT_MUTED);
                    });
                    line(ui).fill_width().show(|ui| {
                        mono(ui, value).ellipsis(Ellipsis::End).fill_width();
                        small(ui, word)
                            .color(color)
                            .max_width(140.)
                            .ellipsis(Ellipsis::End);
                    });
                    for text in detail {
                        small(ui, text).color(C::WARNING);
                    }
                });
            });
    }
}
