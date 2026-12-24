//! Local inspection covers every open view while the desktop switch is on.
mod report;
use crate::{Desk, charts::Page, workspace::Active};
use crate::{
    derived::references,
    snapshot::{self, Snapshot, Source, ViewId},
};
use std::collections::HashSet;
use verlet_inspect::{Capture, Code, Error, Kind, Listing, Output, Query, Scope, Server, View};

impl Desk {
    pub fn toggle_sharing(&mut self) -> Result<(), String> {
        if self.inspection.take().is_none() {
            let wake = self
                .inspect_wake
                .clone()
                .ok_or("Desktop event loop unavailable")?;
            let server = crate::shell::share(move || wake())
                .map_err(|e| format!("Cannot share the desktop. {e}"))?;
            self.inspection = Some(server);
        } else {
            self.review = None;
            self.stop_parameter_sharing();
        }
        Ok(())
    }

    fn sync_shared_views(&mut self) {
        if let Some(server) = &mut self.inspection {
            let live = self.tabs.iter().map(|t| t.work.charts.document.view_id);
            let replay = self.media.files.iter().map(|p| p.charts.document.view_id);
            let offline = self.dashboard.benches.iter().map(|b| b.view_id);
            server.sync_views(live.chain(replay).chain(offline));
        }
    }

