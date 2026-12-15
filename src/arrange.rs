//! Rebuild a tiled layout using same-workspace moves of live terminals.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::herdr::Herdr;
use crate::layout::{Layout, Placement, Preset};
use crate::listing::Target;

pub const PRESETS: &str = "layout presets";

pub fn arguments(args: &[String]) -> Result<(&str, &str, &str), String> {
    match args {
        [prefix, verb, tab, pane, preset] if prefix == "palette" && verb == "arrange-panes" => {
            Ok((tab, pane, preset))
        }
        _ => Err("Expected `palette arrange-panes <tab> <pane> <preset>`".into()),
    }
}

pub fn targets(herdr: &Herdr, tab: &str, pane: &str) -> Result<Vec<Target>, String> {
    let layout = Layout::read(herdr, tab, pane)?;
    Ok(Preset::choices(layout.panes.len())
        .map(|preset| Target {
            id: preset.id.into(),
            label: preset.label.into(),
        })
        .collect())
}

fn plan(herdr: &Herdr, args: &[String]) -> Result<(Layout, Vec<Placement>), String> {
    let (tab, pane, preset) = arguments(args)?;
    let original = Layout::read(herdr, tab, pane)?;
    let placements = Preset::choices(original.panes.len())
        .find(|choice| choice.id == preset)
        .ok_or_else(|| "This preset is unavailable for the current pane count".to_string())?
        .placements();
    Ok((original, placements))
}

fn is_first_active_tab(herdr: &Herdr, layout: &Layout) -> Result<bool, String> {
    if !herdr.tab_is_active(&layout.workspace, &layout.tab)? {
        return Err(
            "The original tab is inactive. Reopen the palette in it to arrange panes.".into(),
        );
    }
    let tabs = herdr.workspace_tabs(&layout.workspace)?;
    // Tab list follows the workspace's current order, including reordered tabs.
    let index = tabs
        .iter()
        .position(|tab| tab.tab_id == layout.tab)
        .ok_or("The original tab is gone")?;
    Ok(index == 0)
}

pub fn needs_confirmation(herdr: &Herdr, args: &[String]) -> Result<bool, String> {
    let (original, placements) = plan(herdr, args)?;
    let first = is_first_active_tab(herdr, &original)?;
    Ok(first && placements != original.placements)
}

pub fn apply(herdr: &Herdr, args: &[String], confirmed: bool) -> Result<(), String> {
    let (original, placements) = plan(herdr, args)?;
    let first = is_first_active_tab(herdr, &original)?;
    if placements == original.placements {
        return Ok(());
    }
    let tab = &original.tab;
    if first && !confirmed {
        return Err(
            "The tab is now first in its workspace. Pick the layout again to confirm.".into(),
        );
    }

    let started = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let mut arrangement = Arrangement {
        herdr,
        original: &original,
        scratch: None,
        label: format!("Arrange panes {}-{started}", std::process::id()),
        move_attempted: false,
        unexpected_source: false,
    };
    if let Err(error) = arrangement.replay(&placements, false) {
        if !arrangement.move_attempted {
            return Err(error);
        }
        if arrangement.unexpected_source {
            return Err(format!(
                "Original tab {tab}\nTemporary tab {}\n{error}",
                arrangement.scratch.as_deref().unwrap_or(&arrangement.label),
            ));
        }
        return Err(match arrangement.restore() {
            Ok(()) => format!("Original layout is in place. {error}"),
            Err(recovery) => {
                let scratch = arrangement.scratch.as_deref().unwrap_or(&arrangement.label);
                format!(
                    "Original tab {tab}\nTemporary tab {scratch}\n{error}. Recovery: {recovery}"
                )
            }
        });
    }
    Ok(())
}

struct Arrangement<'a> {
    herdr: &'a Herdr,
    original: &'a Layout,
    scratch: Option<String>,
    label: String,
    move_attempted: bool,
    unexpected_source: bool,
}

