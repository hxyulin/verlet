mod range;
mod sets;

enum Item<'a> {
    Group(String),
    Row(usize, &'a str),
}

/// Rows below the first segments that they share, as `tuning.drive`.
fn items<'a>(ids: impl Iterator<Item = (usize, &'a str)>) -> Vec<Item<'a>> {
    let mut list = Vec::new();
    let mut last = None;
    for (i, id) in ids {
        let depth = id.split('.').count().saturating_sub(1).min(2);
        let at = id
            .match_indices('.')
            .nth(depth.saturating_sub(1))
            .map_or(0, |(at, _)| at);
        let group = &id[..if depth == 0 { 0 } else { at }];
        if last != Some(group) && !group.is_empty() {
            list.push(Item::Group(group.to_owned()));
        }
        last = Some(group);
        list.push(Item::Row(i, id[group.len()..].trim_start_matches('.')));
    }
    list
}

#[test]
fn rows_group_by_the_segments_before_their_name() {
    let ids = [
        "tuning.drive.kp",
        "tuning.drive.fl.sign",
        "tuning.lift.limit",
        "motor.kp",
        "gain",
    ];
    let text: Vec<_> = items(ids.into_iter().enumerate())
        .iter()
        .map(|item| match item {
            Item::Group(name) => format!("[{name}]"),
            Item::Row(i, name) => format!("{i} {name}"),
        })
        .collect();
    assert_eq!(
        text,
        [
            "[tuning.drive]",
            "0 kp",
            "1 fl.sign",
            "[tuning.lift]",
            "2 limit",
            "[motor]",
            "3 kp",
            "4 gain"
        ]
    );
}

// RXUI03-STUB D page_parameters
impl crate::Desk {
    pub(crate) fn page_parameters(&self, ui: &mut rxui::Ui<'_, Self>) {
        ui.label("Tuning · unavailable during migration");
    }
}

// RXUI03-STUB D experiment_dialog
impl crate::Desk {
    pub(crate) fn experiment_dialog(&self, ui: &mut rxui::Ui<'_, Self>) {
        ui.label("Experiment · unavailable during migration");
    }
}
