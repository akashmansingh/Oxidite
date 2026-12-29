//! Remembers open tabs and panes across app restarts (`~/.oxidite/layout.json`).
//!
//! Holds session ids, shell profile ids and directories only: no output and no secrets.

use crate::core_state::TabMeta;
use crate::split_tree::{PaneId, SplitAxis, SplitNode};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Upper bound on panes rebuilt from a file.
pub const MAX_RESTORED_PANES: usize = 128;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedPane {
    pub session: Option<String>,
    pub shell: Option<String>,
    pub cwd: Option<String>,
    pub ssh: bool,
    pub title: String,
    /// Where an SSH pane points. Holds no password or key.
    pub ssh_target: Option<SshTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshTarget {
    pub host: String,
    pub port: u16,
    pub user: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SavedNode {
    Pane(SavedPane),
    Split {
        stacked: bool,
        ratio: f32,
        first: Box<SavedNode>,
        second: Box<SavedNode>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedLayout {
    pub active_tab: usize,
    pub tabs: Vec<SavedNode>,
    /// Name, color and notification choices, in the order of `tabs`.
    #[serde(default)]
    pub meta: Vec<TabMeta>,
}

impl SavedNode {
    pub fn capture(tree: &SplitNode, pane: &impl Fn(PaneId) -> SavedPane) -> Self {
        match tree {
            SplitNode::Leaf(id) => Self::Pane(pane(*id)),
            SplitNode::Branch {
                axis,
                ratio,
                first,
                second,
            } => Self::Split {
                stacked: *axis == SplitAxis::Vertical,
                ratio: *ratio,
                first: Box::new(Self::capture(first, pane)),
                second: Box::new(Self::capture(second, pane)),
            },
        }
    }

    /// Rebuilds the tree. A pane `open` declines is dropped and its sibling takes the space.
    pub fn restore(
        &self,
        open: &mut impl FnMut(&SavedPane) -> Option<PaneId>,
    ) -> Option<SplitNode> {
        match self {
            Self::Pane(pane) => open(pane).map(SplitNode::Leaf),
            Self::Split {
                stacked,
                ratio,
                first,
                second,
            } => match (first.restore(open), second.restore(open)) {
                (Some(first), Some(second)) => Some(SplitNode::Branch {
                    axis: if *stacked {
                        SplitAxis::Vertical
                    } else {
                        SplitAxis::Horizontal
                    },
                    ratio: ratio.clamp(0.15, 0.85),
                    first: Box::new(first),
                    second: Box::new(second),
                }),
                (one, other) => one.or(other),
            },
        }
    }
}

/// A missing or unreadable file is an empty layout.
#[must_use]
pub fn load(path: &Path) -> SavedLayout {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Replaces the file in one step so a crash cannot leave half a layout.
pub fn save(path: &Path, json: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_a_split_and_collapses_dropped_panes() {
        let mut tree = SplitNode::Leaf(1);
        tree.split_leaf(1, 2, SplitAxis::Vertical);
        let saved = SavedNode::capture(&tree, &|id| SavedPane {
            title: id.to_string(),
            ssh: id == 2,
            ..SavedPane::default()
        });
        let json = serde_json::to_string(&saved).unwrap();
        let back: SavedNode = serde_json::from_str(&json).unwrap();
        assert_eq!(back, saved);

        let all = back.restore(&mut |p| p.title.parse().ok()).unwrap();
        assert_eq!(all.leaf_count(), 2);
        let without_ssh = back.restore(&mut |p| (!p.ssh).then_some(7)).unwrap();
        assert!(matches!(without_ssh, SplitNode::Leaf(7)));
    }
}
