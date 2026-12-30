use super::{Desk, Row, WatchAction};
use crate::workspace::Active;
use verlet_inspect::{Code, Error, Proposal, snapshot::ViewId};

#[derive(Clone, PartialEq)]
enum Action {
    Watch(WatchAction),
    SaveWorkspace,
    Update(usize, verlet_core::WatchOptions),
    Trigger(crate::scope::Draft),
}

#[derive(Clone, PartialEq)]
pub(crate) struct Review {
    pub view: ViewId,
    pub proposal: Proposal,
    session: Option<crate::SessionId>,
    action: Action,
    detail: String,
    affected: Vec<String>,
}

fn invalid(message: &str) -> Error {
    Error::new(Code::InvalidRequest, message)
}

fn filename(stem: &str, extension: &str) -> Result<String, Error> {
    if stem.is_empty()
        || stem.len() > 80
        || stem.trim() != stem
        || !stem
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
    {
        return Err(invalid(
            "Suggest a name up to 80 bytes using letters, numbers, spaces, - or _. Omit paths and extensions.",
        ));
    }
    Ok(format!("{stem}.{extension}"))
}

impl Desk {
    pub(crate) fn review_proposal(
        &self,
        view: ViewId,
        proposal: &Proposal,
    ) -> Result<Review, Error> {
        if self.selected_view_id() != Some(view) {
            return Err(invalid("Select this tab first"));
        }
        let active = self
            .board()
            .ok_or_else(|| invalid("Choose a live or replay tab"))?;
        let live = || match active {
            Active::Live(work) => Ok(work),
            Active::Replay(_) => Err(invalid("Choose a live tab")),
        };
        let node = |key: &str| {
            active
                .inputs()
                .get(key)
                .and_then(|i| i.id.raw())
                .ok_or_else(|| invalid("Choose a raw watch key"))
        };
        let connected = || {
            let w = live()?;
            if !self.tabs[self.current].connected {
                return Err(invalid("Reconnect the live tab first"));
            }
            Ok(w)
        };
        let (action, detail) = match proposal {
            Proposal::UpdateWatch {
                key,
                rate_hz,
                binding,
            } => {
                let work = connected()?;
                let index = node(key)?;
                let row = work
                    .row(index)
                    .ok_or_else(|| invalid("Watch unavailable"))?;
                let signal = work.nodes[index]
                    .signal
                    .as_ref()
                    .ok_or_else(|| invalid("Signal unavailable"))?;
                let route = match binding {
                    Some(name) => name.parse().map_err(|_| invalid("Invalid binding"))?,
                    None => row.binding.clone(),
                };
                let options = verlet_core::WatchOptions::new(*rate_hz).binding(route.clone());
                let selected = options
                    .resolve(&signal.id, work.session.bindings(&signal.id))
                    .map_err(|e| invalid(&e.to_string()))?;
                if let Some(spec) = selected.subscription {
                    work.charts
                        .validate_clock(crate::charts::SignalId::Raw(index), spec.clock)
                        .map_err(|e| invalid(&e))?;
                }
                if row.running() && row.binding == route && row.options.rate_hz == *rate_hz {
                    return Err(invalid(
                        "This watch is already running at that rate and binding",
                    ));
                }
                let detail = format!(
                    "{} · {} Hz on {}\nThis replaces the watch history.",
                    work.nodes[index].path, rate_hz, route
                );
                (Action::Update(index, options), detail)
            }
            Proposal::Trigger {
                key,
                level,
                hysteresis,
                falling,
                before_ms,
                after_ms,
            } => {
                use crate::trigger::Slope;
                let work = connected()?;
                let index = node(key)?;
                if work.trigger.draft.is_some()
                    || work.trigger.status().is_some()
                    || work.trigger.capture.is_some()
                {
                    return Err(Error::new(
                        Code::Busy,
                        "Finish or clear the current trigger first",
                    ));
                }
                if work.digital(index) && (level.is_some() || hysteresis.is_some()) {
                    return Err(invalid("Boolean triggers have no level or hysteresis"));
                }
                let threshold = level.clone().unwrap_or_default();
                let band = hysteresis.clone().unwrap_or_default();
                if [&threshold, &band]
                    .iter()
                    .any(|s| s.len() > 48 || s.chars().any(char::is_control))
                {
                    return Err(invalid("Use a short numeric threshold and hysteresis"));
                }
                let draft = crate::scope::Draft {
                    node: index,
                    slope: if *falling {
                        Slope::Falling
                    } else {
                        Slope::Rising
                    },
                    fields: [threshold, band, before_ms.to_string(), after_ms.to_string()],
                    error: None,
                };
                work.plan(&draft).map_err(|e| invalid(&e))?;
                let direction = if *falling { "Falling" } else { "Rising" };
                let mut detail = format!("{}\n{direction} edge", work.nodes[index].path);
                if !work.digital(index) {
                    detail.push_str(&format!(
                        " at {} · hysteresis {}",
                        draft.fields[0],
                        hysteresis.as_deref().unwrap_or("0")
                    ));
                }
                detail.push_str(&format!("\n{before_ms} ms before · {after_ms} ms after"));
                (Action::Trigger(draft), detail)
            }
            Proposal::SaveWorkspace { name } => {
                if self.dashboard.saving.is_some() {
                    return Err(Error::new(Code::Busy, "A workspace save is in progress"));
                }
                (Action::SaveWorkspace, filename(name, "verlet.toml")?)
            }
            Proposal::Record { name } => {
                let work = live()?;
                if self.media.job.is_some()
                    || !self.tabs[self.current].connected
                    || !work.rows.iter().any(Row::running)
                {
                    return Err(invalid(
                        "Recording requires active watches and no other recording",
                    ));
                }
                (Action::Watch(WatchAction::Record), filename(name, "mcap")?)
            }
            Proposal::StopWatch { key } | Proposal::RemoveWatch { key } => {
                let work = live()?;
                let index = node(key)?;
                let row = work
                    .row(index)
                    .ok_or_else(|| invalid("Watch unavailable"))?;
                let action = if matches!(proposal, Proposal::StopWatch { .. }) {
                    if !row.running() {
                        return Err(invalid("Watch already stopped"));
                    }
                    WatchAction::Stop(index)
                } else {
                    WatchAction::Remove(index)
                };
                (Action::Watch(action), work.nodes[index].path.clone())
            }
        };
        Ok(Review {
            affected: match &action {
                Action::Watch(a) => self.affected_formulas(*a),
                _ => Vec::new(),
            },
            view,
            proposal: proposal.clone(),
            session: live().ok().map(|work| work.id),
            action,
            detail,
        })
    }