impl Arrangement<'_> {
    fn restore(&mut self) -> Result<(), String> {
        let anchor = &self.original.panes[0];
        if Layout::read(self.herdr, &self.original.tab, anchor).is_ok_and(|live| {
            live.panes == self.original.panes
                && live.placements == self.original.placements
                && live.focused == self.original.focused
        }) {
            return Ok(());
        }

        // A failed CLI reply can follow a successful move. Find only the
        // uniquely labelled tab created by this invocation before retrying.
        if self.scratch.is_none() {
            self.scratch = self
                .herdr
                .workspace_tabs(&self.original.workspace)?
                .into_iter()
                .find(|tab| tab.label == self.label)
                .map(|tab| tab.tab_id);
        }
        self.replay(&self.original.placements, true)
    }

    fn replay(&mut self, placements: &[Placement], restoring: bool) -> Result<(), String> {
        let parked = self.parked_panes()?;
        if !parked.iter().any(|&parked| parked) {
            self.scratch = None;
        }
        for (index, pane) in self.original.panes.iter().enumerate().skip(1) {
            let parked = self.parked_panes()?;
            if parked[index] {
                continue;
            }
            self.move_attempted = true;
            let moved = if let Some(scratch) = self.scratch.as_deref() {
                let target = self
                    .original
                    .panes
                    .iter()
                    .zip(parked)
                    .find_map(|(id, parked)| parked.then_some(id))
                    .ok_or("Temporary tab has no pane to split beside")?;
                self.herdr.move_pane_within_workspace(
                    &self.original.workspace,
                    pane,
                    &[
                        "--tab",
                        scratch,
                        "--target-pane",
                        target,
                        "--split",
                        "right",
                        "--no-focus",
                    ],
                    Some(scratch),
                )?
            } else {
                self.herdr.move_pane_within_workspace(
                    &self.original.workspace,
                    pane,
                    &[
                        "--new-tab",
                        "--workspace",
                        &self.original.workspace,
                        "--label",
                        &self.label,
                        "--no-focus",
                    ],
                    None,
                )?
            };
            self.scratch = Some(moved.target_tab);
            if moved.source_tab != self.original.tab {
                self.unexpected_source = true;
                return Err(format!(
                    "{pane} was moved from tab {} during arrangement",
                    moved.source_tab
                ));
            }
        }
        for placement in placements {
            let parked = self.parked_panes()?;
            if !parked[placement.pane] || parked[placement.beside] {
                return Err("Pane positions changed during arrangement".into());
            }
            let pane = &self.original.panes[placement.pane];
            let beside = &self.original.panes[placement.beside];
            let mut focus = "--no-focus";
            if *pane == self.original.focused {
                if self
                    .herdr
                    .tab_is_active(&self.original.workspace, &self.original.tab)?
                {
                    focus = "--focus";
                } else if !restoring {
                    return Err("The original tab became inactive during arrangement".into());
                }
            }
            self.move_attempted = true;
            let moved = self.herdr.move_pane_within_workspace(
                &self.original.workspace,
                pane,
                &[
                    "--tab",
                    &self.original.tab,
                    "--target-pane",
                    beside,
                    "--split",
                    placement.direction(),
                    "--ratio",
                    &placement.ratio.to_string(),
                    focus,
                ],
                Some(&self.original.tab),
            )?;
            if self.scratch.as_deref() != Some(&moved.source_tab) {
                self.unexpected_source = true;
                return Err(format!(
                    "{pane} was moved from tab {} during arrangement",
                    moved.source_tab
                ));
            }
        }
        let live = Layout::read(self.herdr, &self.original.tab, &self.original.panes[0])?;
        if live.panes != self.original.panes
            || live.placements != placements
            || (!restoring && live.focused != self.original.focused)
        {
            return Err("Herdr did not return the requested layout and focus".into());
        }
        Ok(())
    }

    // Verify both involved tabs before issuing another move.
    fn parked_panes(&self) -> Result<Vec<bool>, String> {
        let mut locations = vec![None; self.original.panes.len()];
        for row in self.herdr.workspace_panes(&self.original.workspace)? {
            let tab = row["tab_id"]
                .as_str()
                .ok_or("Herdr returned a pane without a tab")?;
            let parked = self.scratch.as_deref() == Some(tab);
            if !parked && tab != self.original.tab {
                continue;
            }
            let pane = row["pane_id"]
                .as_str()
                .ok_or("Herdr returned a pane without an ID")?;
            let index = self
                .original
                .panes
                .iter()
                .position(|id| id == pane)
                .ok_or("An unexpected pane is in one of the arrangement tabs")?;
            locations[index] = Some(parked);
        }
        if locations[0] != Some(false) {
            return Err("The original tab lost its first pane".into());
        }
        locations
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| "An original pane closed or moved to another tab".into())
    }
}
