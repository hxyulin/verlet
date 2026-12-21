//! Grants belong to documents, never to the underlying session.
use crate::{Desk, charts::Page, workspace::Active};
use std::collections::HashSet;
use verlet_desktop::{
    derived::references,
    snapshot::{self, Observation, Snapshot, Source, ViewId},
};
use verlet_inspect::{Capture, Code, Error, Grant, Kind, Listing, Output, Query, Scope, View};

impl Desk {
    pub fn selected_grant(&self) -> Option<&Grant> {
        if let Some(b) = self.bench() {
            b.grant.as_ref()
        } else {
            self.board()?.charts().document.grant.as_ref()
        }
    }

    fn grant_mut(&mut self) -> Option<&mut Option<Grant>> {
        if self.dashboard.offline.is_some() {
            Some(&mut self.bench_mut()?.grant)
        } else {
            Some(&mut self.document_mut()?.grant)
        }
    }

    pub fn start_sharing(&mut self, id: ViewId) -> Result<(), String> {
        let wake = self
            .inspect_wake
            .clone()
            .ok_or("Desktop event loop unavailable")?;
        self.share_with(id, move || wake())
    }

    fn share_with(
        &mut self,
        id: ViewId,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<(), String> {
        if self.selected_view_id() != Some(id) || self.selected_grant().is_some() {
            return Err("The selected tab changed".into());
        }
        let grant = self
            .inspection
            .share(wake)
            .map_err(|e| format!("Cannot share this tab. {e}"))?;
        *self.grant_mut().ok_or("Tab closed")? = Some(grant);
        Ok(())
    }

    pub fn stop_sharing(&mut self) {
        if let Some(slot) = self.grant_mut() {
            *slot = None;
        }
    }

    fn shared_views(&self) -> impl Iterator<Item = (ViewId, View)> + '_ {
        let selected = self.selected_view_id();
        let live = self
            .tabs
            .iter()
            .map(|t| (Kind::Live, Active::Live(&t.work)));
        let replay = self
            .media
            .files
            .iter()
            .map(|p| (Kind::Replay, Active::Replay(p)));
        live.chain(replay)
            .filter_map(move |(source, active)| {
                let charts = active.charts();
                let doc = &charts.document;
                Some((
                    doc.view_id,
                    View {
                        share_id: doc.grant.as_ref()?.id(),
                        workspace: doc.name().map(str::to_owned),
                        source,
                        page: match charts.page {
                            Page::Charts => snapshot::Page::Charts,
                            Page::Model => snapshot::Page::Model,
                            Page::States => snapshot::Page::States,
                        },
                        selected: selected == Some(doc.view_id),
                    },
                ))
            })
            .chain(self.dashboard.benches.iter().filter_map(move |b| {
                Some((
                    b.view_id,
                    View {
                        share_id: b.grant.as_ref()?.id(),
                        workspace: Some(b.loaded.file.name.clone()),
                        source: Kind::Offline,
                        page: snapshot::Page::Offline,
                        selected: selected == Some(b.view_id),
                    },
                ))
            }))
    }

    pub fn inspect_requests(&self) {
        // Each enqueued request schedules a wake. Limit the work in one UI turn.
        for request in std::iter::from_fn(|| self.inspection.next_request()).take(8) {
            let store = self.inspection.history();
            match request.query.clone() {
                Query::History(query) => {
                    request.respond(move || store.query(query).map(Output::History))
                }
                Query::List {} => {
                    let views = self.shared_views().map(|(_, v)| v).collect();
                    request.respond(move || {
                        Ok(Output::List(Listing {
                            views,
                            partial: false,
                        }))
                    });
                }
                Query::Snapshot { share_id, chart_id } => {
                    let draft = self
                        .shared_views()
                        .find(|(_, v)| v.share_id == share_id)
                        .ok_or_else(|| {
                            Error::new(Code::ShareUnavailable, "This tab is no longer shared")
                        })
                        .and_then(|(id, _)| {
                            self.draft_snapshot(id, chart_id).map_err(|_| {
                                Error::new(Code::Internal, "Could not capture the desktop view")
                            })
                        });
                    request.respond(move || {
                        let mut history = chart_id.map(|_| verlet_inspect::ChartHistory::default());
                        let (snapshot, scope) =
                            focus(draft?.summarize(history.as_mut()), chart_id)?;
                        let mut capture = Capture {
                            capture_id: None,
                            history_unavailable: None,
                            share_id,
                            scope,
                            omitted: vec![],
                            snapshot,
                        };
                        if let Some(history) = history {
                            match store.retain(share_id, &capture.snapshot.charts[0], history) {
                                Ok(id) => capture.capture_id = Some(id),
                                Err(e) if e.code == Code::ShareUnavailable => return Err(e),
                                Err(e) => capture.history_unavailable = Some(e),
                            }
                        }
                        redact(&mut capture);
                        Ok(Output::Snapshot(Box::new(capture)))
                    });
                }
            }
        }
    }
}

