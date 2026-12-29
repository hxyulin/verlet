#[test]
fn a_step_follows_the_size_of_the_active_value_and_stops_at_the_limits() {
    let limits = Some([0., 2.4]);
    assert_eq!(step("1.2", "1.2", limits, false, 1.).unwrap(), "1.3");
    assert_eq!(step("1.2", "1.2", limits, false, -10.).unwrap(), "0.2");
    assert_eq!(step("2.35", "1.2", limits, false, 1.).unwrap(), "2.4");
    assert_eq!(step("0.05", "1.2", limits, false, -1.).unwrap(), "0");
    assert_eq!(step("1.25", "1.2", limits, false, 1.).unwrap(), "1.35");
    assert_eq!(step("180", "180", None, false, 1.).unwrap(), "190");
    assert_eq!(step("0", "0", Some([-1., 1.]), false, 1.).unwrap(), "0.01");
    assert_eq!(step("7", "7", Some([0., 8.]), true, 10.).unwrap(), "8");
    assert_eq!(step("fast", "1", None, false, 1.), None);
}

// RXUI03-STUB D range
impl crate::Desk {
    pub(crate) fn page_range(&self, ui: &mut rxui::Ui<'_, Self>) {
        ui.label("Range · unavailable during migration");
    }
}
