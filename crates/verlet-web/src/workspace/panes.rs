use rxui::{ListValue, controls::TreeState};
use verlet_ui::tracks::{Tracks, stream_name};
#[derive(Clone, PartialEq)]
struct TreeNode {
    key: String,
    parent: Option<String>,
    label: String,
    branch: bool,
}
fn stream_key(stream: usize) -> String {
    format!("stream-{stream}").into()
}

/// A stream with several fields is a branch. A scalar stream is a leaf.
fn tree(tracks: &Tracks, query: &str) -> TreeState<TreeNode, String> {
    let query = query.trim().to_lowercase();
    let streams = tracks.recording.streams();
    let mut fields = vec![0usize; streams.len()];
    for t in &tracks.tracks {
        fields[t.stream] += 1;
    }
    let mut nodes = Vec::new();
    let mut branches = Vec::new();
    let mut open = None;
    for (index, t) in tracks.tracks.iter().enumerate() {
        if !t.matches(&query) {
            continue;
        }
        let name = stream_name(&streams[t.stream]);
        let grouped = fields[t.stream] > 1;
        if grouped && open != Some(t.stream) {
            open = Some(t.stream);
            branches.push(stream_key(t.stream));
            nodes.push(TreeNode {
                key: stream_key(t.stream),
                parent: None,
                label: name.clone(),
                branch: true,
            });
        }
        // A field drops the stream path that its branch already shows.
        let field = t
            .name
            .strip_prefix(name.as_str())
            .map(|rest| rest.trim_start_matches('.'))
            .filter(|rest| grouped && !rest.is_empty());
        nodes.push(TreeNode {
            key: index.to_string(),
            parent: grouped.then(|| stream_key(t.stream)),
            label: field.map_or_else(|| t.name.clone(), str::to_owned),
            branch: false,
        });
    }

    let values = ListValue::new();
    values.replace(nodes, |node| node.key.clone());
    let state = TreeState::with_branches(
        &values,
        |n| n.key.clone(),
        |n| n.parent.clone(),
        |n| n.branch,
    );
    state.replace_open(branches);
    state
}
// RXUI03-STUB E Browser::view
pub(super) struct Browser {
    search: String,
    tree: TreeState<TreeNode, String>,
    selected: Option<usize>,
}
impl Browser {
    pub(super) fn new(tracks: &Tracks) -> Self {
        Self {
            tree: tree(tracks, ""),
            search: String::new(),
            selected: None,
        }
    }
    pub(super) fn selected(&self) -> Option<usize> {
        self.selected
    }
    #[cfg(test)]
    pub(super) fn rows(&self) -> usize {
        self.tree.rows().len()
    }
    pub(super) fn filter(&mut self, tracks: &Tracks, text: String) {
        self.tree = tree(tracks, &text);
        self.search = text;
    }
    pub(super) fn reveal(
        &mut self,
        tracks: &Tracks,
        track: usize,
        _: &mut rxui::Cx<'_, super::Workspace>,
    ) {
        self.selected = Some(track);
        if self.tree.uncover(&track.to_string()).is_none() {
            self.filter(tracks, String::new());
            self.tree.uncover(&track.to_string());
        }
    }
}
