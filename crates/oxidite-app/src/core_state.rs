//! Pure application core state and transition policies for Oxidite.
//!
//! Intentionally free of any `egui` or `eframe` UI dependencies so workspace lifecycle, split
//! geometry policies, raw-vs-blocks input rules, and bounded activity logs can be unit-tested
//! directly and shared cleanly across UI modules and headless screenshot verification scenes.

use crate::split_tree::{PaneId, SplitAxis, SplitNode};
use oxidite_proto::TermSize;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

pub const MAX_ACTIVITY_ITEMS: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LeftRailTab {
    #[default]
    Workspaces,
    Worktree,
}

const MAX_TAB_TITLE: usize = 64;

/// What the user set on a tab. Saved with the layout.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TabMeta {
    pub title: Option<String>,
    /// Index into the tab color list.
    pub color: Option<usize>,
    pub notify_done: bool,
    pub notify_activity: bool,
}

impl TabMeta {
    /// An empty name goes back to the automatic title.
    pub fn rename(&mut self, name: &str) {
        let name: String = name
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_TAB_TITLE)
            .collect();
        self.title = (!name.is_empty()).then_some(name);
    }
}

#[derive(Debug, Clone)]
pub struct TabWorkspace {
    pub tree: SplitNode,
    pub focused_pane: PaneId,
    pub zoomed: bool,
    /// Keystrokes go to every pane in the tab, not only the focused one.
    pub broadcast: bool,
    pub meta: TabMeta,
}

#[derive(Debug, Clone, Default)]
pub struct FindBarState {
    pub open: bool,
    pub query: String,
    pub match_idx: usize,
    pub total_matches: usize,
    pub focus_input: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityItem {
    pub session_id: Option<String>,
    pub title: String,
    pub detail: String,
    pub state_kind: String,
}

/// Core UI-agnostic workspace state: tabs, split focus, sidebar/dock toggles, and activity log.
#[derive(Debug, Clone)]
pub struct WorkspaceCore {
    pub tabs: Vec<TabWorkspace>,
    pub active_tab: usize,
    pub next_id: u64,
    pub left_rail: LeftRailTab,
    pub show_sidebar: bool,
    pub show_diff_pane: bool,
    pub show_git_dock: bool,
    pub focus_mode: bool,
    pub activity_log: VecDeque<ActivityItem>,
}

impl Default for WorkspaceCore {
    fn default() -> Self {
        Self {
            tabs: Vec::new(),
            active_tab: 0,
            next_id: 1,
            left_rail: LeftRailTab::Workspaces,
            show_sidebar: true,
            show_diff_pane: false,
            show_git_dock: false,
            focus_mode: false,
            activity_log: VecDeque::with_capacity(64),
        }
    }
}

impl WorkspaceCore {
    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    #[must_use]
    pub fn active_pane_id(&self) -> Option<PaneId> {
        self.tabs.get(self.active_tab).map(|t| t.focused_pane)
    }

    pub fn insert_tab(&mut self, tab: TabWorkspace, position_mode: &str) {
        if position_mode == "afterCurrent" && !self.tabs.is_empty() {
            let insert_at = (self.active_tab + 1).min(self.tabs.len());
            self.tabs.insert(insert_at, tab);
            self.active_tab = insert_at;
        } else {
            self.tabs.push(tab);
            self.active_tab = self.tabs.len() - 1;
        }
    }

    /// Panes that receive typed input: all of the active tab's panes while broadcasting.
    #[must_use]
    pub fn input_targets(&self) -> Vec<PaneId> {
        let Some(tab) = self.tabs.get(self.active_tab) else {
            return Vec::new();
        };
        if !tab.broadcast {
            return vec![tab.focused_pane];
        }
        let mut leaves = Vec::new();
        tab.tree.collect_leaves(&mut leaves);
        leaves
    }

    pub fn clamp_active_tab(&mut self) {
        if self.active_tab >= self.tabs.len() && !self.tabs.is_empty() {
            self.active_tab = self.tabs.len() - 1;
        }
    }

