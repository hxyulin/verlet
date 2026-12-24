# Desktop onboarding

This proposal expands the [guided motor demo](desktop-startup.md#guided-motor-demo).
The desktop still uses the Get started panel.

## Decisions

1. Run the guide in its own private desk with its own runtime. It never
   becomes a tab beside real sessions.
2. Draw a second, lilac pointer that acts out each task. It sends no input
   and changes no data. The user's own pointer keeps working.
3. Make every control outside the current task inert.
4. Finish a task when the workspace reaches the wanted state, however the
   user got there.
5. Read the visible bounds of each target from its RXUI anchor.

## What the user sees

**Welcome** appears on the first empty launch. It offers **Start guide**,
**Connect a board…**, **Open a file…** and **Skip to Home**. The update policy,
**Command line…** and **Settings…** stay in the footer.

**The guide** shows one simulated motor, the Browser and one chart. A bar
above them holds three progress marks, the current task, **Show me** and
**End guide**. The bar stays in one place and never covers the chart.

| Task | Text in the bar | Live controls | Done when |
| --- | --- | --- | --- |
| 1 | **Drag command onto the chart.** It's the speed the motor was asked for. You can also choose + Trace. | The `command` row, the chart as a drop target, **+ Trace** | One chart shows both `speed` and `command` |
| 2 | **Choose Freeze.** The picture stops so you can read it. The motor keeps running. | **Freeze** | The workspace is frozen |
| 3 | **Speed peaked at 11.5 rad/s. You asked for 10 rad/s.** Choose Live to follow the motor again. | **Live** | The workspace follows live data |

Both numbers in task 3 come from the newest complete trial in the frozen
history, through the existing `Compare::found`. Circle that peak on the chart.
Start task 2 only when a complete trial exists. Until then the bar says
**Waiting for the motor to finish one run.** A trial takes 1.5 seconds. The first complete one can take 3 seconds
because the first observed trial may already be in progress. If sampling
stops or no trial completes within 6 seconds, offer **Restart guide** and
**End guide**. Never substitute a preset result.

**The end** offers **Connect a board…**, **Open a file…**, **Explore the demo**
and **Home**. **Explore the demo** opens the existing PI demo in an ordinary
tab with every control available. Leave gain changes to that tab. Writing to a
controller should not be part of anyone's first minute.

## The virtual cursor

The pointer uses the theme's `Focus` color, which also marks drop targets.
It is larger than a system pointer and has a halo that grows on a press. A
ring in the same color stays on the control to use after the pointer leaves.

- Play once after 0.7 seconds. Allow 1.8 seconds to read the peak in task 3. For task 1 it travels to
  `command`, presses, carries a dashed copy of the name to the chart, releases
  and fades. The chart itself doesn't change.
- Any press or key cancels the pending or running demonstration. Plain pointer movement
  doesn't, so a hand resting on the mouse won't hide the hint.
- **Show me** replays it. It also replays after two misplaced presses and
  once after 14 idle seconds. It never loops.
- Compute each frame from the elapsed time and the current bounds of the
  targets. Resizing the window mid-play then needs no special case.
- If a target has no bounds, hide the pointer and ring. The text still
  explains the task.

Never move the system pointer. Never send synthetic events through
`Ui::pointer`. That call would change hover, focus and pointer capture.

Draw the pointer in an absolute child above the workspace with
`PointerEvents::None`. Don't use a `popover`. Popovers flip and clamp near the
window edge, and an open one consumes Escape. Keep the layer in its own small
view so that an animation frame doesn't evaluate the whole desk again.

## Restricting the workspace

Add one helper to the inner desk and use it where the controls are built:

```rust
fn gate(&self, control: Control, element: Element) -> Element {
    element.inert(self.lesson.as_ref().is_some_and(|l| !l.allows(control)))
}
```

`inert` blocks the pointer, the keyboard and assistive actions and removes the
subtree from semantics. Layout and painting stay. Dim gated controls to 42%
opacity. Keep the traces at full contrast.

- Gate siblings. A child can't leave an inert parent.
- Keep the chart container live and gate what is inside it. An inert chart
  gets no hover events, so `TraceDrag` would never see the drop.
- Hide Watches, Tuning, the session bar, the tab strip and the trial table.
- Return early from `Desk::toggle_plot` during a lesson. The tree handles
  Space on its container, so a gate on the rows doesn't cover it.
- In the **+ Trace** picker, leave only `command` available.
- Count `guide` and `lesson` in `control_dialog_open()`. That one change
  disables the commands behind shortcuts and native menus, ignores dropped
  files and refuses parameter writes from shared clients.

A press on a gated control pulses the ring. Put this listener on the guide
root, which receives presses that inert children skip.

## Isolation

`Desk` gains `guide: Option<Guide>`. `Guide` owns a second `Entity<Desk>`,
the current task and the anchors. While it is open, the outer desk draws only
the guide.

| Concern | Why the inner desk is safe |
| --- | --- |
| Sessions and probes | It has its own `Runtime` holding only `pi-demo`. Ending the guide shuts that runtime down. |
| Recent files, last layout, resume | Its `Preferences` have no path, so `save` does nothing. |
| Sharing and agents | It has no inspection server. Agents can't list or drive it. |
| The 32-row watch limit | Rows are counted per desk. |

Three connections remain. The application's wake handler must also refresh the
inner desk. The inner `Pump` needs a wake handle. If a real session fails or
a recording stops while the guide covers it, the bar must say so. Real sessions
and recordings otherwise keep running.

Start from the existing tuning demo. It puts `speed` and `command` in separate
charts, so close the `command` chart and keep its watch running.

A tab inside the outer desk would also work, but needs exceptions in autosave,
resume, sharing, tab switching, commands and the row limit. Each missed one
would leak the demo into real work.

## Leaving and returning

- On first launch, **End guide**, **Skip to Home** and Escape go to Home.
  When opened through Help, End and Escape restore the previous view and
  focus. Avoid calling `show_home` on entry because that clears resume.
- Escape first cancels a drag in progress, then closes an open picker, then
  leaves.
- Reuse the `guided` preference. Set it on Skip, on End, on completion or when
  a real file or session opens. Quitting halfway leaves it unset, so Welcome returns.
- Don't save the task number. Starting again takes a few seconds.
- **Help → Welcome to Verlet** and a Home entry reopen it through a temporary
  field. Today **Get started** sets `guided = false` in memory. Any later save
  would store that, and automatic update checks stop while it is false.
- Builds without the `mock` feature omit **Start guide**.

## Keyboard, screen readers and reduced motion

- At the start of a task, move focus to its control if the user last used the
  keyboard. Otherwise focus the task text.
- **+ Trace** is the keyboard route for task 1. Space on a Browser row opens
  a second chart for a new signal, so it cannot complete the comparison.
- Mark the task text as a polite live region. Hide the pointer and ring from
  semantics.
- With reduced motion, draw no moving pointer. Put **1** on `command`, **2** on
  the chart and a dashed outline around the drop area. Tasks 2 and 3 use only
  the ring.

## RXUI

The [pinned RXUI revision](https://github.com/hxyulin/rxui/tree/6514bccb0fa177c7da417af55165754ee6e6fc98)
has the APIs the guide needs.

| Need | RXUI API |
| --- | --- |
| Block controls | `Element::inert` |
| Overlay that ignores input | `absolute`, `z_index`, `PointerEvents::None` |
| Timing | `frame_time`, `request_animation_frame`, `Easing::apply` |
| Reduced motion | `ViewContext::reduce_motion` |
| Announcements | `accessibility_live` |
| Target bounds | `AnchorHandle::bounds(cx)` |

Read `bounds(cx)` in a small overlay view. Use `visible` for the ring and
pointer. RXUI reevaluates the view as the target moves during scrolling or
resizing. Keep the overlay out of the layout so it cannot move its target.
If the target is hidden, inert or fully clipped, the handle returns `None`.
Wait for the target to become visible before showing the pointer.

Wrap the Freeze button in a plain row and anchor the row. In a narrow pane the
button sits inside `tooltip`, which binds its own anchor. Keep the cursor a
child of the desk so Escape still reaches the current task.

## Delivery and checks

1. Add the private desk, the gate, the three tasks and the exits. Use static
   rings and numbers. This is already a complete guide.
2. Animate the pointer between the visible anchors.

Test with `TestUi`:

- The demonstration leaves the charts, focus, hover and capture unchanged.
- Drag and **+ Trace** both finish task 1. A drop outside the chart doesn't.
- In each task, every other control rejects clicks, keys and semantic actions.
- Shortcuts, native menu commands, file drops and agent requests do nothing.
- Escape cancels a drag, closes the picker and leaves, in that order.
- `desktop.json` differs only in `guided` after a complete run with a real
  layout stored. An open real session still receives samples.
- The guide fits at 960 × 660 in dark, light and high contrast.

Then watch a few people who have never used Verlet. Look for hesitation in
task 1 and for anyone who tries to grab the lilac pointer.

The interactive prototype for this design is a local file,
`target/design/onboarding.html`. Git ignores that folder.
