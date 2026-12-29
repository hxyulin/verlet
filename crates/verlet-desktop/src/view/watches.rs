//! A watch follows its signal slot, including when the table changes order.
use super::{Desk, Panel, Row, Tab, Ui, WatchAction, WatchEvent, rounded, status, style};
use crate::{
    charts::{Edit, SignalId},
    model::Index,
};
use rxui::{Align, Icon, ListValue, Role, theme as C};
use verlet_ui::{
    drag::{Origin, draggable},
    style::{dot, line, mono, panel, small},
};

const WATCH_LINE: f32 = 428.;
const LATEST: usize = 17;

pub(super) fn watch_icon(ui: &mut Ui<'_, Desk>, r: &Row) {
    let (mark, color) = if r.failure.is_some() {
        (Icon::CIRCLE_X, C::DANGER)
    } else if !r.running() {
        (Icon::SQUARE, C::TEXT_MUTED)
    } else if matches!(r.live.events.last(), Some(WatchEvent::Gap { .. })) {
        (Icon::TRIANGLE_ALERT, C::WARNING)
    } else {
        (*style::SIGNAL, C::TEXT_MUTED)
    };
    ui.icon(mark).color(color).width(14.).height(14.);
}
impl Desk {
    pub(super) fn watch_changed(&self) {
        if self
            .tabs
            .get(self.current)
            .is_some_and(|t| t.work.lesson.is_some())
        {
            self.guide_progress.update(|n| *n = n.wrapping_add(1));
        }
    }
    pub(crate) fn page_watches(&self, ui: &mut Ui<'_, Self>) {
        let Some(t) = self.tabs.get(self.current) else {
            return;
        };
        let id = t.panel_id();
        t.browse.watch_selection.set(t.selected);
        let scroll = t.panel_scroll(ui, "watch-list", &t.table, |t, h| t.table = h);
        let w = scroll.area_size()[0];
        let narrow = (w > 0. && w < WATCH_LINE).then_some(w);
        let trend = if w > 0. {
            ((w - 20.) * 0.08).clamp(0., 84.)
        } else {
            84.
        };
        let rows: Vec<_> = t.work.rows.iter().map(|r| r.node).collect();
        let list = ui.keep(("watches", id, &rows), || ListValue::from(rows.clone()));
        t.work.charts.trace_drag.watches(panel(ui).background(C::SURFACE).key("watch-drop")).show(|ui| {
            if rows.is_empty() {
                small(ui, "Drag a signal here or choose Watch in the Browser.").padding_x(10.).padding_y(8.);
            } else {
                line(ui).gap(6.).fill_width().height(26.).padding_left(10.).padding_right(22.).show(|ui| {
                    small(ui, "Signal");
                    small(ui, rows.len().to_string()).padding_x(5.).background(C::ROW_SELECTED_INACTIVE).radius(4.);
                    ui.spacer();
                    if narrow.is_some() {
                        small(ui, "Latest");
                    } else {
                        small(ui, "Trend")
                            .width(trend)
                            .tooltip("Latest samples over the plot time span. Each watch has its own scale.");
                        small(ui, "Latest").width(132.).padding_right(8.).text_align(Align::End);
                        small(ui, "State").width(76.);
                        ui.block().width(74.);
                    }
                });
            }
            ui.list(&list, if narrow.is_some() { 50. } else { 26. }, move |ui| {
                ui.part(move |d, index, ui| {
                    if let Some(t) = d.live_panel(id)
                        && let Some(r) = t.work.row(**index)
                    {
                        t.watch_row(ui, r, narrow, trend, d.media.job.as_ref().is_some_and(|j| j.holds(&t.work, r)));
                    }
                });
            })
            .fill()
            .bars(rxui::ScrollBars::Always)
            .scroll_handle(&scroll);
        });
    }
}
impl Tab {
    fn watch_row(
        &self,
        ui: &mut Ui<'_, Desk>,
        r: &Row,
        narrow: Option<f32>,
        trend: f32,
        recording: bool,
    ) {
        let idx = r.node;
        let node = &self.work.nodes[idx];
        let Some(signal) = &node.signal else { return };
        let desc = &signal.descriptor;
        let id = self.panel_id();
        let name = |ui: &mut Ui<'_, Desk>| {
            line(ui).fill_width().gap(5.).show(|ui| {
                if recording {
                    line(ui)
                        .width(14.)
                        .height(14.)
                        .justify(rxui::Justify::Center)
                        .key(format!("recorded-{idx}"))
                        .accessibility_role(Role::Image)
                        .accessibility_label("In the recording")
                        .tooltip("In the recording")
                        .show(|ui| {
                            dot(ui, C::DANGER);
                        });
                } else {
                    ui.icon(*style::SIGNAL)
                        .width(14.)
                        .height(14.)
                        .color(C::TEXT_MUTED);
                }
                let inspect = style::name_button(ui, signal.label.clone())
                    .fill_width()
                    .color(C::TEXT)
                    .key(format!("inspect-{idx}"))
                    .accessibility_label(format!("Inspect {}", node.path))
                    .accessibility_description(format!(
                        "{} · {} · {} Hz",
                        desc.ty, r.binding, r.options.rate_hz
                    ))
                    .tooltip(format!(
                        "{}\n{} · {} · {} Hz · {}",
                        node.path, desc.ty, r.binding, r.options.rate_hz, r.acquisition
                    ))
                    .on_click(move |d, cx| {
                        if d.live_panel(id).is_some() {
                            d.change_panels(|dock| dock.show(Panel::Browser));
                            let t = d.active();
                            t.show_symbols = false;
                            t.select(idx);
                            t.reveal_row(cx);
                            cx.notify();
                        }
                    });
                draggable(inspect, &signal.label, Origin::Row, move |d| {
                    d.active().signal_source(idx).map(|(_, s)| s)
                });
            });
        };
        let buttons = |ui: &mut Ui<'_, Desk>| {
            let visible = self.work.charts.visible(SignalId::Raw(idx));
            line(ui).width(74.).gap(1.).show(|ui| {
                ui.icon_button(
                    if visible { Icon::EYE } else { Icon::EYE_OFF },
                    format!(
                        "{} plot for {}",
                        if visible { "Hide" } else { "Show" },
                        node.path
                    ),
                )
                .min_width(0.)
                .width(22.)
                .height(22.)
                .key(format!("visible-{idx}"))
                .on_click(move |d, cx| {
                    if let Some(t) = d.live_panel(id)
                        && let Some(row) = t.work.row(idx)
                    {
                        let source = t.work.source(row);
                        d.edit_chart(Edit::ToggleSignal(source));
                        d.watch_changed();
                        cx.notify();
                    }
                });
                ui.icon_button(
                    if r.running() {
                        Icon::SQUARE
                    } else {
                        Icon::PLAY
                    },
                    format!(
                        "{} watch for {}",
                        if r.running() { "Stop" } else { "Restart" },
                        node.path
                    ),
                )
                .min_width(0.)
                .width(22.)
                .height(22.)
                .key(format!("stop-{idx}"))
                .disabled(!self.connected)
                .on_click(move |d, cx| {
                    let Some(row) = d.live_panel(id).and_then(|t| t.work.row(idx)) else {
                        return;
                    };
                    if row.running() {
                        d.request_watch_action(WatchAction::Stop(idx), cx);
                    } else {
                        d.active().select(idx);
                        d.watch(idx, false);
                    }
                    d.watch_changed();
                    cx.notify();
                });
                ui.icon_button(Icon::X, format!("Remove watch for {}", node.path))
                    .min_width(0.)
                    .width(22.)
                    .height(22.)
                    .key(format!("remove-{idx}"))
                    .on_click(move |d, cx| {
                        if d.live_panel(id).is_some() {
                            d.request_watch_action(WatchAction::Remove(idx), cx);
                            d.watch_changed();
                            cx.notify();
                        }
                    });
            });
        };
        let selected = ui.keep(("watch-selection", id, idx), || {
            self.browse.watch_selection.derive(move |s| *s == Some(idx))
        });
        let item = ui
            .column()
            .fill()
            .key(idx)
            .justify(rxui::Justify::Center)
            .accessibility_role(Role::Group)
            .accessibility_label(format!("Watch {}", node.path));
        let item = if selected.get() {
            item.background(C::ROW_SELECTED_INACTIVE).radius(4.)
        } else {
            item
        };
        item.show(|ui| {
            ui.block().fill_width().height(1.).background(C::DIVIDER);
            line(ui).fill_width().padding_x(10.).gap(6.).show(|ui| {
                name(ui);
                if narrow.is_none() {
                    ui.part(move |d, ui| {
                        if let Some(t) = d.live_panel(id)
                            && let Some(row) = t.work.row(idx)
                        {
                            t.watch_reading(ui, row, narrow, trend);
                        }
                    });
                }
                buttons(ui);
            });
            if narrow.is_some() {
                line(ui).fill_width().padding_x(10.).gap(6.).show(|ui| {
                    ui.part(move |d, ui| {
                        if let Some(t) = d.live_panel(id)
                            && let Some(row) = t.work.row(idx)
                        {
                            t.watch_reading(ui, row, narrow, trend);
                        }
                    });
                });
            }
        });
    }
    fn watch_reading(&self, ui: &mut Ui<'_, Desk>, r: &Row, narrow: Option<f32>, trend: f32) {
        r.revision.get();
        let idx: Index = r.node;
        let node = &self.work.nodes[idx];
        let Some(signal) = &node.signal else { return };
        let desc = &signal.descriptor;
        let sample = match r.live.events.last() {
            Some(WatchEvent::Sample(s)) => Some(&s.value),
            _ => None,
        };
        let value = sample.map_or_else(|| "—".into(), |v| desc.display_value(v));
        let fits = narrow.map_or(LATEST, |w| ((w - 20. - 76. - 6.) / 7.3) as usize);
        let short = if value.chars().count() > fits {
            let unit = desc
                .unit
                .as_ref()
                .map_or_else(String::new, |u| format!(" {u}"));
            sample.and_then(|v| rounded(v, &unit, fits))
        } else {
            None
        };
        let state = |ui: &mut Ui<'_, Desk>| {
            let cell = line(ui)
                .gap(5.)
                .key(format!("state-{idx}"))
                .tooltip(r.failure.clone().unwrap_or_else(|| status(r)));
            let cell = if narrow.is_none() {
                cell.width(76.)
            } else {
                cell
            };
            cell.show(|ui| {
                if r.failure.is_some() {
                    watch_icon(ui, r);
                    small(ui, "Failed").color(C::DANGER);
                } else if !r.running() {
                    watch_icon(ui, r);
                    small(ui, "Stopped");
                } else {
                    match r.live.events.last() {
                        Some(WatchEvent::Gap { count, .. }) => {
                            watch_icon(ui, r);
                            small(ui, format!("Gap ×{count}"))
                                .color(C::WARNING)
                                .ellipsis(rxui::Ellipsis::End);
                        }
                        Some(_) if !self.connected => {
                            dot(ui, C::TEXT_MUTED);
                            small(ui, "No link");
                        }
                        Some(_) => {
                            dot(ui, C::SUCCESS)
                                .accessibility_role(Role::Image)
                                .accessibility_label("Live");
                        }
                        None => {
                            dot(ui, C::TEXT_MUTED);
                            small(ui, "Waiting");
                        }
                    }
                }
            });
        };
        if narrow.is_some() {
            state(ui);
        } else {
            crate::plot::trend(ui, &r.live, self.work.span, C::TEXT_MUTED, C::WARNING).width(trend);
        }
        let latest = mono(ui, short.unwrap_or_else(|| value.clone()))
            .key(format!("latest-{idx}"))
            .accessibility_label(format!("Latest value for {}", node.path))
            .text_align(Align::End);
        let latest = if narrow.is_some() {
            latest.fill_width()
        } else {
            latest.width(132.).padding_right(8.)
        };
        if value.chars().count() > fits {
            latest.ellipsis(rxui::Ellipsis::End).tooltip(value);
        } else {
            latest.selectable();
        }
        if narrow.is_none() {
            state(ui);
        }
    }
}
