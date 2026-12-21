//! Each group compiles against one raw timeline. Layout history shares the
//! immutable plans. The current tab alone owns the worker and result buffers.
use super::{ChartId, Charts, SignalId, Source};
use crate::{history::History, model::Snapshot, plot::Window};
use std::{
    collections::HashMap,
    sync::{Arc, mpsc},
    thread,
};
use verlet_core::{ClockSource, Descriptor, Unit};
use verlet_desktop::derived::Program;

pub struct Input<'a> {
    pub raw: usize,
    pub descriptor: &'a Descriptor,
    pub clock: ClockSource,
}

#[derive(Clone, Debug)]
pub struct Transform {
    pub name: String,
    pub expression: String,
}

#[derive(Debug, Clone)]
struct Definition {
    id: SignalId,
    key: String,
    transform: Transform,
    unit: Option<Unit>,
}

#[derive(Debug)]
pub(super) struct Group {
    pub(super) raw: usize,
    outputs: Vec<Definition>,
    program: Program,
}

impl Group {
    pub(super) fn ids(&self) -> impl Iterator<Item = SignalId> + '_ {
        self.outputs.iter().map(|d| d.id)
    }
}
impl PartialEq for Group {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}
impl Eq for Group {}

impl Charts {
    fn definition(&self, id: SignalId) -> Option<(&Group, &Definition)> {
        self.layout.groups.iter().find_map(|g| {
            g.outputs
                .iter()
                .find(|d| d.id == id)
                .map(|d| (g.as_ref(), d))
        })
    }

    pub fn driver(&self, id: SignalId) -> Option<usize> {
        match id {
            SignalId::Raw(i) => Some(i),
            SignalId::Missing(_) => None,
            SignalId::Derived(_) => self.definition(id).map(|(g, _)| g.raw),
        }
    }

    pub fn derived_ids(&self) -> impl Iterator<Item = SignalId> + '_ {
        self.layout
            .groups
            .iter()
            .flat_map(|g| g.outputs.iter().map(|d| d.id))
    }

    pub fn derived_name(&self, id: SignalId) -> Option<&str> {
        self.definition(id).map(|(_, d)| d.transform.name.as_str())
    }

    pub fn transform_id(&self, raw: usize, expression: &str) -> SignalId {
        self.layout
            .groups
            .iter()
            .find(|g| g.raw == raw)
            .and_then(|g| {
                g.outputs
                    .iter()
                    .find(|d| d.transform.expression == expression)
            })
            .map_or(SignalId::Derived(self.next_derived), |d| d.id)
    }

    pub fn formula_key(&self, id: SignalId) -> &str {
        self.definition(id).map_or("x", |(_, d)| d.key.as_str())
    }

    pub fn source_for(&self, id: SignalId, mut raw: Source) -> Source {
        if let Some((_, d)) = self.definition(id) {
            raw.id = d.id;
            raw.unit = d.unit.clone();
        }
        raw
    }

    // Compile the candidate before changing either the definition or the
    // receiving chart. A repeated preset places the same signal again.
    pub fn derive(
        &mut self,
        input: Input<'_>,
        transform: Transform,
        to: Option<ChartId>,
    ) -> Result<SignalId, String> {
        let previous = self.layout.groups.iter().find(|g| g.raw == input.raw);
        let mut outputs = previous.map_or_else(Vec::new, |g| g.outputs.clone());
        if let Some(d) = outputs
            .iter()
            .find(|d| d.transform.expression == transform.expression)
        {
            let source = Source {
                id: d.id,
                clock: input.clock,
                unit: d.unit.clone(),
            };
            self.edit(super::Edit::Place(source, to))?;
            return Ok(d.id);
        }
        if self.derived_ids().count() >= 32 {
            return Err("At most 32 derived signals per tab".into());
        }
        let id = SignalId::Derived(self.next_derived);
        let key = id.to_string();
        let formulas: Vec<_> = outputs
            .iter()
            .map(|d| (d.key.as_str(), d.transform.expression.as_str()))
            .chain([(key.as_str(), transform.expression.as_str())])
            .collect();
        let program =
            Program::compile(&[("x", input.descriptor)], &formulas).map_err(|e| e.to_string())?;
        let unit = program.output(&key).expect("compiled output").unit.clone();
        outputs.push(Definition {
            id,
            key,
            transform,
            unit: unit.clone(),
        });
        let before = self.layout.clone();
        self.layout.groups.retain(|g| g.raw != input.raw);
        self.layout.groups.push(Arc::new(Group {
            raw: input.raw,
            outputs,
            program,
        }));
        let result = self.place(
            Source {
                id,
                clock: input.clock,
                unit,
            },
            None,
            to,
        );
        self.finish_edit(before, result)?;
        self.next_derived += 1;
        Ok(id)
    }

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
                                Frame::Live(s) => Some((job.group.raw, s.clone())),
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
                    frame: source(group.raw),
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
        let (data, visible) = match job.frame {
            Frame::Live(data) => {
                let len = data.0.len();
                (data, 0..len)
            }
            Frame::Replay { projection, .. } => projection.read(),
        };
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
            .evaluate("x", &data.0, visible, &keys)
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
        charts::{Edit, Side},
        measure::{Metric, Stats},
    };
    use std::time::{Duration, Instant};
    use verlet_core::{Sample, ScalarType, Value, WatchEvent};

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

    fn input(desc: &Descriptor) -> Input<'_> {
        Input {
            raw: 0,
            descriptor: desc,
            clock: ClockSource::Target,
        }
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

    fn formula(expr: &str) -> Transform {
        Transform {
            name: expr.into(),
            expression: expr.into(),
        }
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
        let delta = charts
            .derive(input(&desc), formula("delta(x)"), Some(chart))
            .unwrap();
        assert_ne!(delta, SignalId::Raw(0));
        assert_eq!(charts.list()[0].traces[1].side, Side::Left);
        charts.edit(Edit::Toggle(chart, SignalId::Raw(0))).unwrap();
        assert!(!charts.visible(SignalId::Raw(0)));
        let mean = charts
            .derive(input(&desc), formula("moving_mean(float(d0), 50ms)"), None)
            .unwrap();
        let data = history(u64::MAX - 20);
        settle(&charts, &data);
        let result = charts.calculated(mean).unwrap();
        let stats = Stats::calculate(&result, [0, 190_000]);
        assert_eq!(
            (stats.valid, stats.warming, stats.missing, stats.invalid),
            (14, 6, 0, 0)
        );
        assert_eq!(stats.read(Metric::Mean), "1");
        assert_eq!(
            charts
                .derive(input(&desc), formula("delta(x)"), None)
                .unwrap(),
            delta
        );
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
        let id = charts.derive(input(&desc), formula("-x"), None).unwrap();
        let layout = charts.list().to_vec();
        assert!(
            charts
                .derive(input(&desc), formula("x + absent"), None)
                .is_err()
        );
        assert!(
            charts
                .derive(input(&desc), formula("abs(x)"), Some(ChartId(999)))
                .is_err()
        );
        assert_eq!(charts.list(), layout);
        assert_eq!(charts.derived_ids().collect::<Vec<_>>(), [id]);
        charts.undo();
        assert_eq!(charts.list().len(), 1);
        assert_eq!(charts.derived_ids().count(), 0);
    }

    #[test]
    fn replaced_snapshots_do_not_publish_an_obsolete_frame() {
        let (mut charts, desc) = book();
        let id = charts.derive(input(&desc), formula("-x"), None).unwrap();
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