    fn accept_review(&mut self, cx: &mut rxui::Cx<'_, Self>) {
        let Some(review) = self.review.take() else {
            return;
        };
        // A disconnect, workspace reload or changed watch must invalidate the request.
        if self.control_dialog_open()
            || self
                .review_proposal(review.view, &review.proposal)
                .as_ref()
                .ok()
                != Some(&review)
        {
            self.error = Some("The tab changed. Prepare the request again.".into());
            return;
        }
        match review.action {
            Action::Watch(WatchAction::Record) => self.save_dialog(&review.detail, None, cx),
            Action::Watch(action) => self.run_watch_action(action, cx),
            Action::Update(index, options) => {
                let tab = &mut self.tabs[self.current];
                tab.error = tab.work.watch(index, options, false, &self.pump).err();
                if tab.error.is_none() {
                    tab.select(index);
                }
            }
            Action::Trigger(draft) => {
                let tab = &mut self.tabs[self.current];
                tab.error = tab.work.arm(draft, &self.pump).err();
                self.show_chart_page();
            }
            Action::SaveWorkspace => {
                self.dashboard.open = true;
                self.suggest_dashboard_name(&review.detail, cx);
            }
        }
    }
}

impl Desk {
    pub(crate) fn page_review(&self, ui: &mut rxui::Ui<'_, Self>) {
        use verlet_ui::style::{heading, line, quiet, small};
        let Some(review) = self.review.clone() else {
            return;
        };
        let (title, warning, accept) = match &review.action {
            Action::Watch(WatchAction::Stop(_)) => (
                "Stop watch?",
                "These formulas will stop updating",
                "Stop watch",
            ),
            Action::Watch(WatchAction::Remove(_)) => (
                "Remove watch?",
                "This also deletes these formulas",
                "Remove watch",
            ),
            Action::Watch(WatchAction::Record) => (
                "Record active watches?",
                "This recording will omit these inputs",
                "Choose file…",
            ),
            Action::Trigger(_) => ("Arm trigger?", "", "Arm"),
            Action::Update(..) => ("Update watch?", "", "Update watch"),
            Action::SaveWorkspace => ("Save workspace as?", "", "Choose file…"),
        };

        ui.column()
            .width(460.)
            .padding(14.)
            .gap(12.)
            .accessibility_label(title)
            .key("client-proposal")
            .show(|ui| {
                small(ui, "Local client request");
                heading(ui, title);
                ui.scroll().fill_width().max_height(140.).show(|ui| {
                    small(ui, review.detail.clone()).wrap();
                });
                if !review.affected.is_empty() {
                    small(ui, warning).wrap();
                    ui.scroll().fill_width().max_height(180.).show(|ui| {
                        small(ui, review.affected.join(", ")).wrap();
                    });
                }
                line(ui)
                    .key((
                        review.view,
                        review.session,
                        title,
                        review.detail.clone(),
                        review.affected.clone(),
                    ))
                    .fill_width()
                    .show(|ui| {
                        ui.spacer();
                        quiet(ui, "Cancel")
                            .key("cancel-proposal")
                            .on_click(Desk::cancel_dialog);
                        ui.button(accept)
                            .key("accept-proposal")
                            .on_click(move |d, cx| {
                                if d.review.as_ref() == Some(&review) {
                                    d.accept_review(cx);
                                    cx.notify();
                                }
                            });
                    });
            });
    }
}

