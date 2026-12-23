use super::*;
use crate::layout::{Edit, SignalId, Source};
use verlet_core::ClockSource;

fn layout(n: usize) -> (Layout, usize) {
    let mut layout = Layout::default();
    let mut next = 0;
    for i in 0..n {
        let source = Source {
            id: SignalId::Raw(i),
            clock: ClockSource::Target,
            unit: None,
        };
        layout.add(&mut next, source, None);
    }
    (layout, next)
}

fn ids(layout: &Layout) -> Vec<Vec<usize>> {
    layout
        .rows()
        .iter()
        .map(|row| row.iter().map(|c| c.id.0).collect())
        .collect()
}

fn weights(layout: &Layout) -> Vec<u16> {
    layout.rows().iter().map(|row| row[0].weight).collect()
}

fn fit(layout: &Layout, available: f32) -> Fit {
    let slots = layout
        .rows()
        .iter()
        .map(|row| Slot {
            chart: row[0].id,
            base: 0.,
            content: 100.,
            lanes: 1,
        })
        .collect();
    Fit { slots, available }
}

fn close(a: &[f32], b: &[f32]) {
    assert!(
        a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1.5),
        "{a:?} is not {b:?}"
    );
}

#[test]
fn a_drop_pairs_two_charts_and_refuses_a_third() {
    let (mut l, mut next) = layout(4);
    let [a, b, c, d] = [1, 2, 3, 4].map(ChartId);
    let mut edit = |l: &mut Layout, e| l.apply(&mut next, e);
    edit(&mut l, Edit::Arrange(d, a, Edge::Left)).unwrap();
    assert_eq!(ids(&l), [vec![4, 1], vec![2], vec![3]]);
    assert!(!l.accepts(b, a, Edge::Right) && l.accepts(b, a, Edge::Below));
    assert!(edit(&mut l, Edit::Arrange(b, a, Edge::Right)).is_err());
    // The two charts of one row can trade places.
    edit(&mut l, Edit::Arrange(d, a, Edge::Right)).unwrap();
    assert_eq!(ids(&l), [vec![1, 4], vec![2], vec![3]]);
    // Above and below a paired chart mean the whole row.
    edit(&mut l, Edit::Arrange(c, d, Edge::Above)).unwrap();
    assert_eq!(ids(&l), [vec![3], vec![1, 4], vec![2]]);
    edit(&mut l, Edit::Arrange(a, d, Edge::Below)).unwrap();
    assert_eq!(ids(&l), [vec![3], vec![4], vec![1], vec![2]]);
}

#[test]
fn removing_the_left_chart_never_pairs_its_partner_with_another() {
    let (mut l, mut next) = layout(3);
    let [a, b, c] = [1, 2, 3].map(ChartId);
    l.apply(&mut next, Edit::Arrange(c, b, Edge::Right))
        .unwrap();
    l.apply(&mut next, Edit::Close(b)).unwrap();
    assert_eq!(ids(&l), [vec![1], vec![3]]);
    l.apply(&mut next, Edit::Arrange(c, a, Edge::Right))
        .unwrap();
    l.apply(&mut next, Edit::Duplicate(c)).unwrap();
    assert_eq!(ids(&l), [vec![1, 3], vec![4]]);
    // A trace that leaves its chart empty removes that chart too.
    l.apply(&mut next, Edit::Remove(a, SignalId::Raw(0)))
        .unwrap();
    assert_eq!(ids(&l), [vec![3], vec![4]]);
}

#[test]
fn reorder_moves_whole_rows_and_takes_a_chart_out_of_a_pair() {
    let (mut l, mut next) = layout(3);
    let [a, b, c] = [1, 2, 3].map(ChartId);
    l.apply(&mut next, Edit::Arrange(b, a, Edge::Right))
        .unwrap();
    l.apply(&mut next, Edit::Reorder(c, -1)).unwrap();
    assert_eq!(ids(&l), [vec![3], vec![1, 2]]);
    l.apply(&mut next, Edit::Reorder(c, -1)).unwrap();
    assert_eq!(ids(&l), [vec![3], vec![1, 2]]);
    l.apply(&mut next, Edit::Reorder(b, -1)).unwrap();
    assert_eq!(ids(&l), [vec![3], vec![2], vec![1]]);
}

#[test]
fn normalize_repairs_impossible_marks() {
    let (mut l, _) = layout(3);
    for c in &mut l.charts {
        c.beside = Some(9999);
    }
    l.normalize();
    assert_eq!(ids(&l), [vec![1, 2], vec![3]]);
    assert_eq!(l.charts[1].beside, Some(*SHARES.end()));
}

#[test]
fn a_divider_moves_two_rows_by_the_pointer_distance_and_no_others() {
    let (mut l, _) = layout(3);
    let before = l.clone();
    let fit = fit(&l, 900.);
    let mut drag = Resizing::default();
    assert!(
        drag.apply(&mut l, Resize::Begin(Grip::Row(ChartId(1), fit.clone())))
            .is_none()
    );
    assert!(drag.apply(&mut l, Resize::To(70.)).is_none());
    assert!(drag.apply(&mut l, Resize::To(120.)).is_none());
    close(&fit.heights(&weights(&l)).0, &[420., 180., 300.]);
    assert!(drag.changed(&l));
    // The neighbour stops at its minimum.
    let _ = drag.apply(&mut l, Resize::To(700.));
    close(&fit.heights(&weights(&l)).0, &[500., 100., 300.]);
    let _ = drag.apply(&mut l, Resize::To(-700.));
    close(&fit.heights(&weights(&l)).0, &[100., 500., 300.]);
    assert_eq!(drag.apply(&mut l, Resize::End), Some(before.clone()));
    assert_eq!(drag.apply(&mut l, Resize::End), None);
    // Escape and a return to the start both restore the first layout.
    for last in [Resize::Cancel, Resize::To(0.)] {
        let mut l = before.clone();
        let _ = drag.apply(&mut l, Resize::Begin(Grip::Row(ChartId(2), fit.clone())));
        let _ = drag.apply(&mut l, Resize::To(50.));
        let _ = drag.apply(&mut l, last);
        assert_eq!(l, before);
        assert_eq!(drag.apply(&mut l, Resize::End), None);
    }
}

