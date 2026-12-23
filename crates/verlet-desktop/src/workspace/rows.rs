//! Chart rows in a workspace extension. Older versions keep the extension
//! and read the coarse `height` of each chart. An entry that no longer fits
//! the charts is ignored, so an edited file always opens.
use crate::charts::Chart;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use verlet_ui::layout::rows::{SHARES, UNIT, WEIGHTS, steps};

const KEY: &str = "verlet_chart_rows_v1";

#[derive(Default, Deserialize, Serialize, PartialEq)]
struct Entry {
    /// Row height in thousandths, when `height` alone does not say it.
    #[serde(skip_serializing_if = "Option::is_none")]
    weight: Option<u16>,
    /// The chart to the left in the same row.
    #[serde(skip_serializing_if = "Option::is_none")]
    beside: Option<String>,
    /// That chart's share of the row width, in thousandths.
    #[serde(skip_serializing_if = "Option::is_none")]
    share: Option<u16>,
}

/// `ids` are the stored IDs of `charts`, in the same order.
pub fn save(ids: &[&str], charts: &[Chart], extensions: &mut toml::Table) -> Result<(), String> {
    let mut entries = BTreeMap::new();
    for (i, (id, chart)) in ids.iter().zip(charts).enumerate() {
        let left = i.checked_sub(1).filter(|_| chart.beside.is_some());
        let entry = Entry {
            weight: Some(chart.weight).filter(|&w| w != u16::from(chart.height) * UNIT),
            beside: left.map(|left| ids[left].to_owned()),
            share: chart.beside.filter(|_| left.is_some()),
        };
        if entry != Entry::default() {
            entries.insert(*id, entry);
        }
    }
    if entries.is_empty() {
        extensions.remove(KEY);
    } else {
        let value = toml::Value::try_from(entries).map_err(|e| e.to_string())?;
        extensions.insert(KEY.into(), value);
    }
    Ok(())
}

/// Apply the saved rows. The caller normalizes the layout afterwards.
pub fn load(ids: &[&str], charts: &mut [Chart], extensions: &toml::Table) {
    let Some(entries) = extensions.get(KEY).and_then(toml::Value::as_table) else {
        return;
    };
    for (i, (id, chart)) in ids.iter().zip(charts).enumerate() {
        let Some(entry) = entries
            .get(*id)
            .cloned()
            .and_then(|value| value.try_into::<Entry>().ok())
        else {
            continue;
        };
        // A different `height` is a later edit by hand or an older version.
        if let Some(weight) = entry.weight
            && WEIGHTS.contains(&weight)
            && steps(weight) == chart.height
        {
            chart.set_weight(weight);
        }
        if i > 0 && entry.beside.as_deref() == Some(ids[i - 1]) {
            chart.beside = Some(
                entry
                    .share
                    .filter(|share| SHARES.contains(share))
                    .unwrap_or(UNIT / 2),
            );
        }
    }
}
