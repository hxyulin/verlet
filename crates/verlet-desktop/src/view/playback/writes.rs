//! Parameter writes that the recording holds. Every time is the host's: the
//! file never says when the target applied a value.
use super::*;
use rxui::{
    CustomElement, ElementInfo, FontWeight, UiError,
    drawing::{PaintSession, Rect, ShapeDraw},
};
use verlet_recording::{Change, ChangeKind, Outcome};
use verlet_ui::plot::Color;

/// Ticks above the scrubber, from 0 at its start to 1 at its end.
#[derive(PartialEq)]
struct Marks(Vec<f32>, Color);

impl CustomElement for Marks {
    type State = ();

    fn measure_eq(&self, _: &Self) -> bool {
        true
    }

    fn paint(
        &self,
        _: &(),
        element: &ElementInfo<'_>,
        paint: &mut PaintSession<'_, '_>,
    ) -> Result<(), UiError> {
        let b = element.content_bounds;
        for at in &self.0 {
            let tick = Rect::new(b.x + at * (b.width - 2.), b.y, 2., b.height);
            paint.draw_shape(ShapeDraw::rect(tick, self.1))?;
        }
        Ok(())
    }
}

fn outcome(outcome: &Outcome) -> (String, C) {
    match outcome {
        Outcome::Acknowledged => ("Acknowledged".into(), C::TextMuted),
        Outcome::Rejected(reason) => (format!("Rejected. {reason}"), C::Danger),
        Outcome::Unknown(reason) => (format!("Outcome unknown. {reason}"), C::Warning),
    }
}

impl Playback {
    pub(super) fn write_marks(&self, cx: Ui<'_, '_>) -> Option<Element> {
        let duration = self.recording.duration_us().max(1) as f32;
        let marks: Vec<_> = self
            .recording
            .changes()
            .iter()
            .map(|c| (c.elapsed_us as f32 / duration).clamp(0., 1.))
            .collect();
        (!marks.is_empty()).then(|| {
            rxui::custom(Marks(marks, cx.theme().color(C::Focus)))
                .key("write-marks")
                .fill_width()
                // The slider keeps its ends free for half of its handle.
                .padding_x(7.)
                .height(5.)
                .accessibility_hidden(true)
        })
    }

    pub(super) fn writes(&self, cx: Ui<'_, '_>, pos: u64) -> Element {
        let changes = self.recording.changes();
        // The last write that the playhead has passed.
        let current = changes.iter().rposition(|c| c.elapsed_us <= pos);
        let mut list = grow(column().fill_width().scroll_y());
        for (i, change) in changes.iter().enumerate() {
            list = list.child(self.write(cx, i, change, current == Some(i)));
        }
        panel()
            .background(C::Surface)
            .child(
                small("Recorded writes")
                    .font_weight(FontWeight::SEMIBOLD)
                    .padding(12.)
                    .flex_shrink(0.),
            )
            .child(list)
    }

    fn write(&self, cx: Ui<'_, '_>, i: usize, change: &Change, current: bool) -> Element {
        let at = change.elapsed_us;
        let time = format!("{} s", seconds(at));
        let ChangeKind::Write(write) = &change.kind else {
            let ChangeKind::Missed { count: n } = change.kind else {
                return column();
            };
            return line()
                .fill_width()
                .flex_shrink(0.)
                .padding_x(12.)
                .padding_y(6.)
                .child(grow(
                    small(format!("{} not recorded", count(n, "write"))).color(C::Warning),
                ))
                .child(mono(time).color(C::TextMuted));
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
            ("Verified".to_owned(), C::Success)
        } else {
            (word, color)
        };
        let mut body = column()
            .fill_width()
            .gap(3.)
            .child(
                line()
                    .fill_width()
                    .child(grow(
                        label(write.id.to_string())
                            .font_size(12.5)
                            .text_overflow(TextOverflow::Ellipsis),
                    ))
                    .child(mono(time.clone()).color(C::TextMuted).flex_shrink(0.)),
            )
            .child(
                line()
                    .fill_width()
                    .child(grow(
                        mono(value.clone()).text_overflow(TextOverflow::Ellipsis),
                    ))
                    .child(
                        small(word.clone())
                            .color(color)
                            .max_width(140.)
                            .text_overflow(TextOverflow::Ellipsis),
                    ),
            );
        for text in &detail {
            body = body.child(small(text.clone()).color(C::Warning));
        }
        let button = row_button(if detail.is_empty() { 48. } else { 66. }, body)
            .key(format!("write-{i}"))
            .fill_width()
            .flex_shrink(0.)
            .padding_x(12.)
            .radius(0.)
            .background(if current {
                C::RowSelectedInactive
            } else {
                C::Surface
            })
            .accessibility_label(format!("{} {value}, {word}, at {time}", write.id))
            .on_click(cx.listener(move |app, _, _| app.playback().seek(at)));
        rxui::tooltip(
            cx,
            button,
            format!("{}\n{value}\n{word}\nSent at {time}, host clock", write.id),
        )
        .into_element()
    }
}