#[test]
fn a_row_held_at_its_minimum_does_not_jump_when_another_moves() {
    let (mut l, _) = layout(3);
    l.charts[2].set_weight(250);
    let fit = fit(&l, 600.);
    close(&fit.heights(&weights(&l)).0, &[250., 250., 100.]);
    let mut drag = Resizing::default();
    let _ = drag.apply(&mut l, Resize::Begin(Grip::Row(ChartId(1), fit.clone())));
    let _ = drag.apply(&mut l, Resize::To(60.));
    close(&fit.heights(&weights(&l)).0, &[310., 190., 100.]);
}

#[test]
fn a_scrolling_stack_grows_the_row_above_the_divider() {
    let (mut l, _) = layout(4);
    let fit = fit(&l, 200.);
    assert_eq!(fit.heights(&weights(&l)).1, None);
    let mut drag = Resizing::default();
    let _ = drag.apply(&mut l, Resize::Begin(Grip::Row(ChartId(2), fit.clone())));
    let _ = drag.apply(&mut l, Resize::To(66.));
    close(&fit.heights(&weights(&l)).0, &[100., 166., 100., 100.]);
    assert_eq!(l.charts[1].height, 3);
}

#[test]
fn keys_add_up_in_one_step_and_a_pair_keeps_its_least_width() {
    let (mut l, mut next) = layout(2);
    l.apply(
        &mut next,
        Edit::Arrange(ChartId(2), ChartId(1), Edge::Right),
    )
    .unwrap();
    let before = l.clone();
    let grip = Grip::Column(ChartId(2), 1000.);
    let mut drag = Resizing::default();
    for _ in 0..3 {
        assert_eq!(drag.apply(&mut l, Resize::Nudge(grip.clone(), 16.)), None);
    }
    assert_eq!(l.charts[1].beside, Some(548));
    // Motion past the limit is not saved up for the way back.
    let _ = drag.apply(&mut l, Resize::Nudge(grip.clone(), 900.));
    assert_eq!(l.charts[1].beside, Some(680));
    let _ = drag.apply(&mut l, Resize::Nudge(grip, -100.));
    assert_eq!(l.charts[1].beside, Some(580));
    assert_eq!(drag.finish(&l), Some(before));
    l.apply(&mut next, Edit::Equalize(Some(ChartId(1))))
        .unwrap();
    assert_eq!(l.charts[1].beside, Some(EVEN));
}

#[test]
fn a_pair_shares_one_height_and_equalize_resets_all_rows() {
    let (mut l, mut next) = layout(3);
    l.apply(&mut next, Edit::Resize(ChartId(1), 3)).unwrap();
    l.apply(&mut next, Edit::Arrange(ChartId(3), ChartId(1), Edge::Left))
        .unwrap();
    assert_eq!(l.charts[0].weight, 3000);
    l.apply(&mut next, Edit::Resize(ChartId(1), 2)).unwrap();
    assert!(
        l.charts[..2]
            .iter()
            .all(|c| c.height == 2 && c.weight == 2000)
    );
    l.apply(&mut next, Edit::Equalize(None)).unwrap();
    assert_eq!(weights(&l), [UNIT, UNIT]);
}

#[test]
fn a_share_stored_in_a_wide_window_leaves_both_charts_their_least_width() {
    // 20 % of 1600 pixels is 320. A smaller window shows more of it.
    assert_eq!(shown_share(200, 1600.), 0.2);
    assert_eq!(shown_share(200, 800.), 0.4);
    assert_eq!(shown_share(800, 800.), 0.6);
    assert_eq!(shown_share(200, 640.), 0.5);
    // Before the first layout the width is unknown.
    assert_eq!(shown_share(200, 0.), 0.2);

    let (mut l, mut next) = layout(2);
    l.apply(
        &mut next,
        Edit::Arrange(ChartId(2), ChartId(1), Edge::Right),
    )
    .unwrap();
    l.charts[1].beside = Some(200);
    let grip = Grip::Column(ChartId(2), 800.);
    let mut drag = Resizing::default();
    let _ = drag.apply(&mut l, Resize::Begin(grip));
    // The divider moves from where it shows. A press changes nothing.
    let _ = drag.apply(&mut l, Resize::To(0.));
    assert_eq!(l.charts[1].beside, Some(200));
    let _ = drag.apply(&mut l, Resize::To(40.));
    assert_eq!(l.charts[1].beside, Some(450));
    let _ = drag.apply(&mut l, Resize::Cancel);
    // The least share is 0.4384 here, which thousandths cannot hold.
    let grip = Grip::Column(ChartId(2), 730.);
    let _ = drag.apply(&mut l, Resize::Begin(grip));
    let _ = drag.apply(&mut l, Resize::To(0.));
    assert_eq!(l.charts[1].beside, Some(200));
}
