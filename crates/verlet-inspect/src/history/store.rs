use super::*;
use crate::{AnalysisQuery, Code, Error, snapshot::Chart};
use std::{
    collections::{HashSet, VecDeque},
    sync::Mutex,
};
use web_time::{Duration, Instant};

const TTL: Duration = Duration::from_secs(30);
const MAX_CAPTURES: usize = 4;

struct Entry {
    id: CaptureId,
    owner: ShareId,
    chart: usize,
    clock: Clock,
    start: u64,
    end: u64,
    expires: Instant,
    bytes: usize,
    traces: Box<[Trace]>,
}

impl Entry {
    fn interval(&self, q: &AnalysisQuery) -> Result<Interval, Error> {
        if self.chart != q.chart_id {
            return Err(Error::new(
                Code::ChartUnavailable,
                "Chart does not match this capture",
            ));
        }
        let trace = self
            .traces
            .iter()
            .find(|t| *t.key == q.key)
            .ok_or_else(|| {
                Error::new(
                    Code::TraceUnavailable,
                    "No displayed history for this trace. Check its key, visibility and binding.",
                )
            })?;
        let start = q.start_us.unwrap_or(Time(self.start));
        let end = q.end_us.unwrap_or(Time(self.end));
        if start.0 < self.start || end.0 > self.end || start.0 > end.0 {
            return Err(Error::new(
                Code::InvalidRequest,
                "Choose ordered bounds inside the captured chart window",
            ));
        }
        let first = trace.events.partition_point(|v| v.time_us < start.0);
        let past = trace.events.partition_point(|v| v.time_us <= end.0);
        Ok(Interval {
            start,
            end,
            clock: self.clock,
            truncated: trace.truncated,
            pending: trace.pending,
            events: trace.events.clone(),
            range: first..past,
        })
    }
}

#[derive(Default)]
struct Store {
    active: HashSet<ShareId>,
    entries: VecDeque<Entry>,
}

impl Store {
    fn expire(&mut self, now: Instant) {
        self.entries.retain(|e| e.expires > now);
    }

    fn insert(&mut self, entry: Entry) {
        let mut total = self.entries.iter().map(|e| e.bytes).sum::<usize>() + entry.bytes;
        while self.entries.len() >= MAX_CAPTURES || total > BUDGET {
            total -= self
                .entries
                .pop_front()
                .expect("a single capture fits the budget")
                .bytes;
        }
        self.entries.push_back(entry);
    }
}

/// Shared by the listener and its workers. The tab must still be shared
/// when a worker publishes a capture, even if it was valid at dispatch.
#[derive(Clone, Default)]
pub struct HistoryStore(Arc<Mutex<Store>>);
impl HistoryStore {
    pub(crate) fn activate(&self, id: ShareId) {
        self.0
            .lock()
            .expect("history lock poisoned")
            .active
            .insert(id);
    }
    pub(crate) fn revoke(&self, id: ShareId) {
        let mut store = self.0.lock().expect("history lock poisoned");
        store.active.remove(&id);
        store.entries.retain(|e| e.owner != id);
    }
    pub(crate) fn expire(&self) {
        self.0
            .lock()
            .expect("history lock poisoned")
            .expire(Instant::now());
    }

    /// A summary remains useful even if its history cannot be retained.
    pub fn retain(
        &self,
        owner: ShareId,
        chart: &Chart,
        data: ChartHistory,
    ) -> Result<CaptureId, Error> {
        let bytes = data.bytes.saturating_add(size_of::<Entry>());
        if bytes > BUDGET {
            return Err(Error::new(
                Code::TooLarge,
                "Chart history exceeds the 32 MiB budget",
            ));
        }
        if !chart.visible || data.traces.is_empty() {
            return Err(Error::new(
                Code::TraceUnavailable,
                "No visible trace has a published window",
            ));
        }
        let id = CaptureId(Uuid::new_v4());
        let mut store = self.0.lock().expect("history lock poisoned");
        if !store.active.contains(&owner) {
            return Err(crate::unavailable());
        }
        let now = Instant::now();
        store.expire(now);
        store.insert(Entry {
            id,
            owner,
            chart: chart.id,
            clock: chart.clock,
            start: chart.start_us,
            end: chart.end_us,
            expires: now + TTL,
            bytes,
            traces: data.traces.into_boxed_slice(),
        });
        Ok(id)
    }
    /// Read only the capture belonging to this tab and sharing interval.
    pub fn interval(&self, q: &AnalysisQuery) -> Result<Interval, Error> {
        let mut store = self.0.lock().expect("history lock poisoned");
        if !store.active.contains(&q.share_id) {
            return Err(crate::unavailable());
        }
        store.expire(Instant::now());
        let entry = store
            .entries
            .iter()
            .find(|e| e.id == q.capture_id && e.owner == q.share_id)
            .ok_or_else(|| {
                Error::new(
                    Code::CaptureExpired,
                    "Capture unavailable. Request a new focused snapshot.",
                )
            })?;
        entry.interval(q)
    }

