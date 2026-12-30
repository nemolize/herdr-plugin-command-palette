//! Dispatch into Herdr through $HERDR_BIN_PATH — the full CLI, JSON responses,
//! one process spawn per action (docs/design.md §3).
use std::process::Command as Proc;

use serde::Deserialize;

use crate::listing::{
    managed_worktree_workspaces, seed_from_row, source_repo_root, target_from_row,
    worktree_list_args, worktree_target, Target, WorktreeKey,
};

/// The palette's own name for `server stop`, so that a binary predating
/// `confirm` cannot run the shipped entry (docs/adr/0003).
pub const STOP_SERVER: [&str; 2] = ["palette", "stop-server"];

#[derive(Deserialize)]
struct Envelope {
    #[serde(default)]
    result: Option<serde_json::Value>,
    #[serde(default)]
    error: Option<ApiError>,
}

#[derive(Deserialize)]
struct ApiError {
    message: String,
}

#[derive(Deserialize)]
pub struct WorkspaceTab {
    pub tab_id: String,
    pub label: String,
}

pub struct PaneMove {
    pub source_tab: String,
    pub target_tab: String,
}

#[derive(Clone)]
pub struct Herdr {
    bin: String,
}

impl Herdr {
    pub fn new(bin: String) -> Self {
        Self { bin }
    }

    /// The CLI reports an API failure in its JSON body, and the body is what
    /// names it — the exit status is 1 for an API error and 1 for a missing
    /// binary alike, so it cannot tell the two apart on its own.
    fn call(&self, args: &[impl AsRef<std::ffi::OsStr>]) -> Result<serde_json::Value, String> {
        let out = Proc::new(&self.bin)
            .args(args)
            .output()
            .map_err(|e| format!("could not run {}: {e}", self.bin))?;

        read_response(&out.stdout, &out.stderr)
    }

    /// `herdr --version` prints a plain "herdr X.Y.Z" line rather than JSON, so
    /// this is the one call that does not go through `call`.
    pub fn version(&self) -> Option<String> {
        let out = Proc::new(&self.bin).arg("--version").output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        text.split_whitespace().last().map(str::to_owned)
    }

    /// The config template herdr ships, whose `[keys]` block carries every
    /// action's default binding. Like `version`, it is plain text rather than
    /// JSON and so does not go through `call`.
    ///
    /// None on any failure: a keys column the palette cannot fill is a column
    /// it leaves empty, never a reason to refuse to open.
    pub fn default_config(&self) -> Option<String> {
        let out = Proc::new(&self.bin).arg("--default-config").output().ok()?;
        if !out.status.success() {
            return None;
        }
        String::from_utf8(out.stdout).ok()
    }

    /// Runs a catalog entry. Surfaces a failure verbatim so a drifted entry
    /// reports itself the first time it is used rather than silently doing
    /// nothing (§4) — the caller names the command id alongside this.
    ///
    /// `Some` is something the user should read before the palette closes.
    pub fn dispatch(&self, args: &[String]) -> Result<Option<String>, String> {
        if args.first().map(String::as_str) == Some("update") {
            return self.update(args).map(Some);
        }
        if args == STOP_SERVER {
            return self.stop_server().map(|()| None);
        }
        self.call(args).map(|_| None)
    }

    /// `herdr update` refuses to run with `HERDR_ENV` set, which plugin panes
    /// inherit.
    fn update(&self, args: &[String]) -> Result<String, String> {
        let mut proc = Proc::new(&self.bin);
        proc.args(args).env_remove("HERDR_ENV");
        let said = self.judged_by_exit_status(proc, "herdr update")?;
        Ok(if said.is_empty() {
            "herdr update finished with no output".to_string()
        } else {
            said
        })
    }

    /// `server stop` answers nothing at all on success.
    fn stop_server(&self) -> Result<(), String> {
        let mut proc = Proc::new(&self.bin);
        proc.args(["server", "stop"]);
        self.judged_by_exit_status(proc, "herdr server stop")
            .map(|_| ())
    }

    /// For a command that answers in plain text or not at all, so there is no
    /// envelope to read. Either way the value is what herdr said.
    fn judged_by_exit_status(&self, mut proc: Proc, name: &str) -> Result<String, String> {
        let out = proc
            .output()
            .map_err(|e| format!("could not run {}: {e}", self.bin))?;
        let said = what_herdr_said(&out.stdout, &out.stderr);
        if out.status.success() {
            return Ok(said);
        }
        Err(if said.is_empty() {
            format!("{name} exited {}", out.status)
        } else {
            said
        })
    }

