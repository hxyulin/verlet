use verlet_core::{Binding, Operation};
fn blocked(op: Operation, binding: Option<&Binding>) -> Option<String> {
    let Some(binding) = binding else {
        return Some(format!("No {op} binding"));
    };
    match &binding.status {
        Availability::Available => None,
        status => Some(
            status
                .reason()
                .map_or_else(|| format!("{op} is {status}"), str::to_owned),
        ),
    }
}

use verlet_core::{Availability, tree::OperationView};
#[cfg(test)]
use verlet_core::{
    Descriptor, Signature,
    tree::{Content, NodeRef},
};
fn unreachable(operations: &[OperationView<'_>]) -> Option<&'static str> {
    let mut routes = operations.iter().flat_map(|o| &o.bindings).peekable();
    if routes.peek().is_none() {
        return Some("unbound");
    }
    if routes.any(|b| b.status == Availability::Available) {
        return None;
    }
    let first = operations.iter().find_map(OperationView::route)?;
    Some(match first.status {
        Availability::Blocked(_) => "blocked",
        Availability::Unsupported(_) => "unsupported",
        Availability::Unknown | Availability::Available => "unknown",
    })
}
fn ending(text: &str, fits: usize) -> String {
    let n = text.chars().count();
    if n <= fits {
        return text.to_owned();
    }
    let rest = text.chars().skip(n - fits.saturating_sub(1).min(n));
    format!("…{}", rest.collect::<String>())
}

/// The longest end of a dotted path that fits, cut between components. The
/// last `keep` components always stay.
fn path_end(path: &str, keep: usize, fits: usize) -> usize {
    let last = path
        .rmatch_indices('.')
        .nth(keep.saturating_sub(1))
        .map_or(0, |(i, _)| i + 1);
    std::iter::once(0)
        .chain(path.match_indices('.').map(|(i, _)| i + 1))
        .take_while(|&i| i < last)
        .find(|&i| path[i..].chars().count() + usize::from(i > 0) <= fits)
        .unwrap_or(last)
}

/// Drops the start that a name shares with a sibling when an ellipsis at the
/// end would leave the two looking alike. `shared` and `fits` count characters.
fn squeeze(name: &str, shared: usize, fits: usize) -> Option<String> {
    const HEAD: usize = 3;
    let chars: Vec<_> = name.chars().collect();
    let tail = fits.checked_sub(HEAD + 1).filter(|n| *n > HEAD)?;
    if chars.len() <= fits || shared + 1 < fits {
        return None;
    }
    let start = shared.min(chars.len() - tail);
    let part = |c: &[char]| c.iter().collect::<String>();
    Some(format!(
        "{}…{}",
        part(&chars[..HEAD]),
        part(&chars[start..])
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use verlet_core::{Capability, ClockSource, ScalarType, tree::Tree};

    #[test]
    fn sibling_names_keep_the_part_that_differs() {
        let (gain, reverse) = ("proportional_gain", "proportional_gain_reverse");
        assert_eq!(squeeze(gain, 17, 12).unwrap(), "pro…nal_gain");
        assert_eq!(squeeze(reverse, 17, 12).unwrap(), "pro…_reverse");
        // Names that fit, or that already differ before the cut, stay whole.
        assert_eq!(squeeze(gain, 17, 17), None);
        assert_eq!(squeeze("front_left_steering_module", 6, 12), None);
        assert_eq!(squeeze(gain, 17, 4), None);
        assert_eq!(
            squeeze("größe_größe_größe_a", 18, 12).unwrap(),
            "grö…_größe_a"
        );
    }

    #[test]
    fn a_row_names_a_state_only_when_no_operation_can_run() {
        let ty = Descriptor::scalar(ScalarType::F32);
        let capability = Capability::new(
            "motor.speed".parse().unwrap(),
            vec![],
            vec![Signature::Read(ty.clone()), Signature::Subscribe(ty)],
        );
        let at = NodeRef::capability(capability.id.clone());
        let route = |status: Availability| {
            let mut route = Binding::poll("ram".parse().unwrap(), 10, ClockSource::Host);
            route.status = status;
            route
        };
        let word = |bindings: &[Binding]| {
            let tree = Tree::new([(&capability, bindings)]);
            let Content::Value { operations, .. } = tree.node(&at).unwrap().content else {
                panic!("a value")
            };
            unreachable(&operations)
        };
        let halted = || Availability::Blocked("Halted".into());
        assert_eq!(word(&[]), Some("unbound"));
        assert_eq!(word(&[route(Availability::Unknown)]), Some("unknown"));
        assert_eq!(word(&[route(halted())]), Some("blocked"));
        assert_eq!(
            word(&[route(halted()), route(Availability::Available)]),
            None
        );
        // The details give the reason in the owner's words.
        let op = Operation::Subscribe;
        assert_eq!(blocked(op, None).unwrap(), format!("No {op} binding"));
        assert_eq!(blocked(op, Some(&route(halted()))).unwrap(), "Halted");
        assert_eq!(blocked(op, Some(&route(Availability::Available))), None);
    }
}

// RXUI03-STUB B page_browser
impl crate::Desk {
    pub(crate) fn page_browser(&self, ui: &mut rxui::Ui<'_, Self>) {
        ui.label("Browser · unavailable during migration");
    }
}
