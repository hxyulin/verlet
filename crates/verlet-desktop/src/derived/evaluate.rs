use super::{Binary, Break, Error, Number, Observation, Op, Program};
use crate::HISTORY_LIMIT;
use indexmap::IndexMap;
use std::{ops::Range, sync::Arc};
use verlet_core::WatchEvent;

type Cell = Result<Number, Break>;

struct Position {
    sequence: u64,
    time_us: u64,
    restart: bool,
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
        let input = *self
            .inputs
            .get(driver)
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
        let (positions, raw) = self.read(driver, input, &events[start..visible.end])?;
        let columns = self.run(&positions, input, raw, &last_use);
        let mut series = IndexMap::new();
        Ok(roots
            .into_iter()
            .map(|(key, id)| {
                let data = series.entry(id).or_insert_with(|| {
                    positions[skip..]
                        .iter()
                        .zip(&columns[id][skip..])
                        .map(|(p, value)| Observation {
                            sequence: p.sequence,
                            time_us: p.time_us,
                            value: value.clone(),
                        })
                        .collect::<Arc<[_]>>()
                });
                (key.to_owned(), data.clone())
            })
            .collect())
    }

    fn read(
        &self,
        driver: &str,
        input: usize,
        events: &[WatchEvent],
    ) -> Result<(Vec<Position>, Vec<Cell>), Error> {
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
            let restart = previous.is_none_or(|(seq, time): (u64, u64)| {
                seq.checked_add(1) != Some(sequence) || time_us < time
            });
            previous = Some((sequence, time_us));
            positions.push(Position {
                sequence,
                time_us,
                restart,
            });
            raw.push(value);
        }

        Ok((positions, raw))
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

    fn run(
        &self,
        positions: &[Position],
        input: usize,
        raw: Vec<Cell>,
        last_use: &[Option<usize>],
    ) -> Vec<Vec<Cell>> {
        let mut columns = vec![Vec::new(); self.nodes.len()];
        columns[input] = raw;
        for (i, node) in self.nodes.iter().enumerate() {
            if last_use[i].is_none() {
                continue;
            }
            columns[i] = match node.op {
                Op::Input(_) => continue,
                Op::Constant(value) => vec![Ok(value); positions.len()],
                Op::Unary(op, a) => columns[a]
                    .iter()
                    .map(|v| v.clone().and_then(|x| x.unary(op)))
                    .collect(),
                Op::Binary(op, a, b) => columns[a]
                    .iter()
                    .zip(&columns[b])
                    .map(|(l, r)| {
                        let x = l.clone()?;
                        x.binary(op, r.clone()?)
                    })
                    .collect(),
                Op::Delta(a) => delta(positions, &columns[a]),
                Op::Mean(a, width) => mean(positions, &columns[a], width),
            };
            for arg in node.op.arguments() {
                if last_use[arg] == Some(i) {
                    columns[arg] = Vec::new();
                }
            }
        }
        columns
    }
}

impl Op {
    fn arguments(self) -> impl Iterator<Item = usize> {
        match self {
            Self::Constant(_) | Self::Input(_) => [None, None],
            Self::Unary(_, a) | Self::Delta(a) | Self::Mean(a, _) => [Some(a), None],
            Self::Binary(_, a, b) => [Some(a), Some(b)],
        }
        .into_iter()
        .flatten()
    }
}

fn delta(positions: &[Position], values: &[Cell]) -> Vec<Cell> {
    let mut previous = None;
    positions
        .iter()
        .zip(values)
        .map(|(p, value)| {
            let before = previous;
            previous = value.as_ref().ok().copied();
            let current = value.clone()?;
            match before {
                Some(last) if !p.restart => current.binary(Binary::Subtract, last),
                _ => Err(Break::WarmingUp),
            }
        })
        .collect()
}

// Values are already stored in acquisition order. Use a sliding slice of
// that column as the queue, so each point enters and leaves at most once.
fn mean(positions: &[Position], values: &[Cell], width: u64) -> Vec<Cell> {
    let mut head = 0;
    let mut start = None;
    let mut sum = Sum::default();
    let mut output = Vec::with_capacity(values.len());
    for (i, p) in positions.iter().enumerate() {
        let current = match &values[i] {
            Ok(value) => *value,
            Err(reason) => {
                output.push(Err(reason.clone()));
                start = None;
                continue;
            }
        };
        if p.restart {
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
