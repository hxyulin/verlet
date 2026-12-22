//! The bounded record buffer of a trace that is still running.
use std::collections::{BTreeMap, VecDeque};
use verlet_recording::{
    TraceRecord, TraceTask,
    verlet_trace::{
        Kind,
        timeline::{Reducer, Timeline},
    },
};

/// Most task labels carried across a cut.
const MAX_LABELS: usize = 1024;

/// Keeps the newest records of a live trace and the reducer over them.
///
/// When the buffer exceeds its bound, the oldest half is dropped and the
/// rest is replayed into a new reducer. The replay starts as a late attach.
/// Labels of tasks that were still running at the cut are replayed first,
/// so a long-lived task keeps its name.
#[derive(Debug, Clone)]
pub struct Live {
    records: VecDeque<TraceRecord>,
    reducer: Reducer,
    /// The label of each task ID whose lifetime was open at the last cut.
    labels: BTreeMap<u32, TraceTask>,
    limit: usize,
    dropped: u64,
}

impl Live {
    /// A buffer of at most `limit` records, at least two.
    pub fn new(limit: usize) -> Self {
        Self {
            records: VecDeque::new(),
            reducer: Reducer::new(),
            labels: BTreeMap::new(),
            limit: limit.max(2),
            dropped: 0,
        }
    }

    /// Appends records in the order the target observed them.
    pub fn push(&mut self, records: impl IntoIterator<Item = TraceRecord>) {
        for record in records {
            feed(&mut self.reducer, &record);
            self.records.push_back(record);
            if self.records.len() > self.limit {
                self.cut();
            }
        }
    }

    fn cut(&mut self) {
        let drop = self.records.len() / 2;
        for record in self.records.drain(..drop) {
            match record {
                TraceRecord::Task(task) => {
                    if self.labels.len() < MAX_LABELS || self.labels.contains_key(&task.task) {
                        self.labels.insert(task.task, task);
                    }
                }
                TraceRecord::Event(event) => {
                    if let Kind::End(task) = event.kind {
                        self.labels.remove(&task);
                    }
                }
            }
        }
        self.dropped += drop as u64;
        self.reducer = Reducer::new();
        for label in self.labels.values() {
            self.reducer.info(label.info());
        }
        for record in &self.records {
            feed(&mut self.reducer, record);
        }
    }

    /// The lanes of the retained records.
    pub fn timeline(&self) -> Timeline {
        self.reducer.clone().finish()
    }

    /// Records in the buffer.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Records dropped to stay within the bound.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }
}

fn feed(reducer: &mut Reducer, record: &TraceRecord) {
    match record {
        TraceRecord::Event(event) => reducer.push(*event),
        TraceRecord::Task(task) => reducer.info(task.info()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::{
        Lanes,
        tests::{event, events, timeline},
    };

    #[test]
    fn an_unbounded_buffer_reduces_like_the_whole_trace() {
        let records = events();
        let mut live = Live::new(usize::MAX);
        // Batch boundaries do not matter.
        for batch in records.chunks(7) {
            live.push(batch.to_vec());
        }
        assert_eq!(live.len(), records.len());
        assert_eq!(live.dropped(), 0);
        assert_eq!(live.timeline(), timeline(&records));
    }

    #[test]
    fn the_buffer_stays_bounded_and_running_tasks_keep_their_names() {
        let records = events();
        let mut live = Live::new(40);
        let mut longest = 0;
        for record in records.iter().cloned() {
            live.push([record]);
            longest = longest.max(live.len());
        }
        assert_eq!(longest, 40);
        assert!(live.len() > 20 && live.len() <= 40);
        assert_eq!(live.dropped() as usize + live.len(), records.len());

        let lanes = Lanes::new(&live.timeline());
        // The retained tail reduces like a late attach to the same records.
        // Only the labels carried across the cuts differ.
        let tail = &records[live.dropped() as usize..];
        let unnamed = |mut timeline: Timeline| {
            for lane in &mut timeline.lanes {
                (lane.name, lane.period_us, lane.deadline_us) = (None, None, None);
            }
            timeline
        };
        assert_eq!(unnamed(live.timeline()), unnamed(timeline(tail)));
        let control = lanes.rows.iter().find(|r| r.task == 1).unwrap();
        assert_eq!(control.label(), "control");
        assert!(!control.lives[0].spawned);
        // The window starts where the kept records start.
        let first = tail.iter().find_map(|r| match r {
            TraceRecord::Event(e) => Some(e.time_us),
            TraceRecord::Task(_) => None,
        });
        assert_eq!(Some(lanes.start_us), first);
        assert_eq!(lanes.end_us, 9_370);
    }

    #[test]
    fn a_label_does_not_outlive_its_task_across_a_cut() {
        let label = |task: u32, name: &str| {
            TraceRecord::Task(TraceTask {
                task,
                name: name.into(),
                period_us: None,
                deadline_us: None,
            })
        };
        let at = |time, kind| TraceRecord::Event(event(time, 0, kind));
        let mut live = Live::new(4);
        live.push([
            at(0, Kind::Spawn(9)),
            label(9, "first"),
            at(1, Kind::End(9)),
            at(2, Kind::Ready(5)),
            // The fifth record drops the first two. The end still follows.
            at(3, Kind::PollBegin(5)),
            at(4, Kind::PollEnd(5)),
            // This cut drops the end, and with it the label.
            at(5, Kind::Ready(9)),
            at(6, Kind::PollBegin(9)),
            at(7, Kind::PollEnd(9)),
        ]);
        assert_eq!(live.dropped(), 6);
        let lanes = Lanes::new(&live.timeline());
        // The ID was reused by a task that never sent a label.
        let reused = lanes.rows.iter().find(|r| r.task == 9).unwrap();
        assert_eq!(reused.name, None);
    }
}
