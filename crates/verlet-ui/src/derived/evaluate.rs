use super::{
    AlignedSeries, Binary, Break, End, Error, Matches, Number, Observation, Op, Program, Snapshot,
};
use crate::HISTORY_LIMIT;
use indexmap::IndexMap;
use std::{ops::Range, sync::Arc};
use verlet_core::WatchEvent;

type Cell = Result<Number, Break>;

pub(super) struct Position {
    pub sequence: u64,
    pub time_us: u64,
}

#[derive(Default, Clone)]
pub(super) struct Column {
    pub values: Arc<[Cell]>,
    pub cuts: Arc<[bool]>,
}

pub(super) struct Timeline {
    pub positions: Vec<Position>,
    pub raw: Column,
    pub before_us: Option<u64>,
    pub end: End,
    visible: Range<usize>,
}

impl Program {
    /// Evaluate requested outputs on one raw history, in acquisition order.
    ///
    /// `visible` indexes the supplied events, so equal timestamps remain distinct.
    /// Include preceding observations for warm-up. The most recent history that
    /// fits alongside the visible range is used, up to [HISTORY_LIMIT] in total.
    /// Each named result appears once, even when several charts request it.
    ///
    /// # Errors
    /// Returns an error for a mismatched input, unknown output or invalid range.
    /// Individual calculation failures appear on the affected observations.
    pub fn evaluate(
        &self,
        driver: &str,
        events: &[WatchEvent],
        visible: Range<usize>,
        outputs: &[&str],
    ) -> Result<IndexMap<String, Arc<[Observation]>>, Error> {
        if visible.start > visible.end
            || visible.end > events.len()
            || visible.len() > HISTORY_LIMIT
        {
            return Err(Error::Range);
        }
        let (index, _, &input) = self
            .inputs
            .get_full(driver)
            .ok_or_else(|| Error::Input(format!("unknown driver '{driver}'")))?;
        if outputs.is_empty() {
            return Ok(IndexMap::new());
        }
        let mut roots = IndexMap::new();
        for &key in outputs {
            let (root, meta) = self
                .outputs
                .get(key)
                .ok_or_else(|| Error::Input(format!("unknown output '{key}'")))?;
            if meta.inputs.len() > 1 {
                return Err(Error::Input(format!("'{key}' requires evaluate_batch")));
            }
            if meta.driver != driver {
                return Err(Error::Input(format!(
                    "'{key}' needs driver '{}'",
                    meta.driver
                )));
            }
            roots.insert(key, *root);
        }

        let last_use = self.last_uses(&roots);
        let stateful =
            self.nodes.iter().zip(&last_use).any(|(node, used)| {
                used.is_some() && matches!(node.op, Op::Delta(_) | Op::Mean(..))
            });
        let start = if stateful && !visible.is_empty() {
            visible.end.saturating_sub(HISTORY_LIMIT)
        } else {
            visible.start
        };
        let skip = visible.start - start;
        let timeline = self.read(
            driver,
            input,
            &events[start..visible.end],
            skip..visible.end - start,
            None,
            End::Drained,
        )?;
        let timelines = IndexMap::from([(index, timeline)]);
        Ok(self
            .execute(roots, &timelines, &last_use)
            .into_iter()
            .map(|(key, series)| (key, series.observations))
            .collect())
    }