    pub fn remove_tab_collecting_leaves(&mut self, tab_idx: usize) -> Vec<PaneId> {
        if tab_idx >= self.tabs.len() {
            return Vec::new();
        }
        let tab = self.tabs.remove(tab_idx);
        let mut leaves = Vec::new();
        tab.tree.collect_leaves(&mut leaves);
        self.clamp_active_tab();
        leaves
    }

    /// Removes a single leaf pane from `tab_idx` (collapsing split tree or removing an empty tab).
    pub fn close_pane_in_tab(&mut self, tab_idx: usize, pane_id: PaneId) {
        if let Some(tab) = self.tabs.get_mut(tab_idx) {
            let tree = std::mem::replace(&mut tab.tree, SplitNode::Leaf(0));
            let (_, maybe_new_tree) = tree.remove_leaf(pane_id);
            if let Some(new_tree) = maybe_new_tree {
                tab.tree = new_tree;
                if tab.focused_pane == pane_id {
                    tab.focused_pane = tab.tree.first_leaf();
                }
                return;
            }
        }
        if tab_idx < self.tabs.len() {
            self.tabs.remove(tab_idx);
            self.clamp_active_tab();
        }
    }

    pub fn focus_next_pane(&mut self) {
        let Some(tab) = self.tabs.get_mut(self.active_tab) else {
            return;
        };
        let mut leaves = Vec::new();
        tab.tree.collect_leaves(&mut leaves);
        if leaves.len() <= 1 {
            return;
        }
        if let Some(pos) = leaves.iter().position(|id| *id == tab.focused_pane) {
            tab.focused_pane = leaves[(pos + 1) % leaves.len()];
        }
    }

    pub fn toggle_sidebar_preserving_focus(&mut self) {
        if self.focus_mode {
            self.focus_mode = false;
            self.show_sidebar = true;
        } else {
            self.show_sidebar = !self.show_sidebar;
        }
    }

    pub fn toggle_focus_mode(&mut self) {
        self.focus_mode = !self.focus_mode;
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            tab.zoomed = self.focus_mode;
        }
    }

    pub fn push_activity(
        &mut self,
        session_id: Option<String>,
        title: impl Into<String>,
        detail: impl Into<String>,
        state_kind: impl Into<String>,
    ) {
        if self.activity_log.len() >= MAX_ACTIVITY_ITEMS {
            self.activity_log.pop_front();
        }
        self.activity_log.push_back(ActivityItem {
            session_id,
            title: title.into(),
            detail: detail.into(),
            state_kind: state_kind.into(),
        });
    }
}

/// Whether a pane shows the plain terminal instead of blocks and composer.
///
/// A coding agent or full-screen program takes the whole pane until it exits. Otherwise a split
/// pane always keeps its composer, and a lone pane follows `Ctrl+Shift+L`.
#[must_use]
pub const fn is_pane_raw(
    raw_override: bool,
    composer_visible: bool,
    full_screen: bool,
    split: bool,
) -> bool {
    full_screen || (!split && (raw_override || !composer_visible))
}