    pub fn query(&self, q: HistoryQuery) -> Result<History, Error> {
        if !(1..=MAX_LIMIT).contains(&q.limit) {
            return Err(Error::new(
                Code::InvalidRequest,
                "History limit must be between 1 and 512",
            ));
        }
        let query = AnalysisQuery {
            share_id: q.share_id,
            capture_id: q.capture_id,
            chart_id: q.chart_id,
            key: q.key,
            start_us: q.start_us,
            end_us: q.end_us,
        };
        let interval = self.interval(&query)?;
        let matching = interval.events().len();
        let returned = matching.min(q.limit);
        Ok(History {
            share_id: q.share_id,
            capture_id: q.capture_id,
            chart_id: q.chart_id,
            key: query.key,
            clock: interval.clock,
            start_us: interval.start,
            end_us: interval.end,
            matching,
            returned,
            limited: matching > returned,
            truncated: interval.truncated,
            pending: interval.pending,
            events: interval.events()[matching - returned..].to_vec(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::Scalar;

    fn chart() -> Chart {
        Chart {
            height: 1,
            id: 3,
            title: "Controller".into(),
            visible: true,
            clock: Clock::Target,
            start_us: 5,
            end_us: 2000,
            playhead_us: None,
            cursor_us: None,
            traces: vec![],
        }
    }

    fn projection(events: Vec<Observation>) -> ChartHistory {
        let mut data = ChartHistory::default();
        let window = Window {
            samples: events.len(),
            missing: 0,
            gaps: 0,
            invalid: 0,
            warming_up: 0,
            truncated: true,
            pending: true,
            displayed: None,
        };
        data.push("measured", &window, events.into_iter());
        data
    }

    fn sample(time_us: u64) -> Observation {
        Observation {
            break_before: false,
            time_us,
            event: Event::Sample {
                sequence: time_us,
                value: Scalar::U64(u64::MAX - time_us),
            },
        }
    }

    fn fixture(events: Vec<Observation>) -> (HistoryStore, HistoryQuery) {
        let store = HistoryStore::default();
        let share_id = ShareId(Uuid::new_v4());
        store.activate(share_id);
        let capture_id = store
            .retain(share_id, &chart(), projection(events))
            .unwrap();
        let q = HistoryQuery {
            share_id,
            capture_id,
            chart_id: 3,
            key: "measured".into(),
            start_us: None,
            end_us: None,
            limit: DEFAULT_LIMIT,
        };
        (store, q)
    }

    #[test]
    fn closed_bounds_keep_ties_breaks_and_diagnostics_in_order() {
        let (store, mut q) = fixture(vec![
            sample(5),
            sample(10),
            Observation {
                break_before: false,
                time_us: 10,
                event: Event::Gap {
                    code: "sample_gap".into(),
                    count: u64::MAX,
                    reason: "missed deadline".into(),
                },
            },
            Observation {
                break_before: false,
                time_us: 10,
                event: Event::Invalid {
                    reason: "invalid sample".into(),
                },
            },
            Observation {
                break_before: false,
                time_us: 10,
                event: Event::WarmingUp,
            },
            sample(15),
        ]);
        q.start_us = Some(Time(10));
        q.end_us = q.start_us;
        let result = store.query(q.clone()).unwrap();
        assert_eq!(result.matching, 4);
        assert_eq!(result.events[0], sample(10));
        assert!(result.truncated && result.pending && !result.limited);
        let json = serde_json::to_string(&result).unwrap();
        assert!(json.contains("missed deadline") && json.contains("invalid sample"));
        assert!(json.contains("\"18446744073709551615\""));
        assert_eq!(serde_json::from_str::<History>(&json).unwrap(), result);
        q.limit = 3;
        let limited = store.query(q).unwrap();
        assert_eq!(limited.events, result.events[1..]);
        assert!(limited.limited);
        assert_eq!(limited.returned, 3);
    }

    #[test]
    fn newest_events_and_request_validation() {
        let (store, mut q) = fixture((5..=2000).map(sample).collect());
        for limit in [DEFAULT_LIMIT, MAX_LIMIT] {
            q.limit = limit;
            let h = store.query(q.clone()).unwrap();
            assert_eq!(h.matching, 1996);
            assert_eq!(h.returned, limit);
            assert_eq!(h.events[0], sample(2001 - limit as u64));
            assert_eq!(h.events.last(), Some(&sample(2000)));
        }
        for (start, end, limit) in [
            (4, 10, 1),
            (10, 2001, 1),
            (11, 10, 1),
            (5, 10, 0),
            (5, 10, 513),
        ] {
            let bad = HistoryQuery {
                start_us: Some(Time(start)),
                end_us: Some(Time(end)),
                limit,
                ..q.clone()
            };
            assert_eq!(store.query(bad).unwrap_err().code, Code::InvalidRequest);
        }
        q.key = "alias".into();
        assert_eq!(
            store.query(q.clone()).unwrap_err().code,
            Code::TraceUnavailable
        );
        q.chart_id += 1;
        assert_eq!(store.query(q).unwrap_err().code, Code::ChartUnavailable);
    }

    #[test]
    fn capture_is_bound_to_share_and_does_not_refresh_its_deadline() {
        let (store, q) = fixture(vec![]);
        let other = ShareId(Uuid::new_v4());
        store.activate(other);
        let wrong = HistoryQuery {
            share_id: other,
            ..q.clone()
        };
        assert_eq!(store.query(wrong).unwrap_err().code, Code::CaptureExpired);
        let expiry = store.0.lock().unwrap().entries[0].expires;
        assert_eq!(store.query(q.clone()).unwrap().matching, 0);
        store.0.lock().unwrap().expire(expiry);
        assert_eq!(
            store.query(q.clone()).unwrap_err().code,
            Code::CaptureExpired
        );
        let id = store
            .retain(q.share_id, &chart(), projection(vec![sample(7)]))
            .unwrap();
        store.revoke(q.share_id);
        assert!(store.0.lock().unwrap().entries.is_empty());
        assert_eq!(
            store
                .retain(q.share_id, &chart(), projection(vec![]))
                .unwrap_err()
                .code,
            Code::ShareUnavailable
        );
        assert_eq!(
            store
                .query(HistoryQuery {
                    capture_id: id,
                    ..q
                })
                .unwrap_err()
                .code,
            Code::ShareUnavailable
        );
    }

    #[test]
    fn oldest_is_evicted_by_count_or_bytes_and_oversize_preserves_existing_entries() {
        let (store, q) = fixture(vec![]);
        let mut newest = q.clone();
        for _ in 0..MAX_CAPTURES {
            newest.capture_id = store
                .retain(q.share_id, &chart(), projection(vec![]))
                .unwrap();
        }
        assert_eq!(
            store.query(q.clone()).unwrap_err().code,
            Code::CaptureExpired
        );
        let mut too_big = projection(vec![]);
        too_big.bytes = BUDGET;
        assert_eq!(
            store
                .retain(q.share_id, &chart(), too_big)
                .unwrap_err()
                .code,
            Code::TooLarge
        );
        assert!(store.query(newest.clone()).is_ok());
        let mut one = projection(vec![]);
        one.bytes = BUDGET - size_of::<Entry>();
        store.retain(q.share_id, &chart(), one).unwrap();
        assert_eq!(store.query(newest).unwrap_err().code, Code::CaptureExpired);
    }
}
