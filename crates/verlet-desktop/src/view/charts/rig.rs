use super::*;
use crate::derived::End;
use crate::{
    Desk,
    rig::{
        self, AngleUnit, Channel, Evidence, Input, JOINTS, Reading, Role, Trust,
        scene::{ARM, Camera, Palette, Scene},
    },
};
use verlet_core::{ClockSource, Descriptor};
use web_time::Instant;

struct Pose {
    clock: Option<ClockSource>,
    at: Option<u64>,
    readings: [[Reading; 2]; JOINTS],
}

impl<'a> Board<'a> {
    fn rig_clock(self, raw: usize) -> Option<ClockSource> {
        match self {
            Self::Live(w) => w.row(raw).map(|r| r.clock),
            Self::Replay(p, _) => {
                let track = p.tracks.get(raw)?;
                Some(p.recording.streams()[track.stream].clock)
            }
        }
    }
    fn rig_input(self, raw: usize, at: Option<u64>) -> Option<Input> {
        match self {
            Self::Live(w) => {
                let r = w.row(raw)?;
                let data = r.visible();
                let end = at.map_or(0, |at| data.events.partition_point(|e| e.time_us() <= at));
                Some(Input {
                    clock: r.clock,
                    rate_hz: r.options.rate_hz,
                    event: end.checked_sub(1).map(|i| data.events[i].clone()),
                    ended: end == data.events.len()
                        && matches!(data.end, End::Stopped | End::Failed(_) | End::Drained),
                })
            }
            Self::Replay(p, _) => {
                let track = p.tracks.get(raw)?;
                let stream = &p.recording.streams()[track.stream];
                Some(Input {
                    clock: stream.clock,
                    rate_hz: stream.rate_hz,
                    event: at.and_then(|at| p.event_at(track, at)),
                    ended: false,
                })
            }
        }
    }
    fn pose(self) -> Pose {
        let rig = &self.charts().rig;
        let clock = rig.clock(|raw| self.rig_clock(raw));
        let at = clock.and_then(|c| self.selected_time(c));
        let read = |channel: &Channel| {
            let input = channel.signal.and_then(|raw| self.rig_input(raw, at));
            // With no clock there is no input either.
            channel.read(input.as_ref(), clock.unwrap_or(ClockSource::Host), at)
        };
        Pose {
            clock,
            at,
            readings: std::array::from_fn(|i| std::array::from_fn(|k| read(&rig.channels[i][k]))),
        }
    }
    fn rig_descriptor(self, raw: usize) -> &'a Descriptor {
        self.descriptor(super::SignalId::Raw(raw))
    }
    fn rig_candidates(self) -> Vec<usize> {
        let accepts = |raw: &usize| rig::accepts(self.rig_descriptor(*raw));
        match self {
            Self::Live(w) => w.rows.iter().map(|r| r.node).filter(accepts).collect(),
            Self::Replay(p, _) => (0..p.tracks.len()).filter(accepts).collect(),
        }
    }
    #[cfg(any(feature = "mock", test))]
    fn demo_available(self) -> bool {
        rig::demo::PRESETS.iter().all(|preset| match self {
            Self::Live(w) => !w.signals_at(preset.path).is_empty(),
            Self::Replay(p, _) => p.tracks.iter().any(|t| t.name == preset.path),
        })
    }
    #[cfg(any(feature = "mock", test))]
    fn demo_signals(self) -> Option<[usize; 6]> {
        let mut found = [0; 6];
        for (slot, preset) in found.iter_mut().zip(&rig::demo::PRESETS) {
            *slot = match self {
                Self::Live(w) => w.signal_slot(w.signals_at(preset.path).first()?)?,
                Self::Replay(p, _) => p.tracks.iter().position(|t| t.name == preset.path)?,
            };
        }
        Some(found)
    }
}
fn degrees(reading: &Reading) -> Option<String> {
    reading.angle.map(|a| format!("{:+.1}°", a.to_degrees()))
}
fn describe(reading: &Reading) -> String {
    [degrees(reading), reading.evidence.note()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
}
impl Desk {
    fn bind_joint(&mut self, joint: usize, role: Role, raw: usize) {
        let board = self.chart_board();
        let unit = board.rig_descriptor(raw).unit.clone();
        let clocks: Vec<_> = board
            .charts()
            .rig
            .channels
            .iter()
            .flatten()
            .filter_map(|c| c.signal)
            .chain([raw])
            .map(|i| (i, board.rig_clock(i)))
            .collect();
        let clock_of = |raw| clocks.iter().find(|(i, _)| *i == raw).and_then(|(_, c)| *c);
        let rig = &mut self.charts().rig;
        rig.error = rig.bind(joint, role, raw, unit.as_ref(), clock_of).err();
        if rig.error.is_none() {
            rig.query[role as usize].clear();
        }
    }
    #[cfg(any(feature = "mock", test))]
    fn bind_demo_arm(&mut self) {
        use rig::demo::{PRESETS, ROUTE};
        if self.media.selected.is_none() && self.chart_board().demo_available() {
            let work = &mut self.tabs[self.current].work;
            for preset in &PRESETS {
                work.slot_by_path(preset.path);
            }
        }
        let Some(signals) = self.chart_board().demo_signals() else {
            return;
        };
        if self.media.selected.is_none() {
            let available = crate::model::MAX_ROWS.saturating_sub(self.count());
            let tab = &mut self.tabs[self.current];
            let missing: Vec<_> = signals
                .into_iter()
                .filter(|&i| tab.work.row(i).is_none())
                .collect();
            if missing.len() > available {
                tab.work.charts.rig.error = Some(format!(
                    "Remove {} watches first",
                    missing.len() - available
                ));
                return;
            }
            let options = verlet_core::WatchOptions::new(100)
                .binding(ROUTE.parse().expect("valid demo route"));
            for index in missing {
                if let Err(e) = tab.work.watch(index, options.clone(), false, &self.pump) {
                    tab.work.charts.rig.error = Some(e);
                    return;
                }
            }
        }
        self.charts().rig.channels = Default::default();
        for (preset, raw) in PRESETS.iter().zip(signals) {
            self.bind_joint(preset.joint, preset.role, raw);
            let rig = &mut self.charts().rig;
            if rig.error.is_some() {
                return;
            }
            let channel = rig.channel(preset.joint, preset.role);
            channel.reversed = preset.reversed;
            channel.offset = preset.offset.into();
        }
    }
}
#[cfg(test)]
mod tests;

// RXUI03-STUB A page_rig
impl crate::Desk {
    pub(crate) fn page_rig(&self, ui: &mut rxui::Ui<'_, Self>) {
        ui.label("Rig · unavailable during migration");
    }
}