    /// Evaluate a batch of immutable histories, sharing native transforms and matches.
    ///
    /// Each result uses the visible range of its own driver. Other histories
    /// supply their entire retained slices, including lookahead evidence.
    /// Open streams publish only a decided prefix. No wall clock is consulted.
    ///
    /// # Errors
    /// Rejects missing or duplicate inputs, mismatched clocks, runs or types,
    /// decreasing timestamps, invalid boundaries and oversized histories.
    pub fn evaluate_batch(
        &self,
        snapshots: &[(&str, Snapshot<'_>)],
        outputs: &[&str],
    ) -> Result<IndexMap<String, AlignedSeries>, Error> {
        let mut roots = IndexMap::new();
        for &key in outputs {
            let (root, _) = self
                .outputs
                .get(key)
                .ok_or_else(|| Error::Input(format!("unknown output '{key}'")))?;
            roots.insert(key, *root);
        }
        let last_use = self.last_uses(&roots);
        let mut supplied = IndexMap::new();
        for (key, snapshot) in snapshots {
            if supplied.insert(*key, snapshot).is_some() {
                return Err(Error::Input(format!("duplicate snapshot '{key}'")));
            }
        }
        let mut timelines = IndexMap::new();
        for (index, (key, &id)) in self.inputs.iter().enumerate() {
            if last_use[id].is_none() {
                continue;
            }
            let snapshot = supplied
                .get(key.as_str())
                .ok_or_else(|| Error::Input(format!("missing snapshot '{key}'")))?;
            if self.domains.get(key).is_some_and(|d| *d != snapshot.domain) {
                return Err(Error::Input(format!("wrong run or clock for '{key}'")));
            }
            let range = &snapshot.visible;
            if snapshot.events.len() > HISTORY_LIMIT
                || range.start > range.end
                || range.end > snapshot.events.len()
            {
                return Err(Error::Range);
            }
            let timeline = self.read(
                key,
                id,
                snapshot.events,
                range.clone(),
                snapshot.before_us,
                snapshot.end.clone(),
            )?;
            let mut prev = timeline.before_us;
            for t in timeline
                .positions
                .iter()
                .map(|p| p.time_us)
                .chain(match timeline.end {
                    End::Next(t) => Some(t),
                    _ => None,
                })
            {
                if prev.is_some_and(|p| p > t) {
                    return Err(Error::Input(format!("backwards clock in '{key}'")));
                }
                prev = Some(t);
            }
            timelines.insert(index, timeline);
        }
        Ok(self.execute(roots, &timelines, &last_use))
    }

    fn read(
        &self,
        driver: &str,
        input: usize,
        events: &[WatchEvent],
        visible: Range<usize>,
        before_us: Option<u64>,
        end: End,
    ) -> Result<Timeline, Error> {
        let mut cuts = Vec::with_capacity(events.len());
        let mut positions = Vec::with_capacity(events.len());
        let mut raw = Vec::with_capacity(events.len());
        let mut previous = None;
        let Op::Input(ty) = self.nodes[input].op else {
            unreachable!("raw input node")
        };
        for e in events {
            let (sequence, time_us, value) = match e {
                WatchEvent::Gap {
                    sequence,
                    time_us,
                    count,
                    reason,
                } => (
                    *sequence,
                    *time_us,
                    Err(Break::Gap {
                        count: *count,
                        reason: Arc::new(reason.clone()),
                    }),
                ),
                WatchEvent::Sample(s) => (
                    s.sequence,
                    s.time_us,
                    Number::read(ty, &s.value).ok_or_else(|| {
                        Error::Input(format!(
                            "expected {ty} for '{driver}' at sequence {}",
                            s.sequence
                        ))
                    })?,
                ),
            };
            let restart = previous.is_some_and(|(seq, time): (u64, u64)| {
                seq.checked_add(1) != Some(sequence) || time_us < time
            });
            previous = Some((sequence, time_us));
            positions.push(Position { sequence, time_us });
            cuts.push(restart);
            raw.push(value);
        }

        Ok(Timeline {
            positions,
            raw: Column {
                values: raw.into(),
                cuts: cuts.into(),
            },
            before_us,
            end,
            visible,
        })
    }

    fn last_uses(&self, roots: &IndexMap<&str, usize>) -> Vec<Option<usize>> {
        // Nodes are in dependency order. A reverse pass selects just the requested
        // subgraph and finds when each intermediate buffer can be released.
        let mut last_use = vec![None; self.nodes.len()];
        for &root in roots.values() {
            last_use[root] = Some(self.nodes.len());
        }
        for (i, node) in self.nodes.iter().enumerate().rev() {
            if last_use[i].is_some() {
                for arg in node.op.arguments() {
                    last_use[arg].get_or_insert(i);
                }
            }
        }
        last_use
    }

    fn execute(
        &self,
        roots: IndexMap<&str, usize>,
        timelines: &IndexMap<usize, Timeline>,
        last_use: &[Option<usize>],
    ) -> IndexMap<String, AlignedSeries> {
        let mut columns = vec![Column::default(); self.nodes.len()];
        let mut maps = IndexMap::new();
        let max_len = timelines
            .values()
            .map(|t| t.positions.len())
            .max()
            .unwrap_or_default();
        for (i, node) in self.nodes.iter().enumerate() {
            if last_use[i].is_none() {
                continue;
            }
            columns[i] = match node.op {
                Op::Input(_) => timelines[&node.driver.expect("raw timeline")].raw.clone(),
                Op::Constant(value) => Column {
                    values: vec![Ok(value); max_len].into(),
                    cuts: Arc::default(),
                },
                Op::Align { arg, join } => {
                    let spec = self.joins[join];
                    let driver = &timelines[&spec.driver];
                    let secondary = &timelines[&spec.secondary];
                    let map = maps.entry(join).or_insert_with(|| {
                        let (key, _) = self
                            .inputs
                            .get_index(spec.secondary)
                            .expect("known secondary");
                        Matches::build(key, spec.policy, driver, secondary)
                    });
                    map.project(driver, secondary, &columns[arg])
                }
                Op::Unary(op, a) => Column {
                    values: columns[a]
                        .values
                        .iter()
                        .map(|v| v.clone().and_then(|x| x.unary(op)))
                        .collect(),
                    cuts: columns[a].cuts.clone(),
                },
                Op::Binary(op, a, b) => columns[a].binary(op, &columns[b]),
                Op::Delta(a) => Column {
                    values: delta(&columns[a]).into(),
                    cuts: columns[a].cuts.clone(),
                },
                Op::Mean(a, width) => {
                    let times = &timelines[&node.driver.expect("window timeline")].positions;
                    Column {
                        values: mean(times, &columns[a], width).into(),
                        cuts: columns[a].cuts.clone(),
                    }
                }
            };
            for arg in node.op.arguments() {
                if last_use[arg] == Some(i) {
                    columns[arg] = Column::default();
                }
            }
        }
        // Crop shared position maps once. A shorter decided prefix on one
        // result must not delay another result on the same driver.
        for (&id, map) in &mut maps {
            let visible = timelines[&self.joins[id].driver].visible.clone();
            if visible != (0..map.positions.len()) {
                map.positions = map.positions[visible].into();
            }
        }
        let mut series = IndexMap::new();
        roots
            .into_iter()
            .map(|(key, id)| {
                let result = series.entry(id).or_insert_with(|| {
                    let driver = &timelines[&self.nodes[id].driver.expect("output timeline")];
                    let column = &columns[id];
                    let mut matches = IndexMap::new();
                    if !maps.is_empty() {
                        let used = self.last_uses(&IndexMap::from([(key, id)]));
                        for (i, node) in self.nodes.iter().enumerate() {
                            if used[i].is_some()
                                && let Op::Align { join, .. } = node.op
                            {
                                matches.entry(join).or_insert_with(|| maps[&join].clone());
                            }
                        }
                    }
                    column.series(driver, matches.into_values().collect())
                });
                (key.to_owned(), result.clone())
            })
            .collect()
    }
}

impl Column {
    // Constants carry no cuts. A pending operand truncates the result to
    // the shorter prefix, independently of all other requested outputs.
    fn binary(&self, op: Binary, rhs: &Self) -> Self {
        let values = self
            .values
            .iter()
            .zip(rhs.values.iter())
            .map(|(l, r)| {
                let x = l.clone()?;
                x.binary(op, r.clone()?)
            })
            .collect();
        let cuts = if self.cuts.is_empty() {
            rhs.cuts.clone()
        } else if rhs.cuts.is_empty() || Arc::ptr_eq(&self.cuts, &rhs.cuts) {
            self.cuts.clone()
        } else {
            self.cuts
                .iter()
                .zip(rhs.cuts.iter())
                .map(|(l, r)| *l || *r)
                .collect()
        };
        Self { values, cuts }
    }

    fn series(&self, driver: &Timeline, matches: Vec<Matches>) -> AlignedSeries {
        let end = driver.visible.end.min(self.values.len());
        let range = driver.visible.start.min(end)..end;
        let observations = range
            .clone()
            .map(|i| Observation {
                sequence: driver.positions[i].sequence,
                time_us: driver.positions[i].time_us,
                value: self.values[i].clone(),
            })
            .collect();
        AlignedSeries {
            observations,
            pending: driver.visible.len() - range.len(),
            break_before: self.cuts[range].into(),
            matches,
        }
    }
}

impl Op {
    fn arguments(self) -> impl Iterator<Item = usize> {
        match self {
            Self::Constant(_) | Self::Input(_) => [None, None],
            Self::Align { arg: a, .. } | Self::Unary(_, a) | Self::Delta(a) | Self::Mean(a, _) => {
                [Some(a), None]
            }
            Self::Binary(_, a, b) => [Some(a), Some(b)],
        }
        .into_iter()
        .flatten()
    }
}

fn delta(column: &Column) -> Vec<Cell> {
    let mut previous = None;
    column
        .cuts
        .iter()
        .zip(column.values.iter())
        .map(|(cut, value)| {
            let before = previous;
            previous = value.as_ref().ok().copied();
            let current = value.clone()?;
            match before {
                Some(last) if !cut => current.binary(Binary::Subtract, last),
                _ => Err(Break::WarmingUp),
            }
        })
        .collect()
}

// Values are already stored in acquisition order. Use a sliding slice of
// that column as the queue, so each point enters and leaves at most once.
fn mean(positions: &[Position], column: &Column, width: u64) -> Vec<Cell> {
    let values = &column.values;
    let mut head = 0;
    let mut start = None;
    let mut sum = Sum::default();
    let mut output = Vec::with_capacity(values.len());
    for (i, p) in positions.iter().take(values.len()).enumerate() {
        let current = match &values[i] {
            Ok(value) => *value,
            Err(reason) => {
                output.push(Err(reason.clone()));
                start = None;
                continue;
            }
        };
        if column.cuts[i] {
            start = None;
        }
        let since = *start.get_or_insert_with(|| {
            sum = Sum::default();
            head = i;
            p.time_us
        });
        let result = (|| {
            while head < i && p.time_us - positions[head].time_us >= width {
                sum.update(values[head].clone()?, Binary::Subtract)?;
                head += 1;
            }
            if head == i {
                sum = Sum::default();
            }
            sum.update(current, Binary::Add)?;
            if p.time_us - since < width {
                return Err(Break::WarmingUp);
            }
            Number::finite((sum.total.as_float() + sum.correction) / (i + 1 - head) as f64)
        })();
        if !matches!(result, Ok(_) | Err(Break::WarmingUp)) {
            start = None;
        }
        output.push(result);
    }
    output
}

struct Sum {
    total: Number,
    correction: f64,
}

impl Default for Sum {
    fn default() -> Self {
        Self {
            total: Number::Integer(0),
            correction: 0.,
        }
    }
}

impl Sum {
    fn update(&mut self, term: Number, op: Binary) -> Result<(), Break> {
        let next = self.total.binary(op, term)?;
        // Compensate both insertions and removals, including cancellation
        // when a large excursion leaves an otherwise small signal.
        if let Number::Float(s) = next {
            let a = self.total.as_float();
            let b = if matches!(op, Binary::Subtract) {
                -term.as_float()
            } else {
                term.as_float()
            };
            self.correction += if a.abs() >= b.abs() {
                (a - s) + b
            } else {
                (b - s) + a
            };
        }
        self.total = next;
        Ok(())
    }
}
