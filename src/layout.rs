//! Read the two- or three-pane tree and describe how to rebuild it.

use serde::Deserialize;

use crate::herdr::Herdr;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Direction {
    Right,
    Down,
}

impl Direction {
    pub fn flag(self) -> &'static str {
        match self {
            Self::Right => "right",
            Self::Down => "down",
        }
    }
}

#[derive(Deserialize)]
struct Pane {
    pane_id: String,
}

#[derive(Deserialize)]
struct Split {
    id: String,
    direction: Direction,
    ratio: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Child {
    First,
    Second,
}

#[derive(Deserialize)]
struct Snapshot {
    tab_id: String,
    workspace_id: String,
    focused_pane_id: String,
    zoomed: bool,
    panes: Vec<Pane>,
    splits: Vec<Split>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub pane: usize,
    pub beside: usize,
    direction: Direction,
    pub ratio: f32,
}

impl Placement {
    pub fn direction(self) -> &'static str {
        self.direction.flag()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Shape {
    root: Direction,
    root_ratio: f32,
    nested: Option<(Child, Direction, f32)>,
}

impl Shape {
    fn placements(self) -> Vec<Placement> {
        let first = matches!(self.nested, Some((Child::First, _, _)));
        let root = Placement {
            pane: if first { 2 } else { 1 },
            beside: 0,
            direction: self.root,
            ratio: self.root_ratio,
        };
        let mut placements = vec![root];
        if let Some((child, direction, ratio)) = self.nested {
            let (pane, beside) = match child {
                Child::First => (1, 0),
                Child::Second => (2, 1),
            };
            placements.push(Placement {
                pane,
                beside,
                direction,
                ratio,
            });
        }
        placements
    }
}

pub struct Layout {
    pub tab: String,
    pub workspace: String,
    pub focused: String,
    // Left/top child first, recursively. The first pane can stay in the tab
    // throughout, including when a split is nested on the first side.
    pub panes: Vec<String>,
    pub placements: Vec<Placement>,
}

impl Layout {
    pub fn read(herdr: &Herdr, tab: &str, pane: &str) -> Result<Self, String> {
        let mut result = herdr.call(&["pane", "layout", "--pane", pane])?;
        let snapshot: Snapshot = serde_json::from_value(result["layout"].take())
            .map_err(|_| "Herdr returned an unreadable pane layout".to_string())?;
        if snapshot.tab_id != tab || !snapshot.panes.iter().any(|p| p.pane_id == pane) {
            return Err("The source pane is no longer in the original tab".into());
        }
        snapshot.layout()
    }
}

impl Snapshot {
    fn layout(self) -> Result<Layout, String> {
        if !(2..=3).contains(&self.panes.len()) {
            return Err("Arrange panes needs a tab with 2 or 3 panes".into());
        }
        if self.zoomed {
            return Err("Unzoom the tab before arranging its panes".into());
        }

        let invalid = || "Herdr returned an unsupported pane layout".to_string();
        if self.splits.len() != self.panes.len() - 1
            || !self.panes.iter().any(|p| p.pane_id == self.focused_pane_id)
            || self
                .splits
                .iter()
                .any(|s| !(0.0 < s.ratio && s.ratio < 1.0))
        {
            return Err(invalid());
        }
        // Herdr emits panes in tree order and names splits by their path.
        // Unlike rectangles, those still describe the tree at tiny sizes.
        let (root, nested) = match self.splits.as_slice() {
            [root] => (root, None),
            [root, split] => {
                let child = match split.id.as_str() {
                    "split_1_0" => Child::First,
                    "split_1_1" => Child::Second,
                    _ => return Err(invalid()),
                };
                (root, Some((child, split.direction, split.ratio)))
            }
            _ => return Err(invalid()),
        };
        if root.id != "split_0_root" {
            return Err(invalid());
        }
        let shape = Shape {
            root: root.direction,
            root_ratio: root.ratio,
            nested,
        };
        Ok(Layout {
            tab: self.tab_id,
            workspace: self.workspace_id,
            focused: self.focused_pane_id,
            panes: self.panes.into_iter().map(|p| p.pane_id).collect(),
            placements: shape.placements(),
        })
    }
}

pub struct Preset {
    pub id: &'static str,
    pub label: &'static str,
    shape: Shape,
}

impl Preset {
    pub fn choices(panes: usize) -> impl Iterator<Item = Self> {
        use Child::{First, Second};
        use Direction::{Down, Right};
        [
            ("two-side-by-side", "Side by side", Right, None),
            ("two-stacked", "Stacked", Down, None),
            (
                "three-columns",
                "Three columns",
                Right,
                Some((Second, Right)),
            ),
            ("three-rows", "Three rows", Down, Some((Second, Down))),
            (
                "three-left-pair",
                "Two stacked on the left",
                Right,
                Some((First, Down)),
            ),
            (
                "three-right-pair",
                "Two stacked on the right",
                Right,
                Some((Second, Down)),
            ),
            (
                "three-top-pair",
                "Two side by side on top",
                Down,
                Some((First, Right)),
            ),
            (
                "three-bottom-pair",
                "Two side by side on the bottom",
                Down,
                Some((Second, Right)),
            ),
        ]
        .into_iter()
        .filter(move |(_, _, _, pair)| panes == 2 + usize::from(pair.is_some()))
        .map(|(id, label, root, pair)| {
            let root_ratio = match pair {
                Some((_, direction)) if direction == root => 1.0 / 3.0,
                _ => 0.5,
            };
            Self {
                id,
                label,
                shape: Shape {
                    root,
                    root_ratio,
                    nested: pair.map(|(child, direction)| (child, direction, 0.5)),
                },
            }
        })
    }

    pub fn placements(&self) -> Vec<Placement> {
        self.shape.placements()
    }
}