    /// Resolves a `resolve` key into candidate rows. The three list APIs all
    /// carry an id, a label and a `focused` flag, so one reader covers them;
    /// `worktree list` has none of the three and goes through `worktrees`.
    pub fn targets(&self, resolve: &str) -> Result<Vec<Target>, String> {
        // Matched whole, never by leading token: a catalog is user-replaceable
        // (`catalog::locate`), and this string is about to become argv. Reading
        // only the first word would let `workspace close` run a state-mutating
        // command at pick time wearing the name of a listing.
        let (collection, id_key) = match resolve {
            "pane list" => ("panes", "pane_id"),
            "tab list" => ("tabs", "tab_id"),
            "workspace list" => ("workspaces", "workspace_id"),
            other => return Err(format!("unsupported resolve target: {other}")),
        };
        let args: Vec<String> = resolve.split_whitespace().map(str::to_owned).collect();

        let result = self.call(&args)?;
        let rows = result
            .get(collection)
            .and_then(|v| v.as_array())
            .ok_or_else(|| format!("{resolve} returned no {collection}"))?;

        // A tab's own label is its per-workspace NUMBER, so on a real session
        // every tab is called "1" and the rows are indistinguishable. The
        // workspace name is what tells them apart, and tab rows carry the id to
        // look it up with.
        let workspaces = if collection == "tabs" {
            self.workspace_labels().unwrap_or_default()
        } else {
            Vec::new()
        };

        Ok(rows
            .iter()
            .filter_map(|row| target_from_row(row, id_key, &workspaces))
            .collect())
    }

