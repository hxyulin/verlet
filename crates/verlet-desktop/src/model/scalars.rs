//! Flat lists for desktop automation and manual workspace repair. Neither
//! operation opens branches or allocates a signal slot.
use super::Workspace;
use verlet_core::{
    Availability, Binding, CapabilityId, ClockSource, Descriptor, Operation, Selector, Type,
    tree::{Content, NodeRef},
};

fn available(binding: &Binding) -> bool {
    binding.operation == Operation::Subscribe && binding.status == Availability::Available
}

/// A flat list of paths cannot carry an array hint. Enumerate the schema once
/// per field and seek straight to the indices on this page, even for a nested
/// array. All motor speeds precede the first motor current.
struct Page<'a> {
    query: &'a str,
    accept: &'a dyn Fn(&Descriptor) -> bool,
    skip: usize,
    limit: usize,
    items: Vec<NodeRef>,
}

impl Page<'_> {
    /// An explicit index fixes this dimension. Leave the others free for
    /// paging, e.g. `axes[1]` still lists every motor in the second bank.
    fn index_at(&self, path: &str) -> Option<usize> {
        if !self.query.contains('[') {
            return None;
        }
        let path = path.to_lowercase();
        if path.contains(self.query) {
            return None;
        }
        let (open, _) = self
            .query
            .rmatch_indices('[')
            .find(|(i, _)| path.ends_with(&self.query[..*i]))?;
        self.query[open + 1..].split_once(']')?.0.parse().ok()
    }

    fn visit(
        &mut self,
        id: &CapabilityId,
        descriptor: &Descriptor,
        path: &mut String,
        select: &mut Vec<Selector>,
        dimensions: &mut Vec<(usize, usize)>,
    ) {
        match &descriptor.ty {
            Type::Record { fields, .. } => {
                let len = path.len();
                for field in fields {
                    if self.items.len() == self.limit {
                        break;
                    }
                    path.push('.');
                    path.push_str(&field.name);
                    select.push(Selector::Field(field.name.clone()));
                    self.visit(id, &field.value, path, select, dimensions);
                    select.pop();
                    path.truncate(len);
                }
            }
            Type::Array { element, length } => {
                if let Some(index) = self.index_at(path) {
                    if index < length.maximum() {
                        let len = path.len();
                        path.push_str(&format!("[{index}]"));
                        select.push(Selector::Index(index));
                        self.visit(id, element, path, select, dimensions);
                        select.pop();
                        path.truncate(len);
                    }
                    return;
                }
                dimensions.push((select.len(), length.maximum()));
                select.push(Selector::Index(0));
                self.visit(id, element, path, select, dimensions);
                select.pop();
                dimensions.pop();
            }
            Type::Scalar(_) => {
                if !(self.accept)(descriptor)
                    || (!self.query.is_empty() && !path.to_lowercase().contains(self.query))
                {
                    return;
                }
                let count = dimensions
                    .iter()
                    .fold(1usize, |n, (_, len)| n.saturating_mul(*len));
                if self.skip >= count {
                    self.skip -= count;
                    return;
                }
                // Each outer element spans the product of the remaining lengths.
                // Decode an ordinal from the innermost index outwards.
                for ordinal in (self.skip..count).take(self.limit - self.items.len()) {
                    let mut index = ordinal;
                    for &(position, len) in dimensions.iter().rev() {
                        select[position] = Selector::Index(index % len);
                        index /= len;
                    }
                    self.items.push(NodeRef::Value {
                        capability: id.clone(),
                        select: select.clone(),
                    });
                }
                self.skip = 0;
            }
            Type::InvocationId => {}
        }
    }
}

impl Workspace {
    /// One page of concrete, subscribable scalar fields. Filter by the
    /// caller's clock and descriptor before counting any array elements.
    pub fn subscriptions(
        &self,
        search: &str,
        offset: usize,
        limit: usize,
        clock: Option<ClockSource>,
        accept: impl Fn(&Descriptor) -> bool,
    ) -> Vec<NodeRef> {
        let mut page = Page {
            query: search,
            accept: &accept,
            skip: offset,
            limit,
            items: Vec::new(),
        };
        let mut select = Vec::new();
        let mut dimensions = Vec::new();
        for (cap, bindings) in self.session.discovery() {
            if page.items.len() == limit {
                break;
            }
            if !bindings.iter().any(|b| {
                available(b)
                    && clock.is_none_or(|c| b.subscription.is_some_and(|spec| spec.clock == c))
            }) {
                continue;
            }
            if let Some(desc) = cap
                .signature(Operation::Subscribe)
                .and_then(|sig| sig.output())
            {
                page.visit(
                    &cap.id,
                    desc,
                    &mut cap.path.clone(),
                    &mut select,
                    &mut dimensions,
                );
            }
        }
        page.items
    }

    /// The subscribe schema and available routes for a single field.
    pub fn subscription(&self, at: &NodeRef) -> Option<(&Descriptor, Vec<String>)> {
        let Content::Value { operations, .. } = self.tree_index().node(at)?.content else {
            return None;
        };
        let subscription = operations
            .into_iter()
            .find(|op| op.signature.operation() == Operation::Subscribe)?;
        let desc = subscription.selected?;
        if !matches!(desc.ty, Type::Scalar(_)) {
            return None;
        }
        let bindings: Vec<_> = subscription
            .bindings
            .into_iter()
            .filter(|b| available(b))
            .map(|b| b.id.to_string())
            .collect();
        (!bindings.is_empty()).then_some((desc, bindings))
    }
}
