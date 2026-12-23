//! Rows of one or two charts, and the divider drags that resize them.
//! [`Layout::charts`] stays the only order. A chart marked `beside` shares
//! the row of the chart before it.
use super::{Chart, ChartId, Layout};

/// A row height, or half of a row's width.
pub const UNIT: u16 = 1000;
pub(super) const EVEN: u16 = UNIT / 2;
/// Relative row heights that a drag or a workspace can set.
pub const WEIGHTS: std::ops::RangeInclusive<u16> = 250..=8000;
/// Width shares of the left chart in a pair.
pub const SHARES: std::ops::RangeInclusive<u16> = 150..=850;
/// Extra minimum height per step of row height, so that a tall row stays
/// tall in a stack that scrolls.
const STEP: f32 = 44.;
/// Least width of a chart that shares its row.
pub const MIN_WIDTH: f32 = 320.;
/// Space between two rows or two charts, which holds their divider.
pub const GAP: f32 = 8.;

/// Where a dragged chart goes relative to another one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Above,
    Below,
    Left,
    Right,
}

impl Chart {
    /// Set the relative row height. `height` follows for clients that know
    /// only its four steps.
    pub fn set_weight(&mut self, weight: u16) {
        self.weight = weight.clamp(*WEIGHTS.start(), *WEIGHTS.end());
        self.height = steps(self.weight);
    }
}

/// The nearest of the four coarse heights.
pub fn steps(weight: u16) -> u8 {
    ((weight + UNIT / 2) / UNIT).clamp(1, 4) as u8
}

fn floor(weight: u16) -> f32 {
    STEP * (f32::from(weight) / f32::from(UNIT) - 1.).max(0.)
}

/// The part of a pair's `width` that its left chart shows. A share stored in
/// a wide window never makes either chart narrower than [`MIN_WIDTH`].
pub(super) fn shown_share(stored: u16, width: f32) -> f32 {
    let unit = f32::from(UNIT);
    let stored = f32::from(stored) / unit;
    if width <= 0. {
        return stored;
    }
    let least = (MIN_WIDTH / width).clamp(f32::from(*SHARES.start()) / unit, 0.5);
    stored.clamp(least, 1. - least)
}

/// The rows of `charts`, each with one or two of them.
pub fn rows(charts: &[Chart]) -> Vec<&[Chart]> {
    let mut rows = vec![];
    let mut i = 0;
    while i < charts.len() {
        let len = if charts.get(i + 1).is_some_and(|c| c.beside.is_some()) {
            2
        } else {
            1
        };
        rows.push(&charts[i..i + len]);
        i += len;
    }
    rows
}

impl<P> Layout<P> {
    pub fn rows(&self) -> Vec<&[Chart]> {
        rows(&self.charts)
    }

    /// Change the charts as rows. A chart that loses its partner gets the
    /// row to itself, whichever of the two leaves.
    fn with_rows<R>(&mut self, change: impl FnOnce(&mut Vec<Vec<Chart>>) -> R) -> R {
        let mut rows: Vec<Vec<Chart>> = self.rows().into_iter().map(<[_]>::to_vec).collect();
        let result = change(&mut rows);
        self.charts.clear();
        for mut row in rows {
            let weight = row.first().map(|c| c.weight);
            for (i, c) in row.iter_mut().enumerate() {
                c.beside = (i > 0).then(|| {
                    c.beside
                        .unwrap_or(EVEN)
                        .clamp(*SHARES.start(), *SHARES.end())
                });
                c.set_weight(weight.unwrap_or(UNIT));
            }
            self.charts.append(&mut row);
        }
        result
    }

    /// Repair row marks, such as those of a hand-edited workspace.
    pub fn normalize(&mut self) {
        self.with_rows(|_| ());
    }

    pub(super) fn retain(&mut self, keep: impl Fn(&Chart) -> bool) {
        if !self.charts.iter().all(&keep) {
            self.with_rows(|rows| rows.iter_mut().for_each(|row| row.retain(&keep)));
        }
    }