    pub fn worktrees(&self, key: WorktreeKey, workspace: &str) -> Result<Vec<Target>, String> {
        let managed = match key {
            WorktreeKey::Path => Vec::new(),
            WorktreeKey::Workspace => managed_worktree_workspaces(
                &self
                    .call(&["workspace", "list"].map(str::to_owned))
                    .map_err(|e| format!("workspace list: {e}"))?,
            ),
        };
        let result = self.call(&worktree_list_args(workspace))?;
        let rows = result
            .get("worktrees")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "worktree list returned no worktrees".to_string())?;
        Ok(rows
            .iter()
            .filter_map(|row| worktree_target(row, key, &managed))
            .collect())
    }

    /// The repository behind `workspace`, whichever of its checkouts that is:
    /// `worktree create` and `open` refuse a linked one's workspace as source.
    pub fn repo_root(&self, workspace: &str) -> Result<String, String> {
        source_repo_root(&self.call(&worktree_list_args(workspace))?)
    }

    /// The current name of `id`, for seeding a rename. Empty when there is no
    /// name to edit, including when the lookup fails: an unseeded prompt still
    /// renames, so it is not worth refusing the stage over.
    pub fn current_label(&self, resolve: &str, id: &str) -> String {
        let (collection, id_key) = match resolve {
            "pane list" => ("panes", "pane_id"),
            "tab list" => ("tabs", "tab_id"),
            "workspace list" => ("workspaces", "workspace_id"),
            "agent list" => ("agents", "pane_id"),
            _ => return String::new(),
        };
        let args: Vec<String> = resolve.split_whitespace().map(str::to_owned).collect();
        let Ok(result) = self.call(&args) else {
            return String::new();
        };
        result
            .get(collection)
            .and_then(|v| v.as_array())
            .and_then(|rows| {
                rows.iter()
                    .find(|row| row.get(id_key).and_then(|v| v.as_str()) == Some(id))
            })
            .map(seed_from_row)
            .unwrap_or_default()
    }

    pub fn tab_is_active(&self, workspace_id: &str, tab: &str) -> Result<bool, String> {
        let result = self.call(&["workspace", "get", workspace_id])?;
        let workspace = &result["workspace"];
        let focused = workspace["focused"]
            .as_bool()
            .ok_or("Herdr returned no focus state for the workspace")?;
        let active_tab = workspace["active_tab_id"]
            .as_str()
            .ok_or("Herdr returned no active tab for the workspace")?;
        Ok(focused && active_tab == tab)
    }

    pub fn workspace_tabs(&self, workspace: &str) -> Result<Vec<WorkspaceTab>, String> {
        let mut result = self.call(&["tab", "list", "--workspace", workspace])?;
        serde_json::from_value(result["tabs"].take())
            .map_err(|_| "Herdr returned an unreadable tab list".to_string())
    }

    pub fn move_pane_within_workspace(
        &self,
        workspace: &str,
        pane: &str,
        flags: &[&str],
        destination: Option<&str>,
    ) -> Result<PaneMove, String> {
        let args = ["pane", "move", pane]
            .into_iter()
            .chain(flags.iter().copied())
            .collect::<Vec<_>>();
        let result = self.call(&args)?;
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
            || moved["pane"]["workspace_id"].as_str() != Some(workspace)
        {
            return Err(format!(
                "Herdr returned an unexpected destination for {pane}"
            ));
        }
        let source = moved["previous_tab_id"]
            .as_str()
            .ok_or("Herdr returned no source tab")?;
        Ok(PaneMove {
            source_tab: source.to_owned(),
            target_tab: new_tab.to_owned(),
        })
    }

    pub fn workspace_panes(&self, workspace: &str) -> Result<Vec<serde_json::Value>, String> {
        let args = ["pane", "list", "--workspace", workspace].map(str::to_owned);
        let result = self.call(&args)?;
        result
            .get("panes")
            .and_then(|v| v.as_array())
            .cloned()
            .ok_or_else(|| "pane list returned no panes".to_string())
    }

    /// `pane list` has no tab filter, so every pane is listed and the rows of
    /// other tabs are dropped here.
    pub fn tab_panes(&self, tab: &str) -> Result<Vec<serde_json::Value>, String> {
        let args = ["pane", "list"].map(str::to_owned);
        let result = self.call(&args)?;
        let rows = result
            .get("panes")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "pane list returned no panes".to_string())?;
        let panes: Vec<_> = rows
            .iter()
            .filter(|row| row.get("tab_id").and_then(|v| v.as_str()) == Some(tab))
            .cloned()
            .collect();
        if panes.is_empty() {
            return Err(format!("tab {tab} not found"));
        }
        Ok(panes)
    }

    pub fn pane(&self, pane: &str) -> Result<serde_json::Value, String> {
        let args = ["pane", "get", pane].map(str::to_owned);
        self.call(&args)?
            .get("pane")
            .cloned()
            .ok_or_else(|| "pane get returned no pane".to_string())
    }

    pub fn pane_layout(&self, pane: &str) -> Result<serde_json::Value, String> {
        self.call(&["pane", "layout", "--pane", pane])?
            .as_object_mut()
            .and_then(|result| result.remove("layout"))
            .ok_or_else(|| "Herdr returned no pane layout".into())
    }

    /// The last `lines` lines `pane` shows, as plain text — `--format text`
    /// prints the lines themselves rather than a JSON envelope.
    pub fn read_pane(&self, pane: &str, lines: u32) -> Result<String, String> {
        let out = Proc::new(&self.bin)
            .args([
                "pane",
                "read",
                pane,
                "--lines",
                &lines.to_string(),
                "--format",
                "text",
            ])
            .output()
            .map_err(|e| format!("could not run {}: {e}", self.bin))?;
        if !out.status.success() {
            return Err(read_response(&out.stdout, &out.stderr)
                .err()
                .unwrap_or_else(|| format!("pane read exited {}", out.status)));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// (workspace_id, label) pairs, for qualifying tab rows.
    fn workspace_labels(&self) -> Result<Vec<(String, String)>, String> {
        let args = ["workspace", "list"].map(str::to_owned).to_vec();
        let result = self.call(&args)?;
        Ok(result
            .get("workspaces")
            .and_then(|v| v.as_array())
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| {
                        let id = row.get("workspace_id")?.as_str()?;
                        let label = row.get("label").and_then(|v| v.as_str()).unwrap_or(id);
                        Some((id.to_string(), label.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Plugin actions merge into the same list, so one search covers both
    /// built-ins and other plugins (§4).
    pub fn plugin_actions(&self) -> Result<Vec<PluginAction>, String> {
        let args = ["plugin", "action", "list"].map(str::to_owned).to_vec();
        let result = self.call(&args)?;
        let rows = result
            .get("actions")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "plugin action list returned no actions".to_string())?;

        Ok(rows
            .iter()
            .filter_map(|row| {
                let plugin_id = row.get("plugin_id")?.as_str()?.to_string();
                let action_id = row.get("action_id")?.as_str()?.to_string();
                let title = row
                    .get("title")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&action_id)
                    .to_string();
                let platforms = row
                    .get("platforms")
                    .and_then(|v| v.as_array())
                    .map(|rows| {
                        rows.iter()
                            .filter_map(|c| c.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                let contexts = row
                    .get("contexts")
                    .and_then(|v| v.as_array())
                    .map(|rows| {
                        rows.iter()
                            .filter_map(|c| c.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                Some(PluginAction {
                    plugin_id,
                    action_id,
                    title,
                    contexts,
                    platforms,
                })
            })
            .collect())
    }
}

pub struct PluginAction {
    pub plugin_id: String,
    pub action_id: String,
    pub title: String,
    pub contexts: Vec<String>,
    pub platforms: Vec<String>,
}

impl PluginAction {
    /// An action declared for other platforms cannot run here. The listing
    /// returns every platform's rows, and a plugin shipping per-platform
    /// variants gives them the SAME title — so without this the palette shows
    /// duplicate rows that differ only in which one works.
    pub fn runs_on(&self, platform: &str) -> bool {
        self.platforms.is_empty() || self.platforms.iter().any(|p| p == platform)
    }
}

/// What `platforms` calls the host this binary was built for.
pub fn current_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        // Termux included: it travels inside `linux`, which is the whole reason
        // the manifest cannot declare it (docs/design.md §2).
        "linux"
    }
}

/// The value herdr returned, or the best message available for what went wrong.
/// Pure so the failure text is testable: it is the only thing the user sees when
/// a dispatch fails, and a herdr that answers with something other than the
/// envelope leaves this as the sole account of it.
fn read_response(stdout: &[u8], stderr: &[u8]) -> Result<serde_json::Value, String> {
    // herdr 0.9 writes a failure's envelope to stderr and leaves stdout empty.
    let parsed = serde_json::from_slice::<Envelope>(stdout)
        .or_else(|_| serde_json::from_slice::<Envelope>(stderr));
    let body: Envelope = parsed.map_err(|_| {
        let text = what_herdr_said(stdout, stderr);
        if text.is_empty() {
            "herdr returned no output".to_string()
        } else {
            text
        }
    })?;

    if let Some(err) = body.error {
        return Err(err.message);
    }
    body.result.ok_or_else(|| {
        format!(
            "herdr returned no result: {}",
            what_herdr_said(stdout, stderr)
        )
    })
}

/// A herdr that went wrong says why on stderr, and stdout is then empty, a
/// fragment or the envelope.
fn what_herdr_said(stdout: &[u8], stderr: &[u8]) -> String {
    let stderr = String::from_utf8_lossy(stderr);
    if stderr.trim().is_empty() {
        String::from_utf8_lossy(stdout).trim().to_string()
    } else {
        stderr.trim().to_string()
    }
}

/// A thread forking mid-write holds the script open until its exec, so running
/// it fails with ETXTBSY; run it once, with no arguments, until it starts.
#[cfg(test)]
pub(crate) fn write_stub(path: &std::path::Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;

    std::fs::write(path, script).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match Proc::new(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
        {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                assert!(std::time::Instant::now() < deadline, "{path:?} stayed busy");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            result => {
                result.unwrap();
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::STOP_SERVER;
    use super::{read_response, write_stub, Herdr, PluginAction, Proc};

    /// The envelope's own error is what names a failure; the exit status is 1
    /// for an API error and 1 for a missing binary alike.
    #[test]
    fn an_api_error_surfaces_its_message() {
        let body = br#"{"error":{"message":"pane not found"}}"#;
        let err = read_response(body, b"").expect_err("an error body is a failure");
        assert_eq!(err, "pane not found");
    }

    /// What herdr 0.9 actually does: the envelope on stderr, stdout empty.
    /// Read raw, the user would be shown the JSON instead of its message.
    #[test]
    fn an_api_error_on_stderr_surfaces_its_message() {
        let body = br#"{"error":{"code":"dirty_worktree_requires_force","message":"contains modified files"}}"#;
        let err = read_response(b"", body).expect_err("an error body is a failure");
        assert_eq!(err, "contains modified files");
    }

    #[test]
    fn a_result_body_is_returned() {
        let body = br#"{"result":{"panes":[]}}"#;
        let value = read_response(body, b"").expect("a result body is a success");
        assert!(value.get("panes").is_some(), "{value}");
    }

    /// A herdr that dies before writing its envelope explains itself on stderr,
    /// so that text is what the user needs rather than the empty stdout.
    #[test]
    fn non_json_output_falls_back_to_stderr() {
        let err = read_response(b"", b"error: unknown subcommand 'pane'\n")
            .expect_err("non-JSON is a failure");
        assert_eq!(err, "error: unknown subcommand 'pane'");
    }

    /// With nothing on stderr, whatever reached stdout is the only account of
    /// the failure — a usage line, say, printed where the envelope was due.
    #[test]
    fn non_json_output_falls_back_to_stdout_when_stderr_is_silent() {
        let err =
            read_response(b"Usage: herdr <command>\n", b"").expect_err("non-JSON is a failure");
        assert_eq!(err, "Usage: herdr <command>");
    }

    /// Both streams empty is its own case: without it the user is shown an
    /// empty string, which reads as the palette having done nothing.
    #[test]
    fn a_silent_failure_still_says_something() {
        let err = read_response(b"", b"").expect_err("no output is a failure");
        assert_eq!(err, "herdr returned no output");
    }

    /// A well-formed envelope carrying neither half is not a success: taking it
    /// as one would let a dispatch that did nothing report as having run.
    #[test]
    fn an_envelope_with_neither_result_nor_error_is_a_failure() {
        let err = read_response(b"{}", b"").expect_err("an empty envelope is a failure");
        assert_eq!(err, "herdr returned no result: {}");
    }

    /// What herdr said on stderr is the likelier cause than the envelope's
    /// shape, so it is what goes beside the generic message.
    #[test]
    fn an_envelope_with_neither_half_reports_stderr() {
        let err = read_response(br#"{"id":"1"}"#, b"warning: socket closed early\n")
            .expect_err("an empty envelope is a failure");
        assert_eq!(
            err,
            "herdr returned no result: warning: socket closed early"
        );
    }

    /// A stdout fragment beside it is not what went wrong; the envelope is.
    #[test]
    fn an_envelope_with_neither_half_on_stderr_reports_the_json() {
        let err = read_response(b"partial", b"{\"id\":\"1\"}\n")
            .expect_err("an empty envelope is a failure");
        assert_eq!(err, r#"herdr returned no result: {"id":"1"}"#);
    }

    #[test]
    fn an_envelope_with_neither_half_and_silent_stderr_reports_the_json() {
        let err = read_response(b"{\"id\":\"1\"}\n", b"  \n")
            .expect_err("an empty envelope is a failure");
        assert_eq!(err, r#"herdr returned no result: {"id":"1"}"#);
    }

    fn action(platforms: &[&str]) -> PluginAction {
        PluginAction {
            plugin_id: "p".into(),
            action_id: "a".into(),
            title: "t".into(),
            contexts: vec![],
            platforms: platforms.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn an_action_for_another_platform_is_not_offered() {
        // Observed live: a plugin ships windows twins whose titles match their
        // unix ones exactly, so an unfiltered list shows duplicate rows.
        assert!(!action(&["windows"]).runs_on("macos"));
        assert!(action(&["linux", "macos"]).runs_on("macos"));
    }

    #[test]
    fn an_action_declaring_no_platforms_runs_anywhere() {
        assert!(action(&[]).runs_on("macos"));
        assert!(action(&[]).runs_on("linux"));
    }

    /// A catalog is user-replaceable, so `resolve` is untrusted input that
    /// becomes argv. Anything but a supported listing must be refused before it
    /// can run — `targets` returns the rejection without spawning a process, so
    /// the bin path is never reached.
    #[test]
    fn rejects_a_resolve_that_is_not_a_supported_listing() {
        let herdr = Herdr::new("/nonexistent-herdr-binary".to_string());
        for hostile in [
            "workspace close",
            "tab close",
            "pane close",
            "worktree remove",
            "tab list --extra",
            "worktree list --workspace w1",
            "list",
            "",
        ] {
            let err = herdr.targets(hostile).expect_err(hostile);
            assert!(
                err.starts_with("unsupported resolve target"),
                "{hostile} was not refused: {err}"
            );
        }
    }

    fn stub(dir: &std::path::Path, body: &str) -> Herdr {
        let path = dir.join("herdr");
        write_stub(&path, &format!("#!/bin/sh\n{body}\n"));
        Herdr::new(path.to_string_lossy().into_owned())
    }

    /// Another thread forking while a stub is written made its first run fail
    /// with "Text file busy" (Linux only). It runs in a child process: the
    /// flood of exiting children interrupts syscalls of tests sharing a process.
    #[test]
    fn a_stub_runs_while_other_threads_spawn_processes() {
        let out = Proc::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "--ignored",
                "herdr::tests::stub_race_in_its_own_process",
            ])
            .output()
            .unwrap();
        let report = format!(
            "{}\n{}\n{}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "{report}");
        assert!(
            report.contains("1 passed"),
            "the child ran no test: {report}"
        );
    }

    #[test]
    #[ignore = "run by a_stub_runs_while_other_threads_spawn_processes"]
    fn stub_race_in_its_own_process() {
        let dir = std::env::temp_dir().join(format!("herdr-busy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        struct StopOnDrop(std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl Drop for StopOnDrop {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let _stop_spawners = StopOnDrop(stop.clone());
        for _ in 0..4 {
            let stop = stop.clone();
            std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let _ = Proc::new("true").status();
                }
            });
        }

        for i in 0..50 {
            let sub = dir.join(i.to_string());
            std::fs::create_dir_all(&sub).unwrap();
            let herdr = stub(&sub, "echo ok");
            let out = Proc::new(&herdr.bin).output().unwrap();
            assert_eq!(out.stdout, b"ok\n", "run {i}");
        }

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The stub refuses when it sees `HERDR_ENV`, as the real `herdr update` does.
    #[test]
    fn update_runs_without_herdr_env_and_other_commands_keep_it() {
        let dir = std::env::temp_dir().join(format!("herdr-update-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let herdr = stub(
            &dir,
            r#"if [ -n "$HERDR_ENV" ]; then echo "update failed: run outside herdr" >&2; exit 1; fi
echo plain text, not an envelope"#,
        );
        std::env::set_var("HERDR_ENV", "1");
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();

        assert_eq!(
            herdr.dispatch(&args(&["update", "--handoff"])),
            Ok(Some("plain text, not an envelope".to_string()))
        );
        assert!(herdr.dispatch(&args(&["server", "reload-config"])).is_err());
        std::env::remove_var("HERDR_ENV");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failed_update_reports_what_herdr_said() {
        let dir = std::env::temp_dir().join(format!("herdr-update-fail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let herdr = stub(&dir, "echo 'download failed' >&2; exit 1");
        let err = herdr
            .dispatch(&["update".to_string(), "--handoff".to_string()])
            .unwrap_err();
        assert_eq!(err, "download failed");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn server_stop_is_judged_by_its_exit_status_alone() {
        let dir = std::env::temp_dir().join(format!("herdr-stop-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let args = STOP_SERVER.map(str::to_owned);

        let silent = stub(&dir, r#"[ "$*" = "server stop" ]"#);
        assert_eq!(silent.dispatch(&args), Ok(None));
        let refused = dir.join("refused");
        std::fs::create_dir_all(&refused).unwrap();
        let err = stub(&refused, "echo 'no server' >&2; exit 1")
            .dispatch(&args)
            .unwrap_err();
        assert_eq!(err, "no server");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_agent_is_seeded_with_its_name_from_the_agent_list() {
        let dir = std::env::temp_dir().join(format!("herdr-seed-agent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let herdr = stub(
            &dir,
            r#"echo '{"result":{"agents":[{"pane_id":"w1:p1","name":"other"},{"pane_id":"w1:p2","name":"ship-repo-86"},{"pane_id":"w1:p3"}]}}'"#,
        );
        assert_eq!(herdr.current_label("agent list", "w1:p2"), "ship-repo-86");
        assert_eq!(herdr.current_label("agent list", "w1:p3"), "");
        assert_eq!(herdr.current_label("agent list", "w1:p9"), "");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failing_agent_list_seeds_nothing() {
        let dir = std::env::temp_dir().join(format!("herdr-seed-fail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let herdr = stub(&dir, "echo 'boom' >&2; exit 1");
        assert_eq!(herdr.current_label("agent list", "w1:p1"), "");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