#[cfg(test)]
mod tests {
    use crate::tests::demo_desk;
    use rxui::{Find, Key};
    use verlet_inspect::{Command, Proposal};

    #[test]
    #[ignore = "requires a GPU adapter and system fonts"]
    fn only_a_native_click_can_remove_a_watch() {
        let mut desk = demo_desk();
        let id = desk.selected_view_id().unwrap();
        let share = "c9315616-9151-4e93-8b57-b34dcbf1bbdb".parse().unwrap();
        let command = Command::Prepare {
            proposal: Proposal::RemoveWatch {
                key: "speed".into(),
            },
        };
        desk.control(id, share, command.clone()).unwrap();
        let mut ui = crate::tests::rendered(desk, [1180., 780.]);

        ui.settle();
        ui.click(Find::key("cancel-proposal"));
        assert!(ui.read(|d| d.review.is_none() && d.tabs[0].work.rows.len() == 2));
        for escape in [true, false] {
            ui.update(|d, cx| {
                d.control(id, share, command.clone()).unwrap();
                cx.notify();
            });
            if escape {
                ui.key(Key::Escape);
            } else {
                ui.click_at([1., 1.]);
                assert!(ui.read(|d| d.tabs[0].work.rows.len() == 2));
                ui.key(Key::Escape);
            }
            assert!(ui.read(|d| d.review.is_none() && d.tabs[0].work.rows.len() == 2));
        }
        ui.update(|d, cx| {
            d.control(id, share, command).unwrap();
            cx.notify();
        });
        ui.settle();
        ui.click(Find::key("accept-proposal"));
        assert!(ui.read(|d| d.review.is_none() && d.tabs[0].work.rows.len() == 1));
        let key = ui.read(|d| {
            d.desktop_snapshot(id).unwrap().charts[0].traces[0]
                .key
                .clone()
        });
        for proposal in [
            Proposal::UpdateWatch {
                key: key.clone(),
                rate_hz: 50,
                binding: None,
            },
            Proposal::Trigger {
                key: key.clone(),
                level: Some("1000000".into()),
                hysteresis: None,
                falling: false,
                before_ms: 100,
                after_ms: 500,
            },
        ] {
            ui.update(|d, cx| {
                d.control(id, share, Command::Prepare { proposal }).unwrap();
                cx.notify();
            });
            ui.settle();
            ui.click(Find::key("accept-proposal"));
        }
        assert!(ui.read(|d| d.tabs[0].work.rows[0].options.rate_hz == 50
            && d.tabs[0].work.trigger.status().is_some()));
        assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
    }
}