    fn row_of(&self, id: ChartId) -> Result<usize, &'static str> {
        self.rows()
            .iter()
            .position(|row| row.iter().any(|c| c.id == id))
            .ok_or("Chart removed")
    }

    pub(super) fn set_row_weight(&mut self, id: ChartId, weight: u16) -> Result<(), &'static str> {
        let at = self.row_of(id)?;
        self.with_rows(|rows| rows[at].iter_mut().for_each(|c| c.set_weight(weight)));
        Ok(())
    }

    /// Whether `chart` can go to that edge of `target`. A row holds two.
    pub fn accepts(&self, chart: ChartId, target: ChartId, edge: Edge) -> bool {
        chart != target
            && (matches!(edge, Edge::Above | Edge::Below)
                || self.rows().iter().any(|row| {
                    row.iter().any(|c| c.id == target)
                        && row.iter().filter(|c| c.id != chart).count() == 1
                }))
    }

    pub(super) fn arrange(
        &mut self,
        id: ChartId,
        target: ChartId,
        edge: Edge,
    ) -> Result<(), &'static str> {
        let from = self.row_of(id)?;
        self.row_of(target)?;
        if id == target {
            return Ok(());
        }
        if !self.accepts(id, target, edge) {
            return Err("Two charts already share this row");
        }
        self.maximized = None;
        self.with_rows(|rows| {
            let i = rows[from].iter().position(|c| c.id == id).expect("in row");
            let mut chart = rows[from].remove(i);
            chart.beside = None;
            rows.retain(|row| !row.is_empty());
            let at = rows
                .iter()
                .position(|row| row.iter().any(|c| c.id == target))
                .expect("target stays");
            match edge {
                Edge::Above => rows.insert(at, vec![chart]),
                Edge::Below => rows.insert(at + 1, vec![chart]),
                Edge::Left | Edge::Right => {
                    let row = &mut rows[at];
                    chart.set_weight(row[0].weight);
                    row[0].beside = None;
                    row.insert(usize::from(edge == Edge::Right), chart);
                }
            }
        });
        Ok(())
    }

    /// Move a single chart past the next row. A paired chart leaves its row
    /// first and gets one of its own on that side.
    pub(super) fn reorder(&mut self, id: ChartId, delta: isize) -> Result<(), &'static str> {
        let at = self.row_of(id)?;
        let partner = self.rows()[at].iter().find(|c| c.id != id).map(|c| c.id);
        if let Some(partner) = partner {
            return match delta {
                0 => Ok(()),
                ..0 => self.arrange(id, partner, Edge::Above),
                _ => self.arrange(id, partner, Edge::Below),
            };
        }
        self.with_rows(|rows| {
            let to = at.saturating_add_signed(delta).min(rows.len() - 1);
            rows.swap(at, to);
        });
        Ok(())
    }

    /// Give every row the same height, or with a chart, give the two charts
    /// of its row the same width.
    pub(super) fn equalize(&mut self, pair: Option<ChartId>) -> Result<(), &'static str> {
        if let Some(id) = pair {
            let at = self.row_of(id)?;
            self.with_rows(|rows| {
                if let Some(right) = rows[at].get_mut(1) {
                    right.beside = Some(EVEN);
                }
            });
        } else {
            self.with_rows(|rows| rows.iter_mut().flatten().for_each(|c| c.set_weight(UNIT)));
        }
        Ok(())
    }
}

/// What the view reserves for one rendered row.
#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    /// First chart of the row.
    pub chart: ChartId,
    /// Height that does not scale, such as a time axis.
    pub base: f32,
    /// Height its content needs.
    pub content: f32,
    /// Charts on top of each other. Two in a pair that a narrow window stacks.
    pub lanes: u8,
}

/// The rendered rows and the height they share, without gaps and padding.
#[derive(Clone, Debug, PartialEq)]
pub struct Fit {
    pub slots: Vec<Slot>,
    pub available: f32,
}

