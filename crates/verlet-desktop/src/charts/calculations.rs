//! Chart evaluation jobs share the immutable plans in the tab's undo history.
use super::{Charts, Plan, SignalId};
use crate::derived::{self, Domain, Program};
use crate::{
    history::{Calculated, History},
    model::Snapshot,
};
use indexmap::IndexMap;
#[cfg(not(target_family = "wasm"))]
use std::thread;
use std::{
    collections::HashMap,
    sync::{Arc, mpsc},
};
impl Charts {
    pub fn invalidate(&mut self) {
        self.cache.get_mut().clear_results();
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

    pub fn incomplete(&self, id: SignalId) -> u64 {
        self.cache
            .borrow()
            .incomplete
            .get(&id)
            .copied()
            .unwrap_or_default()
    }

    // At most one batch in flight. Publish all its raw and derived data together,
    // then catch up directly to the latest histories without queuing UI frames.
    pub fn prepare(&self, mut source: impl FnMut(usize) -> Frame) -> bool {
        let mut cache = self.cache.borrow_mut();
        let finished = if cache.running {
            match cache.worker.as_ref().unwrap().results.try_recv() {
                Ok(result) => {
                    cache.running = false;
                    Some(result)
                }
                Err(mpsc::TryRecvError::Empty) => return true,
                Err(mpsc::TryRecvError::Disconnected) => {
                    *cache = Cache::default();
                    cache.error = Some("Calculation worker stopped".into());
                    return false;
                }
            }
        } else {
            None
        };
        let Some(plan) = &self.layout.plan else {
            return false;
        };
        let mut batch = Batch::default();
        for d in self
            .definitions()
            .filter(|d| self.visible(d.id) && self.missing(d.id).is_none())
        {
            batch
                .add(plan, &d.key, &mut source)
                .expect("resolved inputs");
        }
        if batch.outputs.is_empty() {
            *cache = Cache::default();
            return false;
        }
        // New samples can arrive faster than we render. Publish a coherent
        // older batch only while it still refers to the same bindings.
        if let Some(sent) = &cache.sent {
            if sent.replaced_by(&batch) {
                cache.clear_results();
            } else if let Some(result) = finished {
                cache.publish(self, result);
            }
        }
        if cache.sent.as_ref() == Some(&batch) {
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
        let program = plan.program.clone();
        let worker = cache.worker.as_ref().unwrap();
        if !worker.submit(program, batch.clone()) {
            cache.error = Some("Calculation worker stopped".into());
            cache.worker = None;
            return false;
        }
        cache.sent = Some(batch);
        cache.running = true;
        true
    }
}

#[derive(Clone, PartialEq)]
pub enum Frame {
    Live(Domain, Snapshot),
    Replay(crate::media::Projection),
}

impl Frame {
    fn read(&self) -> (Domain, Snapshot, std::ops::Range<usize>) {
        match self {
            Self::Live(domain, data) => (*domain, data.clone(), 0..data.events.len()),
            Self::Replay(projection) => {
                let (data, range) = projection.read();
                (projection.domain, data, range)
            }
        }
    }
}

#[derive(Clone, Default, PartialEq)]
pub struct Batch {
    inputs: IndexMap<String, (usize, Frame)>,
    outputs: IndexMap<String, SignalId>,
}

impl Plan {
    pub fn preview_batch(
        &self,
        key: &str,
        mut source: impl FnMut(usize) -> Frame,
    ) -> Result<Batch, String> {
        let mut batch = Batch::default();
        batch.add(self, key, &mut source)?;
        Ok(batch)
    }
}

type Results = Result<HashMap<SignalId, History>, String>;
type Samples = IndexMap<String, (Domain, Snapshot, std::ops::Range<usize>)>;

impl Batch {
    fn replaced_by(&self, current: &Self) -> bool {
        self.inputs.iter().any(|(key, (id, old))| {
            let Some((next, new)) = current.inputs.get(key) else {
                return false;
            };
            id != next
                || match (old, new) {
                    (Frame::Live(a, x), Frame::Live(b, y)) => {
                        a != b || !Arc::ptr_eq(&x.generation, &y.generation)
                    }
                    (Frame::Replay(x), Frame::Replay(y)) => x.domain != y.domain,
                    _ => true,
                }
        })
    }

    fn add(
        &mut self,
        plan: &Plan,
        key: &str,
        source: &mut impl FnMut(usize) -> Frame,
    ) -> Result<(), String> {
        for (name, id) in plan.inputs_for(key) {
            let raw = id
                .raw()
                .ok_or_else(|| format!("{name} unavailable. Rebind to preview."))?;
            self.inputs
                .entry(name.to_owned())
                .or_insert_with(|| (raw, source(raw)));
        }
        self.outputs.insert(key.to_owned(), plan.sources[key].id);
        Ok(())
    }

    // Projection and evaluation both run on the worker, including for previews.
    fn read(&self) -> Samples {
        self.inputs
            .iter()
            .map(|(key, (_, frame))| (key.clone(), frame.read()))
            .collect()
    }

    fn calculate(&self, program: &Program, data: &Samples) -> Results {
        let snapshots: Vec<_> = data
            .iter()
            .map(|(key, (domain, snapshot, visible))| {
                (
                    key.as_str(),
                    derived::Snapshot {
                        domain: *domain,
                        events: &snapshot.events,
                        visible: visible.clone(),
                        before_us: snapshot.before_us,
                        end: snapshot.end.clone(),
                    },
                )
            })
            .collect();
        let keys: Vec<_> = self.outputs.keys().map(String::as_str).collect();
        let values = program
            .evaluate_batch(&snapshots, &keys)
            .map_err(|e| e.to_string())?;
        Ok(values
            .into_iter()
            .map(|(key, series)| {
                let inputs = series
                    .matches
                    .iter()
                    .map(|m| (m.input.clone(), data[m.input.as_ref()].1.events.clone()))
                    .collect();
                (
                    self.outputs[&key],
                    History::Derived(Arc::new(Calculated { series, inputs })),
                )
            })
            .collect())
    }

    pub fn preview(
        &self,
        program: &Program,
        driver: &str,
    ) -> Result<(Snapshot, std::ops::Range<usize>, History), String> {
        let data = self.read();
        let result = self.calculate(program, &data)?;
        let (_, raw, range) = &data[driver];
        Ok((
            raw.clone(),
            range.clone(),
            result.into_values().next().expect("one preview output"),
        ))
    }
}

#[derive(Default)]
pub(super) struct Cache {
    ready: HashMap<SignalId, History>,
    live: HashMap<usize, Snapshot>,
    incomplete: HashMap<SignalId, u64>,
    sent: Option<Batch>,
    running: bool,
    worker: Option<Worker>,
    error: Option<String>,
}

impl Cache {
    fn clear_results(&mut self) {
        self.ready.clear();
        self.live.clear();
        self.error = None;
        self.sent = None;
        self.incomplete.clear();
    }

    fn publish(&mut self, charts: &Charts, result: Results) {
        let batch = self.sent.as_ref().unwrap();
        let live: HashMap<_, _> = batch
            .inputs
            .values()
            .filter_map(|(raw, frame)| match frame {
                Frame::Live(_, s) => Some((*raw, s.clone())),
                Frame::Replay(_) => None,
            })
            .collect();
        // A gap can span many sequence numbers. Count evicted *positions*
        // using the reader's observation offset, never the source sequence.
        for (&id, history) in &self.ready {
            let History::Derived(calculated) = history else {
                continue;
            };
            let series = &calculated.series;
            if series.pending == 0 {
                continue;
            }
            let Some(driver) = charts.driver(id) else {
                continue;
            };
            if let (Some(old), Some(new)) = (self.live.get(&driver), live.get(&driver))
                && Arc::ptr_eq(&old.generation, &new.generation)
            {
                let first = new.total - new.events.len() as u64;
                let pending = series.pending as u64;
                let lost = first.saturating_sub(old.total - pending).min(pending);
                *self.incomplete.entry(id).or_default() += lost;
            }
        }
        self.live = live;
        match result {
            Ok(values) => {
                self.ready = values;
                self.error = None;
            }
            Err(message) => {
                self.ready.clear();
                self.error = Some(message);
            }
        }
    }
}

/// A browser build has no second thread. It calculates each batch at once.
#[cfg(target_family = "wasm")]
struct Worker {
    finished: mpsc::Sender<Results>,
    results: mpsc::Receiver<Results>,
}

#[cfg(target_family = "wasm")]
impl Worker {
    fn new() -> std::io::Result<Self> {
        let (finished, results) = mpsc::channel();
        Ok(Self { finished, results })
    }

    fn submit(&self, program: Arc<Program>, batch: Batch) -> bool {
        let result = batch.calculate(&program, &batch.read());
        self.finished.send(result).is_ok()
    }
}

#[cfg(not(target_family = "wasm"))]
struct Worker {
    requests: mpsc::Sender<(Arc<Program>, Batch)>,
    results: mpsc::Receiver<Results>,
}

#[cfg(not(target_family = "wasm"))]
impl Worker {
    fn new() -> std::io::Result<Self> {
        let (requests, rx) = mpsc::channel::<(Arc<Program>, Batch)>();
        let (tx, results) = mpsc::channel();
        thread::Builder::new()
            .name("verlet-formulas".into())
            .spawn(move || {
                while let Ok((program, batch)) = rx.recv() {
                    if tx.send(batch.calculate(&program, &batch.read())).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self { requests, results })
    }

    fn submit(&self, program: Arc<Program>, batch: Batch) -> bool {
        self.requests.send((program, batch)).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        charts::{ChartId, Definition, Edit, Input, Inputs, Side, Source},
        measure::{Metric, Stats},
    };
    use verlet_core::{ClockSource, Descriptor, Sample, ScalarType, Unit, Value, WatchEvent};
    use web_time::{Duration, Instant};

    use crate::derived::Run;

    const DOMAIN: Domain = Domain {
        run: Run::Recording(1),
        clock: ClockSource::Target,
    };

    fn history(start: u64) -> Snapshot {
        Snapshot::new(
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
                run: Run::Recording(1),
                id: SignalId::Raw(0),
                descriptor: desc.clone(),
                clock: ClockSource::Target,
            },
        )]);
        let id = charts.next_formula();
        let plan = charts.propose(
            &inputs,
            Definition {
                sampling: None,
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
        while charts.prepare(|_| Frame::Live(DOMAIN, data.clone())) {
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
        assert!(charts.prepare(|_| Frame::Live(DOMAIN, old.clone())));
        // A fresh reader identity also protects a caller that did not
        // explicitly invalidate before the worker finished.
        let current = history(1000);
        let start = Instant::now();
        while charts.prepare(|_| Frame::Live(DOMAIN, current.clone())) {
            assert!(charts.calculated(id).is_none());
            assert!(start.elapsed() < Duration::from_secs(3));
            thread::yield_now();
        }
        let data = charts.calculated(id).unwrap();
        assert_eq!(
            Stats::calculate(&data, [0, 190_000]).read(Metric::Max),
            "-1000"
        );
        assert!(Arc::ptr_eq(
            &charts.display_input(0).unwrap().events,
            &current.events
        ));
    }
}
