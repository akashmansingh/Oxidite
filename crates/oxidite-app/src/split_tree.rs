//! Binary split-pane layout tree for Oxidite tabs.

use eframe::egui::{Pos2, Rect};

pub type PaneId = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitAxis {
    /// Left | Right side-by-side split.
    Horizontal,
    /// Top / Bottom stacked split.
    Vertical,
}

#[derive(Debug, Clone)]
pub enum SplitNode {
    Leaf(PaneId),
    Branch {
        axis: SplitAxis,
        /// Fraction `[0.15..=0.85]` allocated to `first`.
        ratio: f32,
        first: Box<SplitNode>,
        second: Box<SplitNode>,
    },
}

#[derive(Debug, Clone, Copy)]
pub struct DividerRect {
    pub path_id: u64,
    pub axis: SplitAxis,
    pub span_start: f32,
    pub span_len: f32,
    pub rect: Rect,
}

impl SplitNode {
    #[must_use]
    pub fn leaf_count(&self) -> usize {
        match self {
            Self::Leaf(_) => 1,
            Self::Branch { first, second, .. } => first.leaf_count() + second.leaf_count(),
        }
    }

    #[must_use]
    pub fn first_leaf(&self) -> PaneId {
        match self {
            Self::Leaf(id) => *id,
            Self::Branch { first, .. } => first.first_leaf(),
        }
    }

    pub fn collect_leaves(&self, out: &mut Vec<PaneId>) {
        match self {
            Self::Leaf(id) => out.push(*id),
            Self::Branch { first, second, .. } => {
                first.collect_leaves(out);
                second.collect_leaves(out);
            }
        }
    }

    pub fn split_leaf(&mut self, target: PaneId, new_pane: PaneId, axis: SplitAxis) -> bool {
        match self {
            Self::Leaf(id) if *id == target => {
                let old = *id;
                *self = Self::Branch {
                    axis,
                    ratio: 0.5,
                    first: Box::new(Self::Leaf(old)),
                    second: Box::new(Self::Leaf(new_pane)),
                };
                true
            }
            Self::Leaf(_) => false,
            Self::Branch { first, second, .. } => {
                first.split_leaf(target, new_pane, axis)
                    || second.split_leaf(target, new_pane, axis)
            }
        }
    }

    /// Removes `target`. Returns `(removed, replacement)` where `replacement` is `None` only if
    /// the entire tree consisted solely of `target`.
    pub fn remove_leaf(self, target: PaneId) -> (bool, Option<Self>) {
        match self {
            Self::Leaf(id) if id == target => (true, None),
            Self::Leaf(id) => (false, Some(Self::Leaf(id))),
            Self::Branch {
                axis,
                ratio,
                first,
                second,
            } => {
                let (removed_first, new_first) = first.remove_leaf(target);
                if removed_first {
                    return match new_first {
                        Some(f) => (
                            true,
                            Some(Self::Branch {
                                axis,
                                ratio,
                                first: Box::new(f),
                                second,
                            }),
                        ),
                        None => (true, Some(*second)),
                    };
                }
                let first_box = new_first
                    .map(Box::new)
                    .expect("non-removed node returns Some");
                let (removed_second, new_second) = second.remove_leaf(target);
                if removed_second {
                    return match new_second {
                        Some(s) => (
                            true,
                            Some(Self::Branch {
                                axis,
                                ratio,
                                first: first_box,
                                second: Box::new(s),
                            }),
                        ),
                        None => (true, Some(*first_box)),
                    };
                }
                (
                    false,
                    Some(Self::Branch {
                        axis,
                        ratio,
                        first: first_box,
                        second: new_second
                            .map(Box::new)
                            .expect("non-removed node returns Some"),
                    }),
                )
            }
        }
    }

    pub fn layout(
        &self,
        rect: Rect,
        path_id: u64,
        gap: f32,
        panes_out: &mut Vec<(PaneId, Rect)>,
        dividers_out: &mut Vec<DividerRect>,
    ) {
        match self {
            Self::Leaf(id) => panes_out.push((*id, rect)),
            Self::Branch {
                axis,
                ratio,
                first,
                second,
            } => {
                let ratio = ratio.clamp(0.15, 0.85);
                match axis {
                    SplitAxis::Horizontal => {
                        let usable = (rect.width() - gap).max(20.0);
                        let w1 = (usable * ratio).round();
                        let r1 =
                            Rect::from_min_max(rect.min, Pos2::new(rect.min.x + w1, rect.max.y));
                        let div = Rect::from_min_max(
                            Pos2::new(r1.max.x, rect.min.y),
                            Pos2::new((r1.max.x + gap).min(rect.max.x), rect.max.y),
                        );
                        let r2 = Rect::from_min_max(Pos2::new(div.max.x, rect.min.y), rect.max);
                        dividers_out.push(DividerRect {
                            path_id,
                            axis: *axis,
                            span_start: rect.min.x,
                            span_len: rect.width().max(1.0),
                            rect: div,
                        });
                        first.layout(r1, path_id * 2 + 1, gap, panes_out, dividers_out);
                        second.layout(r2, path_id * 2 + 2, gap, panes_out, dividers_out);
                    }
                    SplitAxis::Vertical => {
                        let usable = (rect.height() - gap).max(20.0);
                        let h1 = (usable * ratio).round();
                        let r1 =
                            Rect::from_min_max(rect.min, Pos2::new(rect.max.x, rect.min.y + h1));
                        let div = Rect::from_min_max(
                            Pos2::new(rect.min.x, r1.max.y),
                            Pos2::new(rect.max.x, (r1.max.y + gap).min(rect.max.y)),
                        );
                        let r2 = Rect::from_min_max(Pos2::new(rect.min.x, div.max.y), rect.max);
                        dividers_out.push(DividerRect {
                            path_id,
                            axis: *axis,
                            span_start: rect.min.y,
                            span_len: rect.height().max(1.0),
                            rect: div,
                        });
                        first.layout(r1, path_id * 2 + 1, gap, panes_out, dividers_out);
                        second.layout(r2, path_id * 2 + 2, gap, panes_out, dividers_out);
                    }
                }
            }
        }
    }

    pub fn set_ratio_at_path(&mut self, cur_path: u64, target_path: u64, new_ratio: f32) -> bool {
        if let Self::Branch {
            ratio,
            first,
            second,
            ..
        } = self
        {
            if cur_path == target_path {
                *ratio = new_ratio.clamp(0.15, 0.85);
                return true;
            }
            return first.set_ratio_at_path(cur_path * 2 + 1, target_path, new_ratio)
                || second.set_ratio_at_path(cur_path * 2 + 2, target_path, new_ratio);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_cycles_and_collapses_leaves_cleanly() {
        let mut root = SplitNode::Leaf(1);
        assert!(root.split_leaf(1, 2, SplitAxis::Horizontal));
        assert!(root.split_leaf(2, 3, SplitAxis::Vertical));

        let mut leaves = Vec::new();
        root.collect_leaves(&mut leaves);
        assert_eq!(leaves, vec![1, 2, 3]);

        let mut panes = Vec::new();
        let mut divs = Vec::new();
        root.layout(
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1000.0, 600.0)),
            1,
            4.0,
            &mut panes,
            &mut divs,
        );
        assert_eq!(panes.len(), 3);
        assert_eq!(divs.len(), 2);

        let (removed, next) = root.remove_leaf(2);
        assert!(removed);
        let next = next.unwrap();
        let mut rem = Vec::new();
        next.collect_leaves(&mut rem);
        assert_eq!(rem, vec![1, 3]);
    }
}