impl Slot {
    /// Flex factor of this row for a chart weight.
    pub fn grow(&self, weight: u16) -> f32 {
        f32::from(weight) * f32::from(self.lanes)
    }

    /// Minimum height of this row for a chart weight.
    pub fn floor(&self, weight: u16) -> f32 {
        self.content + floor(weight) * f32::from(self.lanes)
    }
}

impl Fit {
    /// Row heights as the flex layout resolves them, and the pixels per flex
    /// factor. There is no factor when all rows are at their minimum.
    pub fn heights(&self, weights: &[u16]) -> (Vec<f32>, Option<f32>) {
        let mut heights: Vec<_> = self
            .slots
            .iter()
            .zip(weights)
            .map(|(s, &w)| s.floor(w))
            .collect();
        let mut free = vec![true; heights.len()];
        loop {
            let mut rest = self.available;
            let mut grow = 0.;
            for (i, s) in self.slots.iter().enumerate() {
                if free[i] {
                    rest -= s.base;
                    grow += s.grow(weights[i]);
                } else {
                    rest -= heights[i];
                }
            }
            if grow <= 0. {
                return (heights, None);
            }
            let unit = rest / grow;
            let mut settled = true;
            for (i, s) in self.slots.iter().enumerate() {
                if free[i] && s.base + unit * s.grow(weights[i]) < heights[i] {
                    free[i] = false;
                    settled = false;
                }
            }
            if settled {
                for (i, s) in self.slots.iter().enumerate() {
                    if free[i] {
                        heights[i] = s.base + unit * s.grow(weights[i]);
                    }
                }
                return (heights, Some(unit));
            }
        }
    }

    /// Weights after the divider below row `at` moves by `delta` pixels, and
    /// the distance it really moves. The two rows trade height. When every
    /// row is at its minimum, the upper row grows and the stack scrolls.
    fn resize(&self, weights: &[u16], at: usize, delta: f32) -> (Vec<u16>, f32) {
        let mut next = weights.to_vec();
        let (mut heights, unit) = self.heights(weights);
        let start = heights[at];
        let slot = &self.slots[at];
        let thousandths = |w: f32| (w.round() as u16).clamp(*WEIGHTS.start(), *WEIGHTS.end());
        let Some(unit) = unit else {
            let lanes = f32::from(slot.lanes);
            let most = slot.floor(*WEIGHTS.end());
            let height = (start + delta).clamp(slot.content, most);
            if height == start {
                return (next, 0.);
            }
            next[at] =
                thousandths(f32::from(UNIT) * (1. + (height - slot.content) / (STEP * lanes)));
            return (next, height - start);
        };
        let pair = start + heights[at + 1];
        let most = (pair - self.slots[at + 1].content).max(start);
        heights[at] = (start + delta).clamp(slot.content.min(start), most);
        if heights[at] == start {
            return (next, 0.);
        }
        heights[at + 1] = pair - heights[at];
        // Rows held at their minimum take the weight they show. This keeps
        // the pixels per factor, and with it every other row, in place.
        for (i, s) in self.slots.iter().enumerate() {
            let shown = (heights[i] - s.base) / (unit * f32::from(s.lanes));
            if (shown - f32::from(weights[i])).abs() >= 1. {
                next[i] = thousandths(shown);
            }
        }
        (next, heights[at] - start)
    }
}

