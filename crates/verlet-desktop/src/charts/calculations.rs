//! Chart evaluation jobs share the immutable plans in the tab's undo history.
use super::{Charts, SignalId, formulas::Group};
use crate::{history::History, model::Snapshot, plot::Window};
use std::{
    collections::HashMap,
    sync::{Arc, mpsc},
    thread,
};
impl Charts {
    pub fn invalidate(&mut self) {
        let cache = self.cache.get_mut();
        cache.ready.clear();
        cache.live.clear();
        cache.error = None;
        cache.sent.clear();
        if cache.running {
            cache.discard = true;
        }
    }

    pub fn display_input(&self, raw: usize) -> Option<Snapshot> {
        self.cache.borrow().live.get(&raw).cloned()
    }

    pub fn calculated(&self, id: SignalId) -> Option<History> {
        self.cache.borrow().ready.get(&id).cloned()
    }

    pub fn calculation_error(&self) -> Option<String> {
        self.cache.borrow().error.clone()
    }

    // Called once per frame. While a calculation is running, incoming updates
    // replace the source snapshot naturally. Never enqueue a backlog of frames.
    pub fn prepare(&self, mut source: impl FnMut(usize) -> Frame) -> bool {
        let mut cache = self.cache.borrow_mut();
        if let Some(worker) = cache.worker.as_ref()
            && cache.running
        {
            match worker.results.try_recv() {
                Ok(results) => {
                    cache.running = false;
                    if cache.discard {
                        cache.discard = false;
                    } else {
                        cache.live = cache
                            .sent
                            .iter()
                            .filter_map(|job| match &job.frame {
                                Frame::Live(s) => Some((job.group.raw.raw()?, s.clone())),
                                Frame::Replay { .. } => None,
                            })
                            .collect();
                        match results {
                            Ok(values) => {
                                cache.ready = values;
                                cache.error = None;
                            }
                            Err(message) => {
                                cache.ready.clear();
                                cache.error = Some(message);
                            }
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty) => return true,
                Err(mpsc::TryRecvError::Disconnected) => {
                    cache.running = false;
                    cache.worker = None;
                    cache.error = Some("Calculation worker stopped".into());
                    return false;
                }
            }
        }
        let jobs: Vec<_> = self
            .layout
            .groups
            .iter()
            .filter_map(|group| {
                let outputs: Vec<_> = group
                    .outputs
                    .iter()
                    .filter(|d| self.visible(d.id))
                    .map(|d| d.id)
                    .collect();
                if outputs.is_empty() {
                    return None;
                }
                Some(Job {
                    group: group.clone(),
                    frame: source(group.raw.raw()?),
                    outputs,
                })
            })
            .collect();
        if jobs.is_empty() {
            if cache.worker.is_some() {
                *cache = Cache::default();
            }
            return false;
        }
        if jobs == cache.sent {
            return false;
        }
        if cache.worker.is_none() {
            match Worker::new() {
                Ok(worker) => cache.worker = Some(worker),
                Err(e) => {
                    cache.error = Some(e.to_string());
                    return false;
                }
            }
        }
        if cache
            .worker
            .as_ref()
            .expect("started")
            .requests
            .send(jobs.clone())
            .is_err()
        {
            cache.error = Some("Calculation worker stopped".into());
            cache.worker = None;
            return false;
        }
        cache.sent = jobs;
        cache.running = true;
        true
    }
}

#[derive(Clone)]
pub enum Frame {
    Live(Snapshot),
    Replay {
        window: Window,
        projection: crate::media::Projection,
    },
}

impl Frame {
    pub fn read(self) -> (Snapshot, std::ops::Range<usize>) {
        match self {
            Self::Live(data) => {
                let len = data.0.len();
                (data, 0..len)
            }
            Self::Replay { projection, .. } => projection.read(),
        }
    }
}

impl PartialEq for Frame {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Live(a), Self::Live(b)) => Arc::ptr_eq(&a.0, &b.0),
            (Self::Replay { window: a, .. }, Self::Replay { window: b, .. }) => a == b,
            _ => false,
        }
    }
}

#[derive(Clone, PartialEq)]
struct Job {
    group: Arc<Group>,
    frame: Frame,
    outputs: Vec<SignalId>,
}

type Results = Result<HashMap<SignalId, History>, String>;

fn calculate(jobs: Vec<Job>) -> Results {
    let mut results = HashMap::new();
    for job in jobs {
        let (data, visible) = job.frame.read();
        let selected: Vec<_> = job
            .group
            .outputs
            .iter()
            .filter(|d| job.outputs.contains(&d.id))
            .collect();
        let keys: Vec<_> = selected.iter().map(|d| d.key.as_str()).collect();
        let values = job
            .group
            .program
            .evaluate(&job.group.input, &data.0, visible, &keys)
            .map_err(|e| e.to_string())?;
        for d in selected {
            results.insert(d.id, History::Derived(values[&d.key].clone()));
        }
    }
    Ok(results)
}

#[derive(Default)]
pub(super) struct Cache {
    ready: HashMap<SignalId, History>,
    live: HashMap<usize, Snapshot>,
    discard: bool,
    sent: Vec<Job>,
    running: bool,
    worker: Option<Worker>,
    error: Option<String>,
}

struct Worker {
    requests: mpsc::Sender<Vec<Job>>,
    results: mpsc::Receiver<Results>,
}