// Draft filtered the chart list before touching any window buffers.
pub(crate) fn focus(mut s: Snapshot, chart: Option<usize>) -> Result<(Snapshot, Scope), Error> {
    let Some(chart_id) = chart else {
        return Ok((s, Scope::Full));
    };
    let c = s
        .charts
        .first()
        .ok_or_else(|| Error::new(Code::ChartUnavailable, "Chart unavailable in this tab"))?;
    let mut keys: HashSet<_> = c.traces.iter().map(|t| t.key.clone()).collect();
    let mut stack: Vec<_> = keys.iter().cloned().collect();
    while let Some(key) = stack.pop() {
        if let Some(formula) = s.formulas.iter().find(|f| f.key == key) {
            for dependency in references(&formula.expression)
                .map_err(|_| Error::new(Code::Internal, "Invalid formula references"))?
            {
                if keys.insert(dependency.clone()) {
                    stack.push(dependency);
                }
            }
        }
    }
    s.formulas.retain(|f| keys.contains(&f.key));
    if let Source::Live { watches, .. } = &mut s.source {
        watches.retain(|w| keys.contains(&w.key));
    }
    s.selection = s.selection.filter(|sel| sel.chart == chart_id);
    Ok((s, Scope::Chart { chart_id }))
}

// Host errors can embed paths and probe serials. Keep typed state and gap codes.
fn redact(c: &mut Capture) {
    let s = &mut c.snapshot;
    if s.chart_error.take().is_some() {
        c.omitted.push("chart_error".into())
    }
    if let Source::Live { watches, .. } = &mut s.source {
        for w in watches {
            if w.failure.is_some() {
                w.failure = Some("Watch failed".into());
                c.omitted.push("watch.failure".into());
            }
            redact_event(&mut w.latest, &mut c.omitted);
        }
    }
    for t in s.charts.iter_mut().flat_map(|chart| &mut chart.traces) {
        if t.unavailable.is_some() {
            t.unavailable = Some("Binding unavailable".into());
            c.omitted.push("trace.unavailable".into());
        }
        if let Some(window) = &mut t.window {
            redact_event(&mut window.displayed, &mut c.omitted);
        }
    }
    c.omitted.sort();
    c.omitted.dedup();
}
fn redact_event(observation: &mut Option<Observation>, omitted: &mut Vec<String>) {
    if observation
        .as_mut()
        .is_some_and(Observation::withhold_diagnostic)
    {
        omitted.push("event.reason".into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{demo_desk, until};
    use std::{sync::mpsc, thread, time::Duration};
    use verlet_inspect::Client;

    #[test]
    fn a_shared_view_survives_a_tab_switch_and_never_follows_the_session() {
        let mut desk = demo_desk();
        until(&mut desk, |w| {
            w.rows.iter().all(|r| r.live.latest().is_some())
        });
        let session = desk.active().work.session.clone();
        desk.tabs
            .push(crate::Tab::new(session, &desk.pump).unwrap());
        let id = desk.selected_view_id().unwrap();
        let w = &mut desk.active().work;
        w.freeze();
        w.rows[0].failure = Some("private host path".into());
        let chart = w.charts.list()[0].id.0;
        let rows = w.rows.len();
        let (tx, rx) = mpsc::channel();
        let wake = move || {
            let _ = tx.send(());
        };
        desk.share_with(id, wake.clone()).unwrap();
        let share = desk.selected_grant().unwrap().id();
        desk.current = 1;
        assert!(desk.selected_grant().is_none());
        let task = thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async move {
                    let list = Client.list().await.unwrap();
                    assert!(
                        list.views
                            .iter()
                            .any(|v| v.share_id == share && !v.selected)
                    );
                    let full = Client.snapshot(share, None).await.unwrap();
                    assert!(full.capture_id.is_none());
                    assert_eq!(full.snapshot.view_id, id);
                    assert!(!full.snapshot.selected);
                    assert!(
                        !serde_json::to_string(&full)
                            .unwrap()
                            .contains("private host path")
                    );
                    let Source::Live {
                        frozen: true,
                        watches,
                        ..
                    } = full.snapshot.source
                    else {
                        panic!("expected a frozen live tab")
                    };
                    assert_eq!(watches.len(), rows);
                    let focused = Client.snapshot(share, Some(chart)).await.unwrap();
                    assert_eq!(focused.scope, Scope::Chart { chart_id: chart });
                    assert_eq!(focused.snapshot.charts.len(), 1);
                    assert_eq!(focused.snapshot.charts[0], full.snapshot.charts[0]);
                    let trace = &focused.snapshot.charts[0].traces[0];
                    let query = verlet_inspect::HistoryQuery {
                        share_id: share,
                        capture_id: focused.capture_id.unwrap(),
                        chart_id: chart,
                        key: trace.key.clone(),
                        start_us: None,
                        end_us: None,
                        limit: 128,
                    };
                    let events = Client.history(query.clone()).await.unwrap();
                    assert_eq!(
                        events.events.last(),
                        trace.window.as_ref().unwrap().displayed.as_ref()
                    );
                    assert_eq!(Client.history(query).await.unwrap(), events);
                    assert_eq!(
                        Client.snapshot(share, Some(99999)).await.unwrap_err().code,
                        Code::ChartUnavailable
                    );
                })
        });
        while !task.is_finished() {
            if rx.recv_timeout(Duration::from_millis(10)).is_ok() {
                desk.inspect_requests();
            }
        }
        task.join().unwrap();
        assert_eq!(desk.tabs[0].work.rows.len(), rows);
        desk.current = 0;
        desk.stop_sharing();
        assert_eq!(desk.shared_views().count(), 0);
        desk.share_with(id, wake).unwrap();
        assert_ne!(desk.selected_grant().unwrap().id(), share);
        desk.close();
        assert_eq!(desk.shared_views().count(), 0);
    }
}