/// The divider that a gesture holds.
#[derive(Clone, Debug, PartialEq)]
pub enum Grip {
    /// The space below the row that starts with this chart.
    Row(ChartId, Fit),
    /// The space left of the second chart of a pair, and the pair's width.
    Column(ChartId, f32),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Resize {
    Begin(Grip),
    /// Pixels from the start of the gesture.
    To(f32),
    /// Keyboard motion in pixels. It starts a gesture when none is open.
    Nudge(Grip, f32),
    End,
    /// Put back the layout from before the gesture.
    Cancel,
}

struct Gesture<P> {
    before: Layout<P>,
    grip: Grip,
    offset: f32,
}

/// An unfinished divider drag. It changes the layout as it moves, and the
/// host records one undo step when it ends.
pub struct Resizing<P>(Option<Gesture<P>>);

impl<P> Default for Resizing<P> {
    fn default() -> Self {
        Self(None)
    }
}

impl<P: Clone + PartialEq> Resizing<P> {
    /// Apply one step. Returns the layout to put in the undo history.
    #[must_use]
    pub fn apply(&mut self, layout: &mut Layout<P>, step: Resize) -> Option<Layout<P>> {
        match step {
            Resize::Begin(grip) => {
                let done = self.finish(layout);
                self.begin(layout, grip);
                done
            }
            Resize::To(offset) => {
                self.move_to(layout, offset);
                None
            }
            Resize::Nudge(grip, delta) => {
                let same = |a: &Grip, b: &Grip| match (a, b) {
                    (Grip::Row(a, _), Grip::Row(b, _))
                    | (Grip::Column(a, _), Grip::Column(b, _)) => a == b,
                    _ => false,
                };
                let done = if self.0.as_ref().is_some_and(|g| same(&g.grip, &grip)) {
                    None
                } else {
                    let done = self.finish(layout);
                    self.begin(layout, grip);
                    done
                };
                let offset = self.0.as_ref().map_or(0., |g| g.offset);
                self.move_to(layout, offset + delta);
                done
            }
            Resize::End => self.finish(layout),
            Resize::Cancel => {
                if let Some(g) = self.0.take() {
                    *layout = g.before;
                }
                None
            }
        }
    }

    /// End the gesture. Call this before another edit reaches the history.
    #[must_use]
    pub fn finish(&mut self, now: &Layout<P>) -> Option<Layout<P>> {
        self.0.take().map(|g| g.before).filter(|b| b != now)
    }

    /// The open gesture has changed the layout.
    pub fn changed(&self, now: &Layout<P>) -> bool {
        self.0.as_ref().is_some_and(|g| &g.before != now)
    }

    fn begin(&mut self, layout: &Layout<P>, grip: Grip) {
        self.0 = Some(Gesture {
            before: layout.clone(),
            grip,
            offset: 0.,
        });
    }

    fn move_to(&mut self, layout: &mut Layout<P>, offset: f32) {
        let Some(g) = &mut self.0 else {
            return;
        };
        // Start from the first layout each time. Rounding cannot add up, and
        // returning to the start restores it exactly.
        layout.charts.clone_from(&g.before.charts);
        match &g.grip {
            Grip::Row(above, fit) => {
                let weights: Vec<_> = fit
                    .slots
                    .iter()
                    .filter_map(|s| g.before.charts.iter().find(|c| c.id == s.chart))
                    .map(|c| c.weight)
                    .collect();
                let Some(at) = fit.slots.iter().position(|s| s.chart == *above) else {
                    return;
                };
                if weights.len() != fit.slots.len() || at + 1 >= weights.len() {
                    return;
                }
                let (next, moved) = fit.resize(&weights, at, offset);
                g.offset = moved;
                for ((slot, old), new) in fit.slots.iter().zip(weights).zip(next) {
                    if old != new {
                        let _ = layout.set_row_weight(slot.chart, new);
                    }
                }
            }
            Grip::Column(right, width) => {
                let Ok(chart) = layout.chart(*right) else {
                    return;
                };
                let Some(share) = chart.beside.filter(|_| *width > 0.) else {
                    return;
                };
                let unit = f32::from(UNIT);
                let start = shown_share(share, *width);
                let to = ((start + offset / width) * unit).clamp(0., unit).round() as u16;
                let to = shown_share(to, *width);
                g.offset = (to - start) * width;
                // A move too small to store keeps the share of a wider window.
                if ((to - start) * unit).abs() >= 0.5 {
                    chart.beside = Some((to * unit).round() as u16);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
