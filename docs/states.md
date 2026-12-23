# State history

The desktop **States** view shows bools and integer codes over time. It
reports when a sampled value changed, how long it was held and where
observations are missing. It works on live watches and MCAP recordings.

## Try it on the demo

```sh
cargo run -p verlet-desktop --features mock
```

1. Choose **Try demo** on Home, then **States** above the charts. With no state watches yet, the page
   lists signals you can watch. Choose **Watch** next to `drive.status.mode`.
2. Choose **+ State** and watch `drive.status.enabled`. The mode cycles
   through 0, 1, 2 and 3 every four seconds. Codes appear as numbers.
3. Click the left arrow to go to the previous change. The view freezes and
   pans to it. Acquisition and **Latest** continue.
4. Find `Gap ×6` in the list. The mode was 2 before the loss and 3 after it.
   Verlet lists the gap and does not report a 2 → 3 change.
5. Choose **Charts**. The motor plots mark the same target time. **Live**
   releases it and follows new samples.

To try a recording, choose **Record** with both watches running, then
**Stop** after a few seconds. Open the file and open **States**. The
arrows search the whole recording and move the playhead to each change.

## Choose signals

A live tab lists watched bools, integers without a unit and
[enum signals](firmware-sdk.md#enum-signals). State lanes and changes use
the first declared name for each tag. Hover a held value to see its number.
An integer with a unit and no labels, such as `sim.counter`, counts as a measurement.
A recording lists matching fields without adding them to a chart.
**Search signals** narrows both the browser and this list. The view shows at
most 32 fields.

## Read a change

A sampled change happened somewhere between two observations. The list
gives both source timestamps.

| Column | Meaning |
| --- | --- |
| **Last before** | The last sample with the old value |
| **First after** | The first sample with the new value |
| **Held for** | The shortest and longest time the new value could have lasted |

**Held for** has no upper limit if the state runs into a gap or the end of
the retained history. In the strip, a fill covers the sampled time and a
thin line covers the interval that contains the change. Zoom in to see it.
A pulse between two samples leaves no trace.

A gap interrupts the strip with a short warning bar. The values on either
side are separate observations, even if they are equal. A history that
begins partway through a state gives no change for that state.

## Check timing

Select a signal name to list its changes and gaps, newest first. The
header shows the requested rate, the median interval between adjacent
samples and the number of missing observations. **Longest** jumps to the
sample that ended the longest interval. Intervals across a gap do not count.

These figures cover the retained history of a live watch, at most
10 seconds or 10,000 observations. For a recording they cover the visible window.
Scroll over a strip to change the window. **Next change** and **Previous
change** read at most 50,000 recorded observations at a time. If they find
nothing, they stop there. Step again to continue.

## Shared selected time

Charts and strips resolve one instant per source clock, in this order.

1. The pointer over a chart or strip
2. A pinned time, or else the active A or B cursor
3. The replay playhead, or else the latest live observation

Click a strip or list row to pin its time. **Unpin** or Escape on a
focused strip releases it. A pin is an absolute source time in microseconds
and stays put when you zoom or pan. Following live data, playing or seeking
clears it. Moving an A/B cursor also takes over from a pin.

Host and target clocks have separate strips and selected times. Selecting
a target time never moves the host time. Each tab keeps its own selection.
[Workspace files](workspaces.md) store neither the selection nor the open view.

A value printed in muted text comes from a sample before the selected time
or from between two samples. Hover over it for the sample time.

## Implementation

[Timeline](../crates/verlet-desktop/src/states.rs) reads the bounded desktop
history and keeps no samples of its own. The
[view](../crates/verlet-desktop/src/view/charts/states.rs) uses the chart
windows and handlers. `Board::selected_time` in the
[chart view](../crates/verlet-desktop/src/view/charts.rs) is the only
place that resolves the shared instant. It takes a clock and returns
nothing if that clock has no observation yet.

```sh
cargo test -p verlet-desktop --features mock states
cargo test -p verlet-desktop --features mock native_controls -- --ignored
```