impl Worker {
    fn new() -> std::io::Result<Self> {
        let (requests, rx) = mpsc::channel();
        let (tx, results) = mpsc::channel();
        thread::Builder::new()
            .name("verlet-formulas".into())
            .spawn(move || {
                while let Ok(jobs) = rx.recv() {
                    if tx.send(calculate(jobs)).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self { requests, results })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        charts::{ChartId, Definition, Edit, Input, Inputs, Side, Source},
        measure::{Metric, Stats},
    };
    use std::time::{Duration, Instant};
    use verlet_core::{ClockSource, Descriptor, Sample, ScalarType, Unit, Value, WatchEvent};

    fn history(start: u64) -> Snapshot {
        Snapshot(
            (0..20)
                .map(|i| {
                    WatchEvent::Sample(Sample {
                        sequence: i,
                        time_us: i * 10_000,
                        value: Value::U64(start + i),
                    })
                })
                .collect(),
        )
    }

    fn derive(
        charts: &mut Charts,
        desc: &Descriptor,
        expr: &str,
        to: Option<ChartId>,
    ) -> Result<SignalId, String> {
        let inputs = Inputs::from([(
            "x".into(),
            Input {
                id: SignalId::Raw(0),
                descriptor: desc.clone(),
                clock: ClockSource::Target,
            },
        )]);
        let id = charts.next_formula();
        let plan = charts.propose(
            &inputs,
            Definition {
                id,
                key: id.to_string(),
                expression: expr.into(),
            },
        )?;
        charts.apply_formula(plan, &id.to_string(), to)?;
        Ok(id)
    }

    fn book() -> (Charts, Descriptor) {
        let desc = Descriptor::scalar(ScalarType::U64).with_unit(Unit::Count);
        let charts = Charts::new([Source {
            id: SignalId::Raw(0),
            clock: ClockSource::Target,
            unit: desc.unit.clone(),
        }]);
        (charts, desc)
    }

    fn settle(charts: &Charts, data: &Snapshot) {
        let start = Instant::now();
        while charts.prepare(|_| Frame::Live(data.clone())) {
            assert!(start.elapsed() < Duration::from_secs(3));
            thread::yield_now();
        }
        assert_eq!(charts.calculation_error(), None);
    }

    #[test]
    fn placement_reuses_hidden_driver_and_undo_cannot_restore_a_removed_watch() {
        let (mut charts, desc) = book();
        let chart = charts.list()[0].id;
        let delta = derive(&mut charts, &desc, "delta(x)", Some(chart)).unwrap();
        assert_ne!(delta, SignalId::Raw(0));
        assert_eq!(charts.list()[0].traces[1].side, Side::Left);
        charts.edit(Edit::Toggle(chart, SignalId::Raw(0))).unwrap();
        assert!(!charts.visible(SignalId::Raw(0)));
        let mean = derive(&mut charts, &desc, "moving_mean(float(d0), 50ms)", None).unwrap();
        let data = history(u64::MAX - 20);
        settle(&charts, &data);
        let result = charts.calculated(mean).unwrap();
        let stats = Stats::calculate(&result, [0, 190_000]);
        assert_eq!(
            (stats.valid, stats.warming, stats.missing, stats.invalid),
            (14, 6, 0, 0)
        );
        assert_eq!(stats.read(Metric::Mean), "1");
        charts
            .edit(Edit::Place(
                Source {
                    id: delta,
                    clock: ClockSource::Target,
                    unit: desc.unit.clone(),
                },
                None,
            ))
            .unwrap();
        assert_eq!(charts.derived_ids().count(), 2);
        settle(&charts, &data);
        assert!(result == charts.calculated(mean).unwrap());
        charts
            .validate_clock(SignalId::Raw(0), ClockSource::Host)
            .unwrap();
        charts.rebind(SignalId::Raw(0), ClockSource::Host);
        assert!(charts.list().iter().all(|c| c.clock == ClockSource::Host));
        charts.edit(Edit::Duplicate(chart)).unwrap();
        charts.forget(SignalId::Raw(0));
        charts.undo();
        assert!(charts.list().is_empty());
        assert_eq!(charts.derived_ids().count(), 0);
        assert!(charts.calculated(delta).is_none());
    }

    #[test]
    fn invalid_definition_or_placement_leaves_the_previous_graph_undoable() {
        let (mut charts, desc) = book();
        let id = derive(&mut charts, &desc, "-x", None).unwrap();
        let layout = charts.list().to_vec();
        assert!(derive(&mut charts, &desc, "x + absent", None).is_err());
        assert!(derive(&mut charts, &desc, "abs(x)", Some(ChartId(999))).is_err());
        assert_eq!(charts.list(), layout);
        assert_eq!(charts.derived_ids().collect::<Vec<_>>(), [id]);
        charts.undo();
        assert_eq!(charts.list().len(), 1);
        assert_eq!(charts.derived_ids().count(), 0);
    }

    #[test]
    fn replaced_snapshots_do_not_publish_an_obsolete_frame() {
        let (mut charts, desc) = book();
        let id = derive(&mut charts, &desc, "-x", None).unwrap();
        let old = history(1);
        assert!(charts.prepare(|_| Frame::Live(old.clone())));
        charts.invalidate();
        let current = history(1000);
        let start = Instant::now();
        while charts.prepare(|_| Frame::Live(current.clone())) {
            assert!(charts.calculated(id).is_none());
            assert!(start.elapsed() < Duration::from_secs(3));
            thread::yield_now();
        }
        let data = charts.calculated(id).unwrap();
        assert_eq!(
            Stats::calculate(&data, [0, 190_000]).read(Metric::Max),
            "-1000"
        );
        assert!(Arc::ptr_eq(&charts.display_input(0).unwrap().0, &current.0));
    }
}
