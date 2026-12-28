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
    pub fn leaves(&self) -> Vec<PaneId> {
        match self {
            Self::Leaf(id) => vec![*id],
            Self::Branch { first, second, .. } => {
                let mut ids = first.leaves();
                ids.extend(second.leaves());
                ids
            }
        }
    }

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

    /// Gives the leaf `old` the id `new`, keeping its place in the layout.
    pub fn replace_leaf(&mut self, old: PaneId, new: PaneId) -> bool {
        match self {
            Self::Leaf(id) if *id == old => {
                *id = new;
                true
            }
            Self::Leaf(_) => false,
            Self::Branch { first, second, .. } => {
                first.replace_leaf(old, new) || second.replace_leaf(old, new)
            }
        }
    }

    #[cfg(test)]
    pub fn split_leaf(&mut self, target: PaneId, new_pane: PaneId, axis: SplitAxis) -> bool {
        self.split_leaf_ordered(target, new_pane, axis, false)
    }

    /// Splits `target` along `axis`, placing `new_pane` first (left / top) when `new_first`
    /// is true, or second (right / bottom) otherwise.
    pub fn split_leaf_ordered(
        &mut self,
        target: PaneId,
        new_pane: PaneId,
        axis: SplitAxis,
        new_first: bool,
    ) -> bool {
        match self {
            Self::Leaf(id) if *id == target => {
                let old = *id;
                let (first, second) = if new_first {
                    (Self::Leaf(new_pane), Self::Leaf(old))
                } else {
                    (Self::Leaf(old), Self::Leaf(new_pane))
                };
                *self = Self::Branch {
                    axis,
                    ratio: 0.5,
                    first: Box::new(first),
                    second: Box::new(second),
                };
                true
            }
            Self::Leaf(_) => false,
            Self::Branch { first, second, .. } => {
                first.split_leaf_ordered(target, new_pane, axis, new_first)
                    || second.split_leaf_ordered(target, new_pane, axis, new_first)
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
                        let eff_gap = gap.min((rect.width() - 2.0).max(0.0));
                        let usable = (rect.width() - eff_gap).max(0.0);
                        let w1 = (usable * ratio).round().clamp(0.0, usable);
                        let div_x1 = (rect.min.x + w1).clamp(rect.min.x, rect.max.x);
                        let div_x2 = (div_x1 + eff_gap).clamp(div_x1, rect.max.x);
                        let r1 = Rect::from_min_max(rect.min, Pos2::new(div_x1, rect.max.y));
                        let div = Rect::from_min_max(
                            Pos2::new(div_x1, rect.min.y),
                            Pos2::new(div_x2, rect.max.y),
                        );
                        let r2 = Rect::from_min_max(Pos2::new(div_x2, rect.min.y), rect.max);
                        dividers_out.push(DividerRect {
                            path_id,
                            axis: *axis,
                            span_start: rect.min.x,
                            span_len: rect.width().max(1.0),
                            rect: div,
                        });
                        first.layout(
                            r1,
                            path_id.wrapping_mul(2).wrapping_add(1),
                            gap,
                            panes_out,
                            dividers_out,
                        );
                        second.layout(
                            r2,
                            path_id.wrapping_mul(2).wrapping_add(2),
                            gap,
                            panes_out,
                            dividers_out,
                        );
                    }
                    SplitAxis::Vertical => {
                        let eff_gap = gap.min((rect.height() - 2.0).max(0.0));
                        let usable = (rect.height() - eff_gap).max(0.0);
                        let h1 = (usable * ratio).round().clamp(0.0, usable);
                        let div_y1 = (rect.min.y + h1).clamp(rect.min.y, rect.max.y);
                        let div_y2 = (div_y1 + eff_gap).clamp(div_y1, rect.max.y);
                        let r1 = Rect::from_min_max(rect.min, Pos2::new(rect.max.x, div_y1));
                        let div = Rect::from_min_max(
                            Pos2::new(rect.min.x, div_y1),
                            Pos2::new(rect.max.x, div_y2),
                        );
                        let r2 = Rect::from_min_max(Pos2::new(rect.min.x, div_y2), rect.max);
                        dividers_out.push(DividerRect {
                            path_id,
                            axis: *axis,
                            span_start: rect.min.y,
                            span_len: rect.height().max(1.0),
                            rect: div,
                        });
                        first.layout(
                            r1,
                            path_id.wrapping_mul(2).wrapping_add(1),
                            gap,
                            panes_out,
                            dividers_out,
                        );
                        second.layout(
                            r2,
                            path_id.wrapping_mul(2).wrapping_add(2),
                            gap,
                            panes_out,
                            dividers_out,
                        );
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
            return first.set_ratio_at_path(
                cur_path.wrapping_mul(2).wrapping_add(1),
                target_path,
                new_ratio,
            ) || second.set_ratio_at_path(
                cur_path.wrapping_mul(2).wrapping_add(2),
                target_path,
                new_ratio,
            );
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

    #[test]
    fn deep_splits_across_displays_never_overflow_or_invert_rects() {
        let mut root = SplitNode::Leaf(1);
        for (i, next_id) in (0..80).zip(2_u64..) {
            let axis = if i % 2 == 0 {
                SplitAxis::Horizontal
            } else {
                SplitAxis::Vertical
            };
            assert!(root.split_leaf(next_id - 1, next_id, axis));
        }
        assert_eq!(root.leaf_count(), 81);
        for (w, h) in [(800.0, 480.0), (1366.0, 768.0), (7680.0, 4320.0)] {
            let mut panes = Vec::new();
            let mut divs = Vec::new();
            root.layout(
                Rect::from_min_max(Pos2::ZERO, Pos2::new(w, h)),
                1,
                4.0,
                &mut panes,
                &mut divs,
            );
            assert_eq!(panes.len(), 81);
            for (_, r) in panes {
                assert!(
                    r.min.x <= r.max.x && r.min.y <= r.max.y,
                    "inverted pane rect {r:?}"
                );
            }
            for d in divs {
                assert!(
                    d.rect.min.x <= d.rect.max.x && d.rect.min.y <= d.rect.max.y,
                    "inverted divider rect {:?}",
                    d.rect
                );
            }
        }
    }

    #[test]
    fn split_leaf_ordered_places_new_pane_first_when_requested() {
        let mut root = SplitNode::Leaf(1);
        assert!(root.split_leaf_ordered(1, 2, SplitAxis::Horizontal, true));
        assert_eq!(root.leaves(), vec![2, 1]);
        assert!(root.split_leaf_ordered(1, 3, SplitAxis::Vertical, false));
        assert_eq!(root.leaves(), vec![2, 1, 3]);
    }
}