    fn shared_views(&self) -> impl Iterator<Item = View> + '_ {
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
                use verlet_inspect::Owner;
                let (target, owner, session) = match active {
                    Active::Live(w) => {
                        let (owner, id) = match w.session.remote() {
                            None => (Owner::Desktop, None),
                            Some(remote) if remote.owner() => (Owner::PrivateService, None),
                            Some(_) => (Owner::JoinedService, Some(w.id.to_string())),
                        };
                        (Some(w.session.target().id.to_string()), Some(owner), id)
                    }
                    Active::Replay(_) => (None, None, None),
                };
                Some(View {
                    share_id: self.inspection.as_ref()?.share_id(doc.view_id)?,
                    target,
                    owner,
                    session,
                    workspace: doc.name().map(str::to_owned),
                    source,
                    page: match charts.page {
                        Page::Charts => snapshot::Page::Charts,
                        Page::Model => snapshot::Page::Model,
                        Page::States => snapshot::Page::States,
                    },
                    selected: selected == Some(doc.view_id),
                })
            })
            .chain(self.dashboard.benches.iter().filter_map(move |b| {
                Some(View {
                    share_id: self.inspection.as_ref()?.share_id(b.view_id)?,
                    target: None,
                    owner: None,
                    session: None,
                    workspace: Some(b.loaded.file.name.clone()),
                    source: Kind::Offline,
                    page: snapshot::Page::Offline,
                    selected: selected == Some(b.view_id),
                })
            }))
    }

    fn shared_id(&self, share: verlet_inspect::ShareId) -> Result<ViewId, Error> {
        self.inspection
            .as_ref()
            .and_then(|s| s.view_id(share))
            .ok_or_else(|| Error::new(Code::ShareUnavailable, "This tab is no longer shared"))
    }

    pub fn inspect_requests(&mut self) {
        if let Some(reason) = self.inspection.as_ref().and_then(Server::failure) {
            // The switch follows the listener.
            let _ = self.toggle_sharing();
            self.error = Some(format!("Sharing stopped. {reason}"));
            return;
        }
        let Some(first) = self.inspection.as_ref().and_then(|s| s.next_request()) else {
            return;
        };
        self.sync_shared_views();
        let server = self.inspection.as_ref().unwrap();
        // Each enqueued request schedules a wake. Limit the work in one UI turn.
        let mut next = Some(first);
        let store = server.history();
        for _ in 0..8 {
            let Some(request) = next
                .take()
                .or_else(|| self.inspection.as_ref()?.next_request())
            else {
                break;
            };
            let store = store.clone();
            match request.query.clone() {
                Query::Parameter {
                    share_id,
                    request: action,
                } => {
                    let job = self
                        .shared_id(share_id)
                        .and_then(|id| self.parameter_request(id, share_id, action));
                    request.respond(async move {
                        let reply = job?.await?;
                        Ok(Output::Parameter(Box::new(reply)))
                    });
                }
                Query::Analyze(query) => {
                    request.respond(async move {
                        let interval = store.interval(&query)?;
                        Ok(Output::Analysis(Box::new(report::report(query, interval))))
                    });
                }
                Query::Signals {
                    share_id,
                    search,
                    offset,
                } => {
                    let result = self
                        .shared_id(share_id)
                        .and_then(|id| self.signal_page(id, share_id, search, offset));
                    request.respond(async move { result.map(Output::Signals) });
                }
                Query::Control { share_id, command } => {
                    let result = self
                        .shared_id(share_id)
                        .and_then(|id| self.control(id, share_id, command));
                    self.sync_parameter_access();
                    request.respond(async move { result.map(Output::Applied) });
                }
                Query::History(query) => {
                    request.respond(async move { store.query(query).map(Output::History) })
                }
                Query::List {} => {
                    let views = self.shared_views().collect();
                    request.respond(async move {
                        Ok(Output::List(Listing {
                            views,
                            partial: false,
                        }))
                    });
                }
                Query::Snapshot { share_id, chart_id } => {
                    let draft = self.shared_id(share_id).and_then(|id| {
                        self.draft_snapshot(id, chart_id).map_err(|_| {
                            Error::new(Code::Internal, "Could not capture the desktop view")
                        })
                    });
                    request.respond(async move {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{demo_desk, until};
    use std::{sync::mpsc, thread, time::Duration};
    use verlet_client::wait;
    use verlet_inspect::{AnalysisQuery, Client, Command, snapshot::Time};

    #[test]
    fn sharing_covers_existing_and_new_tabs_until_switched_off() {
        let mut desk = demo_desk();
        until(&mut desk, |w| {
            w.rows.iter().all(|r| r.live.latest().is_some())
        });
        let session = desk.active().work.session.clone();
        let id = desk.selected_view_id().unwrap();
        let w = &mut desk.active().work;
        w.rows[0].live = crate::model::Snapshot::new(
            (0..1000)
                .map(|i| {
                    let angle = std::f32::consts::TAU * (i % 20) as f32 / 20.;
                    verlet_core::WatchEvent::Sample(verlet_core::Sample {
                        sequence: i,
                        time_us: 4_001_000 + i * 1000,
                        value: verlet_core::Value::F32(angle.sin()),
                    })
                })
                .collect(),
        );
        w.freeze();
        w.rows[0].failure = Some("probe disconnected".into());
        let chart = w.charts.list()[0].id.0;
        let rows = w.rows.len();
        let (tx, rx) = mpsc::channel();
        desk.inspect_wake = Some(std::sync::Arc::new(move || {
            let _ = tx.send(());
        }));
        assert!(desk.inspection.is_none());
        desk.toggle_sharing().unwrap();
        desk.sync_shared_views();
        let share = desk.inspection.as_ref().unwrap().share_id(id).unwrap();
        desk.tabs
            .push(crate::Tab::new(session, &desk.pump).unwrap());
        desk.current = 1;
        let second = desk.selected_view_id().unwrap();
        desk.sync_shared_views();
        let other = desk.inspection.as_ref().unwrap().share_id(second).unwrap();
        assert_ne!(share, other);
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
                    assert!(list.views.iter().any(|v| v.share_id == other && v.selected));
                    assert_eq!(
                        Client.snapshot(other, None).await.unwrap().snapshot.view_id,
                        second
                    );
                    let full = Client.snapshot(share, None).await.unwrap();
                    assert!(full.capture_id.is_none());
                    assert_eq!(full.snapshot.view_id, id);
                    assert!(!full.snapshot.selected);
                    assert!(full.omitted.is_empty());
                    let Source::Live {
                        frozen: true,
                        watches,
                        ..
                    } = full.snapshot.source
                    else {
                        panic!("expected a frozen live tab")
                    };
                    assert_eq!(watches.len(), rows);
                    assert_eq!(watches[0].failure.as_deref(), Some("probe disconnected"));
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
                    assert_eq!(Client.history(query.clone()).await.unwrap(), events);
                    assert!(events.limited);
                    let analysis = AnalysisQuery {
                        share_id: share,
                        capture_id: query.capture_id,
                        chart_id: chart,
                        key: query.key,
                        start_us: Some(Time(4_001_000)),
                        end_us: Some(Time(5_000_000)),
                    };
                    let measured = Client.analyze(analysis.clone()).await.unwrap();
                    assert_eq!(measured.stats.valid, 1000);
                    assert_eq!(measured.spectrum.as_ref().unwrap().peaks[0].hz, 50.);
                    assert!((measured.frequency.as_ref().unwrap().hz - 50.).abs() < 0.001);
                    assert_eq!(
                        Client
                            .control(share, Command::Resume {})
                            .await
                            .unwrap_err()
                            .code,
                        Code::InvalidRequest
                    );
                    Client.control(share, Command::Select {}).await.unwrap();
                    Client
                        .control(
                            share,
                            Command::Focus {
                                chart_id: Some(chart),
                            },
                        )
                        .await
                        .unwrap();
                    let selected = Client
                        .control(
                            share,
                            Command::Cursors {
                                chart_id: chart,
                                key: "speed".into(),
                                a_us: Time(4_100_010),
                                b_us: Time(4_400_001),
                            },
                        )
                        .await
                        .unwrap();
                    assert_eq!(
                        selected.cursors_us,
                        Some([Time(4_100_000), Time(4_400_000)])
                    );
                    let snap = Client.snapshot(share, None).await.unwrap().snapshot;
                    assert!(snap.selected);
                    assert_eq!(
                        snap.selection.unwrap().cursors_us,
                        selected.cursors_us.unwrap()
                    );
                    assert_eq!(snap.charts.iter().filter(|c| c.visible).count(), 1);
                    Client
                        .control(share, Command::Focus { chart_id: None })
                        .await
                        .unwrap();
                    Client.control(share, Command::Resume {}).await.unwrap();
                    assert_eq!(Client.analyze(analysis).await.unwrap(), measured);
                    Client.control(other, Command::Select {}).await.unwrap();
                    let page = Client
                        .signals(other, Some("drive.status.mode".into()), 0)
                        .await
                        .unwrap();
                    let mode = &page.signals[0];
                    assert_eq!(mode.key, None);
                    let result = Client
                        .control(
                            other,
                            Command::Watch {
                                path: Some(mode.path.clone()),
                                capability: None,
                                select: vec![],
                                rate_hz: 100,
                                binding: Some("telemetry".into()),
                            },
                        )
                        .await
                        .unwrap();
                    assert_eq!(result.key.as_deref(), Some("mode"));
                    let plot = Client
                        .control(
                            other,
                            Command::Plot {
                                key: "speed".into(),
                                chart_id: None,
                            },
                        )
                        .await
                        .unwrap();
                    let formula = Command::Formula {
                        key: "magnitude".into(),
                        expression: "abs(speed)".into(),
                        driver: None,
                        previous: Default::default(),
                        chart_id: plot.chart_id,
                    };
                    Client.control(other, formula.clone()).await.unwrap();
                    assert!(Client.control(other, formula).await.is_err());
                    let edited = Client
                        .snapshot(other, plot.chart_id)
                        .await
                        .unwrap()
                        .snapshot;
                    assert_eq!(edited.charts[0].traces.len(), 2);
                    assert_eq!(edited.formulas.len(), 1);
                    assert_eq!(edited.formulas[0].key, "magnitude");
                    let change = Command::Edit {
                        chart_id: edited.charts[0].id,
                        edit: verlet_inspect::ChartEdit::Color {
                            key: "magnitude".into(),
                            color: "rgb(255 136 0)".into(),
                        },
                    };
                    Client.control(other, change).await.unwrap();
                    let proposal = verlet_inspect::Proposal::Record {
                        name: "wheel".into(),
                    };
                    let prepared = Client
                        .control(
                            other,
                            Command::Prepare {
                                proposal: proposal.clone(),
                            },
                        )
                        .await
                        .unwrap();
                    assert!(prepared.awaiting_confirmation);
                    let inspected = Client
                        .snapshot(other, plot.chart_id)
                        .await
                        .unwrap()
                        .snapshot;
                    assert_eq!(inspected.pending, Some(proposal));
                    let trace = inspected.charts[0]
                        .traces
                        .iter()
                        .find(|t| t.key == "magnitude")
                        .unwrap();
                    assert_eq!(trace.color, "#ff8800");
                    assert_eq!(
                        Client
                            .control(other, Command::Undo {})
                            .await
                            .unwrap_err()
                            .code,
                        Code::Busy
                    );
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
        assert!(desk.review.take().is_some());
        assert!(desk.media.job.is_none());
        assert_eq!(desk.tabs[0].work.rows.len(), rows);
        desk.current = 0;
        desk.close();
        desk.sync_shared_views();
        let server = desk.inspection.as_ref().unwrap();
        assert_eq!(server.share_id(id), None);
        assert_eq!(server.share_id(second), Some(other));
        check_tuning(&mut desk, &rx);
        let id = desk.selected_view_id().unwrap();
        desk.review = Some(
            desk.review_proposal(
                id,
                &verlet_inspect::Proposal::SaveWorkspace {
                    name: "example".into(),
                },
            )
            .unwrap(),
        );
        desk.toggle_sharing().unwrap();
        assert!(desk.inspection.is_none());
        assert!(desk.review.is_none());
        desk.toggle_sharing().unwrap();
        desk.sync_shared_views();
        assert_ne!(
            desk.inspection.as_ref().unwrap().share_id(second).unwrap(),
            other
        );
    }

    async fn check_sets(share: verlet_inspect::ShareId, other: verlet_inspect::ShareId) {
        use verlet_inspect::{Outcome, ParameterAction as A, ParameterResult as R};
        // Use the real socket, selected tab and mock controller. Restore the
        // captured baseline, then undo it through a second reviewed plan.
        let reply = Client
            .parameter(share, A::RestoreSet { attempt_id: None })
            .await
            .unwrap();
        let R::SetPreview(preview) = reply.parameter else {
            panic!()
        };
        assert_eq!(preview.rows.len(), 1);
        assert!(preview.rows[0].blocked.is_none());
        let mut plan_id = preview.plan_id;
        for undo in [true, false] {
            let request = A::ApplySet {
                plan_id,
                ids: vec!["motor.config".into()],
            };
            let reply = Client.parameter(share, request.clone()).await.unwrap();
            assert!(matches!(reply.parameter,R::SetStatus(s) if s.attempt_id == plan_id));
            let status = A::SetStatus {
                attempt_id: plan_id,
            };
            assert_eq!(
                Client
                    .parameter(other, status.clone())
                    .await
                    .unwrap_err()
                    .code,
                Code::EditExpired
            );
            let final_reply = tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let reply = Client.parameter(share, status.clone()).await.unwrap();
                    if let R::SetStatus(s) = &reply.parameter
                        && let Some(rows) = &s.rows
                    {
                        assert_eq!(rows[0].outcome, Outcome::Verified);
                        return reply;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(Client.parameter(share, request).await.unwrap(), final_reply);
            if undo {
                let reply = Client
                    .parameter(
                        share,
                        A::RestoreSet {
                            attempt_id: Some(plan_id),
                        },
                    )
                    .await
                    .unwrap();
                let R::SetPreview(p) = reply.parameter else {
                    panic!()
                };
                assert!(p.rows[0].blocked.is_none());
                plan_id = p.plan_id;
            }
        }
    }

    fn check_tuning(desk: &mut Desk, rx: &mpsc::Receiver<()>) {
        use verlet_inspect::{Change, Outcome, ParameterAction as A, ParameterResult as R};
        let id = desk
            .runtime
            .attach_mock(verlet_core::demo::tuning_target().unwrap())
            .unwrap();
        for _ in 0..2 {
            let session = desk.runtime.client().open(id).unwrap();
            desk.tabs
                .push(crate::Tab::new(session, &desk.pump).unwrap());
        }
        desk.current = desk.tabs.len() - 1;
        desk.active().parameters.sets.baseline = Some(
            verlet_inspect::sets::Document::parse(
                r#"version=1
name="PI"
[[parameters]]
id="motor.config"
fields=[{ name="kp", type="f32", value="0.5" }, { name="ki", type="f32", value="10" }]
"#,
            )
            .unwrap(),
        );
        desk.sync_shared_views();
        let server = desk.inspection.as_ref().unwrap();
        let selected = desk.selected_view_id().unwrap();
        let a = server.share_id(selected).unwrap();
        let b = server
            .share_id(desk.tabs[desk.current - 1].work.charts.document.view_id)
            .unwrap();
        let task = thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async move {
                let list=Client.parameter(a,A::List{}).await.unwrap();
                assert!(matches!(list.parameter,R::List{parameters} if parameters.len()==1 && parameters[0].read_only.is_none()));
                let read=|share|async move {
                    let reply=Client.parameter(share,A::Read{id:"motor.config".into()}).await.unwrap();
                    let R::Read{edit_id:Some(edit),..}=reply.parameter else {panic!()};
                    edit
                };
                let first=read(a).await;
                let other=read(b).await;
                let apply=|edit_id,name:&str,v:&str| A::Apply {
                    id:"motor.config".into(),edit_id,
                    changes:vec![Change{field:Some(name.into()),value:v.into()}]
                };
                assert!(Client.parameter(b,apply(other,"ki","7")).await.is_err());
                assert_eq!(Client.parameter(a,apply(other,"ki","7")).await.unwrap_err().code,Code::EditExpired);
                assert!(Client.parameter(a,apply(first,"ki","11")).await.is_err());
                let change=apply(first,"kp","1.8");
                let applied=Client.parameter(a,change.clone()).await.unwrap();
                assert!(matches!(&applied.parameter,R::Status(s) if s.outcome==Outcome::Verified));
                assert_eq!(Client.parameter(a,change).await.unwrap(),applied);
                assert_eq!(Client.parameter(a,A::Status{edit_id:first}).await.unwrap(),applied);
                assert!(Client.parameter(a,apply(first,"kp","1.9")).await.is_err());
                check_sets(a,b).await;
                Client.control(b,Command::Select{}).await.unwrap();
                let conflict=Client.parameter(b,apply(other,"ki","7")).await.unwrap();
                assert!(matches!(conflict.parameter,R::Status(s) if s.outcome==Outcome::Conflict));
                read(b).await
            })
        });
        while !task.is_finished() {
            if rx.recv_timeout(Duration::from_millis(10)).is_ok() {
                desk.inspect_requests();
                desk.sync_parameters()
            }
        }
        let edit = task.join().unwrap();
        desk.sync_parameters();
        for t in &desk.tabs[desk.tabs.len() - 2..] {
            assert_eq!(t.parameters.rows[0].active(0), "1.8");
            assert_eq!(t.parameters.rows[0].active(1), "10");
        }
        let request = A::Apply {
            id: "motor.config".into(),
            edit_id: edit,
            changes: vec![Change {
                field: Some("ki".into()),
                value: "7".into(),
            }],
        };
        let pending = desk
            .parameter_request(desk.selected_view_id().unwrap(), b, request)
            .unwrap();
        desk.toggle_sharing().unwrap();
        assert_eq!(wait(pending).unwrap_err().code, Code::EditExpired);
        desk.toggle_sharing().unwrap();
        desk.sync_shared_views();
    }
}