/// Computes split half-size, optional local `cwd` (never inherited from SSH panes), and tab label.
#[must_use]
pub fn split_dimensions_and_label(
    cur_size: TermSize,
    is_ssh: bool,
    cwd: Option<&str>,
    axis: SplitAxis,
) -> (TermSize, Option<String>, String) {
    let half_size = match axis {
        SplitAxis::Horizontal => TermSize {
            rows: cur_size.rows,
            cols: (cur_size.cols / 2).max(20),
        },
        SplitAxis::Vertical => TermSize {
            rows: (cur_size.rows / 2).max(5),
            cols: cur_size.cols,
        },
    };
    let inherited_cwd = (!is_ssh).then(|| cwd.map(str::to_owned)).flatten();
    let label = inherited_cwd
        .as_deref()
        .and_then(|c| c.rsplit(['/', '\\']).find(|s| !s.is_empty()))
        .unwrap_or("shell")
        .to_owned();
    (half_size, inherited_cwd, label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_mode_policy_keeps_typing_isolated_in_blocks_mode() {
        assert!(!is_pane_raw(false, true, false, false));
        assert!(is_pane_raw(true, true, false, false));
        assert!(is_pane_raw(false, false, false, false));
        assert!(is_pane_raw(true, false, false, false));
        // A split keeps its composer; an agent takes any pane whole.
        assert!(!is_pane_raw(true, false, false, true));
        assert!(is_pane_raw(false, true, true, true));
    }

    #[test]
    fn split_inherits_local_cwd_only_and_halves_dimensions() {
        let base = TermSize {
            rows: 40,
            cols: 100,
        };
        let (h_sz, h_cwd, h_lbl) = split_dimensions_and_label(
            base,
            false,
            Some("/home/akash/Projects/Oxidite"),
            SplitAxis::Horizontal,
        );
        assert_eq!(h_sz, TermSize { rows: 40, cols: 50 });
        assert_eq!(h_cwd.as_deref(), Some("/home/akash/Projects/Oxidite"));
        assert_eq!(h_lbl, "Oxidite");

        let (v_sz, ssh_cwd, ssh_lbl) =
            split_dimensions_and_label(base, true, Some("/remote/dir"), SplitAxis::Vertical);
        assert_eq!(
            v_sz,
            TermSize {
                rows: 20,
                cols: 100
            }
        );
        assert_eq!(ssh_cwd, None);
        assert_eq!(ssh_lbl, "shell");
    }

    #[test]
    fn workspace_core_manages_tabs_focus_and_bounded_activity() {
        let mut core = WorkspaceCore::default();
        let p1 = core.alloc_id();
        let p2 = core.alloc_id();
        core.insert_tab(
            TabWorkspace {
                tree: SplitNode::Leaf(p1),
                focused_pane: p1,
                zoomed: false,
                broadcast: false,
                meta: TabMeta::default(),
            },
            "afterLast",
        );
        core.insert_tab(
            TabWorkspace {
                tree: SplitNode::Leaf(p2),
                focused_pane: p2,
                zoomed: false,
                broadcast: false,
                meta: TabMeta::default(),
            },
            "afterCurrent",
        );
        assert_eq!(core.tabs.len(), 2);
        assert_eq!(core.active_pane_id(), Some(p2));

        core.close_pane_in_tab(1, p2);
        assert_eq!(core.tabs.len(), 1);
        assert_eq!(core.active_pane_id(), Some(p1));

        for i in 0..80 {
            core.push_activity(None, format!("ev-{i}"), "ok", "ok");
        }
        assert_eq!(core.activity_log.len(), MAX_ACTIVITY_ITEMS);
        assert_eq!(core.activity_log.front().unwrap().title, "ev-20");
    }

    #[test]
    fn broadcast_reaches_every_pane_in_the_tab_only() {
        let mut core = WorkspaceCore::default();
        let mut tree = SplitNode::Leaf(1);
        tree.split_leaf(1, 2, SplitAxis::Horizontal);
        core.insert_tab(
            TabWorkspace {
                tree,
                focused_pane: 2,
                zoomed: false,
                broadcast: false,
                meta: TabMeta::default(),
            },
            "afterLast",
        );
        assert_eq!(core.input_targets(), vec![2]);
        core.tabs[0].broadcast = true;
        assert_eq!(core.input_targets(), vec![1, 2]);
    }

    #[test]
    fn rename_trims_bounds_and_clears() {
        let mut meta = TabMeta::default();
        meta.rename("  build\n ");
        assert_eq!(meta.title.as_deref(), Some("build"));
        meta.rename(&"x".repeat(200));
        assert_eq!(meta.title.as_ref().map(String::len), Some(MAX_TAB_TITLE));
        meta.rename("   ");
        assert_eq!(meta.title, None);
    }
}
