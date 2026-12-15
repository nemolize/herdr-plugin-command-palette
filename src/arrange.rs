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

pub fn apply(herdr: &Herdr, tab: &str, pane: &str, preset: &str) -> Result<(), String> {
    let original = Layout::read(herdr, tab, pane)?;
    let placements = Preset::choices(original.panes.len())
        .find(|choice| choice.id == preset)
        .ok_or_else(|| "This preset is unavailable for the current pane count".to_string())?
        .placements();
    if placements == original.placements {
        return Ok(());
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
    if let Err(error) = arrangement.replay(&placements) {
        if !arrangement.move_attempted {
            return Err(error);
        }
        if arrangement.unexpected_source {
            return Err(format!(
                "Check tab {tab} and temporary tab {}. {error}",
                arrangement.scratch.as_deref().unwrap_or(&arrangement.label),
            ));
        }
        return Err(match arrangement.restore() {
            Ok(()) => format!("Original layout is in place. {error}"),
            Err(recovery) => {
                let scratch = arrangement.scratch.as_deref().unwrap_or(&arrangement.label);
                format!(
                    "Check tab {tab} and temporary tab {scratch}. {error}. Recovery: {recovery}"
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

struct Move {
    source_tab: String,
    target_tab: String,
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
            let result =
                self.herdr
                    .call(&["tab", "list", "--workspace", &self.original.workspace])?;
            let tabs = result["tabs"]
                .as_array()
                .ok_or("Herdr returned no tab list")?;
            self.scratch = tabs.iter().find_map(|tab| {
                (tab["label"].as_str() == Some(&self.label))
                    .then(|| tab["tab_id"].as_str())
                    .flatten()
                    .map(str::to_owned)
            });
        }
        self.replay(&self.original.placements)
    }

    fn replay(&mut self, placements: &[Placement]) -> Result<(), String> {
        let locations = self.locations()?;
        if !locations.iter().any(|&parked| parked) {
            self.scratch = None;
        }
        for (index, pane) in self.original.panes.iter().enumerate().skip(1) {
            let locations = self.locations()?;
            if locations[index] {
                continue;
            }
            self.move_attempted = true;
            let moved = if let Some(scratch) = self.scratch.as_deref() {
                let target = self
                    .original
                    .panes
                    .iter()
                    .zip(locations)
                    .find_map(|(id, parked)| parked.then_some(id))
                    .ok_or("Temporary tab has no pane to split beside")?;
                self.move_pane(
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
                self.move_pane(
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
            let locations = self.locations()?;
            if !locations[placement.pane] || locations[placement.beside] {
                return Err("Pane positions changed during arrangement".into());
            }
            let pane = &self.original.panes[placement.pane];
            let beside = &self.original.panes[placement.beside];
            let focus = if *pane == self.original.focused {
                "--focus"
            } else {
                "--no-focus"
            };
            self.move_attempted = true;
            let moved = self.move_pane(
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
            || live.focused != self.original.focused
        {
            return Err("Herdr did not return the requested layout and focus".into());
        }
        Ok(())
    }

    // True for panes in the temporary tab. Before moving anything, ensure
    // the two involved tabs contain only the panes from the starting layout.
    fn locations(&self) -> Result<Vec<bool>, String> {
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

    fn move_pane(
        &self,
        pane: &str,
        flags: &[&str],
        destination: Option<&str>,
    ) -> Result<Move, String> {
        let args = ["pane", "move", pane]
            .into_iter()
            .chain(flags.iter().copied())
            .collect::<Vec<_>>();
        let result = self.herdr.call(&args)?;
        let moved = &result["move_result"];
        if moved["changed"].as_bool() != Some(true) {
            let reason = moved["reason"]
                .as_str()
                .unwrap_or("missing move confirmation");
            return Err(format!("Herdr did not move {pane}: {reason}"));
        }
        let new_tab = moved["pane"]["tab_id"]
            .as_str()
            .ok_or("Herdr returned no destination tab")?;
        let expected = destination.or_else(|| moved["created_tab"]["tab_id"].as_str());
        if Some(new_tab) != expected
            || moved["pane"]["pane_id"].as_str() != Some(pane)
            || moved["pane"]["workspace_id"].as_str() != Some(&self.original.workspace)
        {
            return Err(format!(
                "Herdr returned an unexpected destination for {pane}"
            ));
        }
        let source = moved["previous_tab_id"]
            .as_str()
            .ok_or("Herdr returned no source tab")?;
        Ok(Move {
            source_tab: source.to_owned(),
            target_tab: new_tab.to_owned(),
        })
    }
}
