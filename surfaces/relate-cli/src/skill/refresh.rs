//! Post-upgrade skill-refresh subsystem (ADR-0261 / ADR-0262 / ADR-0632):
//! classify every detected agent's `<skills dir>/relate`, decide a refresh
//! plan — an unconditional auto-update of the installed targets, nothing
//! at all for the missing ones in a mixed set (ADR-0632: the installed
//! set is the user's curation; `upgrade` maintains it, never expands it),
//! the first-install consent matrix when nothing is installed anywhere —
//! and spawn `relate skill install` from the freshly replaced binary.
//!
//! Compiled only under the `upgrade` feature; the sole caller is
//! `crate::upgrade_cmd`.

use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

use crate::skill::agents;
use crate::skill::{classify_skill_dir, SkillDirState, MARKER_FILE, SKILL_NAME};

/// The pinned install prompt (ADR-0261). The trailing space is part of the
/// contract: the user types on the same line.
const INSTALL_PROMPT: &str = "Install the relate skill? [Y/n] ";

/// The pinned hint for a non-interactive, all-missing refresh without `--yes`.
const HINT_INSTALL: &str = "run: relate skill install";

/// The pinned remediation shown after a [`foreign_note`], pointing at the
/// standalone command that can replace foreign content with `--force`.
const FOREIGN_REMEDIATION: &str =
    "to replace it with the relate skill bundle, run: relate skill install --force";

/// One detected agent's refresh target.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SkillTarget {
    /// Canonical agent id, passed to `skill install --agent`.
    name: &'static str,
    /// `<skills dir>/relate`.
    dest: PathBuf,
    state: SkillDirState,
}

/// A single `skill install` spawn the plan wants to run. The refresh never
/// passes `--force`: `skill install` adopts a recognized unmarked bundle on
/// its own (ADR-0262).
#[derive(Debug, Clone, PartialEq, Eq)]
struct SkillSpawn {
    /// `Some(name)` targets one agent; `None` runs the unfiltered install.
    agent: Option<&'static str>,
}

/// The consent mode for the first-install flow (ADR-0261 §3), derived
/// once in [`skill_refresh`] from `--yes` and stdin's tty-ness: the
/// decision takes one typed value instead of two booleans whose four
/// combinations model three outcomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Consent {
    /// `--yes`: install the missing set without asking.
    Granted,
    /// Interactive without `--yes`: ask with [`INSTALL_PROMPT`] first.
    Prompt,
    /// Non-interactive without `--yes`: print [`HINT_INSTALL`] and
    /// install nothing.
    Hint,
}

impl Consent {
    #[cfg(test)]
    const ALL: [Self; 3] = [Self::Granted, Self::Prompt, Self::Hint];
}

/// The three-outcome consent matrix (ADR-0261 §3): `--yes` grants, an
/// interactive run prompts, anything else hints. Pure, so the matrix is
/// unit-pinned; [`skill_refresh`] feeds it the `--yes` flag and stdin's
/// tty-ness.
fn consent_mode(yes: bool, interactive: bool) -> Consent {
    if yes {
        Consent::Granted
    } else if interactive {
        Consent::Prompt
    } else {
        Consent::Hint
    }
}

/// Mutually exclusive spawn set decided by [`skill_refresh_decision`]
/// (ADR-0261, ADR-0632): `None` when nothing is installable, `AutoUpdate` for
/// installed targets (never touching missing ones in a mixed set), or
/// `FirstInstall` when nothing is installed anywhere (consent-gated at
/// execution).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum RefreshSpawns {
    #[default]
    None,
    AutoUpdate(Vec<SkillSpawn>),
    FirstInstall(Vec<SkillSpawn>),
}

/// The pure refresh plan (ADR-0261, scoped by ADR-0632).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct SkillRefreshPlan {
    spawns: RefreshSpawns,
    foreign: Vec<PathBuf>,
}

/// The one per-agent spawn list (ADR-0632's scoped form): every spawn
/// names its agent, so the child cannot reach a target the plan did not
/// decide. An empty partition yields no spawns.
fn per_agent(partition: &[&SkillTarget]) -> Vec<SkillSpawn> {
    partition
        .iter()
        .map(|t| SkillSpawn {
            agent: Some(t.name),
        })
        .collect()
}

/// The one unfiltered spawn (ADR-0261 §2's update-only form, or §3's
/// first install): legitimate only for the partition that is the sole
/// non-empty one — a property the decision's match guarantees by
/// construction, never a pairing a caller could get wrong.
fn whole_set() -> Vec<SkillSpawn> {
    vec![SkillSpawn { agent: None }]
}

/// Resolve every detected agent's `<skills dir>/relate` and classify it.
fn detected_skill_targets() -> Vec<SkillTarget> {
    agents::detect_agents()
        .into_iter()
        .filter_map(|agent| {
            let dest = agent.skills_path()?.join(SKILL_NAME);
            let state = classify_skill_dir(&dest);
            Some(SkillTarget {
                name: agent.name,
                dest,
                state,
            })
        })
        .collect()
}

/// Final post-consent refresh action produced by [`resolve_refresh_action`].
#[derive(Debug, Clone, PartialEq, Eq)]
enum RefreshAction {
    Nothing,
    Run(Vec<SkillSpawn>),
    Prompt(Vec<SkillSpawn>),
    Hint,
}

/// Combine [`RefreshSpawns`] with the derived [`Consent`] into one flat
/// execution action.
fn resolve_refresh_action(spawns: RefreshSpawns, consent: Consent) -> RefreshAction {
    match (spawns, consent) {
        (RefreshSpawns::None, _) => RefreshAction::Nothing,
        (RefreshSpawns::AutoUpdate(spawns), _)
        | (RefreshSpawns::FirstInstall(spawns), Consent::Granted) => RefreshAction::Run(spawns),
        (RefreshSpawns::FirstInstall(spawns), Consent::Prompt) => RefreshAction::Prompt(spawns),
        (RefreshSpawns::FirstInstall(_), Consent::Hint) => RefreshAction::Hint,
    }
}

/// The pure decision (ADR-0261, scoped by ADR-0632) over the classified
/// targets: one exhaustive pass sorts them into Foreign (reported, never
/// spawned against), installed (auto-update) and Missing, then one
/// exhaustive match over the partitions builds the plan. ADR-0632's safety
/// condition — the unfiltered spawn only for the partition that is the sole
/// non-empty one — and its curation rule — a mixed set updates the installed
/// targets and leaves the missing ones strictly alone — hold by construction.
fn skill_refresh_decision(targets: &[SkillTarget]) -> SkillRefreshPlan {
    let mut foreign: Vec<PathBuf> = Vec::new();
    let mut installed: Vec<&SkillTarget> = Vec::new();
    let mut missing: Vec<&SkillTarget> = Vec::new();
    for t in targets {
        match t.state {
            SkillDirState::Foreign => foreign.push(t.dest.clone()),
            SkillDirState::Missing => missing.push(t),
            SkillDirState::Owned | SkillDirState::Legacy => installed.push(t),
        }
    }

    let scoped = |partition: &[&SkillTarget]| {
        if partition.len() == targets.len() {
            whole_set()
        } else {
            per_agent(partition)
        }
    };
    let spawns = match (installed.as_slice(), missing.as_slice()) {
        ([], []) => RefreshSpawns::None,
        ([], missing) => RefreshSpawns::FirstInstall(scoped(missing)),
        (installed, _) => RefreshSpawns::AutoUpdate(scoped(installed)),
    };
    SkillRefreshPlan { spawns, foreign }
}

/// After a successful replace, refresh the installed skill bundle per
/// ADR-0261 as scoped by ADR-0632.
pub fn skill_refresh(yes: bool, exe: &Path) {
    let targets = detected_skill_targets();
    let consent = consent_mode(yes, io::stdin().is_terminal());
    let plan = skill_refresh_decision(&targets);

    for path in &plan.foreign {
        println!("{}", foreign_note(path));
        println!("{FOREIGN_REMEDIATION}");
    }

    match resolve_refresh_action(plan.spawns, consent) {
        RefreshAction::Nothing => {}
        RefreshAction::Run(spawns) => run_spawns(exe, &spawns),
        RefreshAction::Prompt(spawns) => {
            if prompt_skill_refresh() {
                run_spawns(exe, &spawns);
            }
        }
        RefreshAction::Hint => println!("{HINT_INSTALL}"),
    }
}

/// Run one spawn list through the new binary: the auto-update, the
/// `--yes` install, and the consented prompt install all pass through
/// here, so how the refresh spawns changes in one place.
fn run_spawns(exe: &Path, spawns: &[SkillSpawn]) {
    for spawn in spawns {
        spawn_skill_install(exe, spawn.agent);
    }
}

/// The per-path `foreign_note` line (ADR-0261), with the path sanitized like
/// every other interpolated user-facing string.
fn foreign_note(path: &Path) -> String {
    let path = relate_formatter::strip_unsafe_output_chars(&path.display().to_string());
    format!(
        "note: {path} is not a recognizable relate skill (no {MARKER_FILE} marker, and SKILL.md does not declare name: {SKILL_NAME} with a version line); leaving it untouched"
    )
}

/// Ask [`INSTALL_PROMPT`]; empty, `y`, and `yes` (trimmed, any case) mean yes.
fn prompt_skill_refresh() -> bool {
    print!("{INSTALL_PROMPT}");
    let _ = io::stdout().flush();
    // The one terminal-prompt answer kit (fail-closed): an unread line and
    // an unrecognized answer both decline.
    crate::prompt::read_answer(&mut io::stdin().lock())
        .is_some_and(|line| crate::prompt::answer_is_yes(&line))
}

/// The argv (after the binary path) for a `skill install` spawn. Pure, so the
/// `--agent` ordering is unit-tested without spawning. The refresh never emits
/// `--force` (ADR-0262).
fn skill_install_args(agent: Option<&str>) -> Vec<String> {
    let mut args = vec!["skill".to_string(), "install".to_string()];
    if let Some(agent) = agent {
        args.push("--agent".to_string());
        args.push(agent.to_string());
    }
    args
}

/// Spawn the NEW binary (`exe` was just replaced) as `relate skill
/// install` with inherited stdio, so the new embedded skill bundle is what
/// gets installed; the old process only holds the old bundle.
fn spawn_skill_install(exe: &Path, agent: Option<&'static str>) {
    match std::process::Command::new(exe)
        .args(skill_install_args(agent))
        .status()
    {
        Ok(status) if status.success() => {}
        Ok(status) => crate::print_error(format!(
            "warning: `relate skill install` exited with {status}; the binary upgrade itself succeeded"
        )),
        Err(e) => crate::print_error(format!(
            "warning: could not run `relate skill install`: {e}; the binary upgrade itself succeeded"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a decision-matrix target with a path derived from its name.
    fn target(name: &'static str, state: SkillDirState) -> SkillTarget {
        SkillTarget {
            name,
            dest: PathBuf::from(format!("/skills/{name}")),
            state,
        }
    }

    fn spawn(agent: Option<&'static str>) -> SkillSpawn {
        SkillSpawn { agent }
    }

    /// ADR-0261's decision matrix, pinned as the plan's shapes: the
    /// whole decision is one exhaustive match, so every set shape's plan
    /// is asserted directly — the consent mode gates only the
    /// first-install spawns, at execution.
    #[test]
    fn skill_refresh_decision_skips_without_agents() {
        // No agents -> the silent skip (ADR-0069 §7): every list empty.
        assert_eq!(skill_refresh_decision(&[]), SkillRefreshPlan::default());
    }

    /// ADR-0261 §3's three-outcome matrix, pinned: `--yes` grants
    /// regardless of interactivity, an interactive run prompts, anything
    /// else hints.
    #[test]
    fn consent_mode_pins_the_adr_0261_matrix() {
        for interactive in [true, false] {
            assert_eq!(
                consent_mode(true, interactive),
                Consent::Granted,
                "interactive={interactive}"
            );
        }
        assert_eq!(consent_mode(false, true), Consent::Prompt);
        assert_eq!(consent_mode(false, false), Consent::Hint);
    }

    #[test]
    fn skill_refresh_decision_installed_single_spawn() {
        // ADR-0262: the refresh never forces; the child adopts a
        // recognized unmarked bundle. Owned, Legacy, and both together:
        // the installed partition is the whole set, so the auto-update
        // is the one unfiltered spawn.
        let owned = [target("a", SkillDirState::Owned)];
        let legacy = [target("a", SkillDirState::Legacy)];
        let both = [
            target("a", SkillDirState::Owned),
            target("b", SkillDirState::Legacy),
        ];
        for targets in [&owned[..], &legacy[..], &both[..]] {
            let plan = skill_refresh_decision(targets);
            assert_eq!(plan.spawns, RefreshSpawns::AutoUpdate(vec![spawn(None)]));
            assert!(plan.foreign.is_empty());
        }
    }

    #[test]
    fn skill_refresh_decision_installed_plus_foreign_per_agent_unforced() {
        let targets = [
            target("a", SkillDirState::Owned),
            target("b", SkillDirState::Legacy),
            target("c", SkillDirState::Foreign),
        ];
        let plan = skill_refresh_decision(&targets);
        assert_eq!(
            plan.spawns,
            RefreshSpawns::AutoUpdate(vec![spawn(Some("a")), spawn(Some("b"))])
        );
        assert_eq!(plan.foreign, vec![PathBuf::from("/skills/c")]);
    }

    #[test]
    fn skill_refresh_decision_mixed_scopes_auto_update_to_installed() {
        let targets = [
            target("a", SkillDirState::Owned),
            target("b", SkillDirState::Missing),
        ];
        let plan = skill_refresh_decision(&targets);
        assert_eq!(
            plan.spawns,
            RefreshSpawns::AutoUpdate(vec![spawn(Some("a"))])
        );
        assert!(plan.foreign.is_empty());
    }

    #[test]
    fn skill_refresh_decision_mixed_plus_foreign_updates_installed_only() {
        let targets = [
            target("a", SkillDirState::Owned),
            target("b", SkillDirState::Missing),
            target("c", SkillDirState::Foreign),
        ];
        let plan = skill_refresh_decision(&targets);
        assert_eq!(
            plan.spawns,
            RefreshSpawns::AutoUpdate(vec![spawn(Some("a"))])
        );
        assert_eq!(plan.foreign, vec![PathBuf::from("/skills/c")]);
    }

    #[test]
    fn skill_refresh_decision_all_missing_is_the_first_install_set() {
        let targets = [target("a", SkillDirState::Missing)];
        let plan = skill_refresh_decision(&targets);
        assert_eq!(plan.spawns, RefreshSpawns::FirstInstall(vec![spawn(None)]));
        assert!(plan.foreign.is_empty());
    }

    #[test]
    fn skill_refresh_decision_all_missing_with_foreign_per_agent() {
        let targets = [
            target("a", SkillDirState::Missing),
            target("b", SkillDirState::Foreign),
        ];
        let plan = skill_refresh_decision(&targets);
        assert_eq!(
            plan.spawns,
            RefreshSpawns::FirstInstall(vec![spawn(Some("a"))])
        );
        assert_eq!(plan.foreign, vec![PathBuf::from("/skills/b")]);
    }

    #[test]
    fn skill_refresh_decision_all_foreign_reports_only() {
        let targets = [
            target("a", SkillDirState::Foreign),
            target("b", SkillDirState::Foreign),
        ];
        let plan = skill_refresh_decision(&targets);
        assert_eq!(plan.spawns, RefreshSpawns::None);
        assert_eq!(
            plan.foreign,
            vec![PathBuf::from("/skills/a"), PathBuf::from("/skills/b")]
        );
    }

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct RefreshStateModel {
        present: std::collections::BTreeSet<SkillDirState>,
        consent: Consent,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum RefreshModelEvent {
        Toggle(SkillDirState),
        SetConsent(Consent),
    }

    impl RefreshStateModel {
        fn targets(&self) -> Vec<SkillTarget> {
            self.present
                .iter()
                .map(|&state| target(state.label(), state))
                .collect()
        }
    }

    impl kla::Machine for RefreshStateModel {
        type Event = RefreshModelEvent;
        type Output = ();

        fn step(&mut self, event: Self::Event, _: &mut Vec<()>) -> Result<(), kla::Disabled> {
            match event {
                RefreshModelEvent::Toggle(state) => {
                    if !self.present.remove(&state) {
                        self.present.insert(state);
                    }
                }
                RefreshModelEvent::SetConsent(consent) => self.consent = consent,
            }
            Ok(())
        }

        fn invariant(&self) -> Result<(), &'static str> {
            let targets = self.targets();
            let has_installed = self.present.contains(&SkillDirState::Owned)
                || self.present.contains(&SkillDirState::Legacy);
            let has_missing = self.present.contains(&SkillDirState::Missing);
            let has_foreign = self.present.contains(&SkillDirState::Foreign);

            let plan = skill_refresh_decision(&targets);
            if plan.foreign.is_empty() == has_foreign {
                return Err("ForeignReportTracksForeignTargets");
            }
            match &plan.spawns {
                RefreshSpawns::None => {
                    if has_installed || has_missing {
                        return Err("NoneOnlyWhenNeitherInstalledNorMissing");
                    }
                }
                RefreshSpawns::AutoUpdate(spawns) => {
                    if !has_installed || spawns.is_empty() {
                        return Err("AutoUpdateRequiresNonEmptyInstalled");
                    }
                    let whole = !has_missing && !has_foreign;
                    if whole != (spawns == &[spawn(None)]) {
                        return Err("AutoUpdateWholeSetOnlyWhenSolePartition");
                    }
                }
                RefreshSpawns::FirstInstall(spawns) => {
                    if has_installed || !has_missing || spawns.is_empty() {
                        return Err("FirstInstallRequiresMissingWithoutInstalled");
                    }
                    let whole = !has_foreign;
                    if whole != (spawns == &[spawn(None)]) {
                        return Err("FirstInstallWholeSetOnlyWithoutForeign");
                    }
                }
            }

            match resolve_refresh_action(plan.spawns, self.consent) {
                RefreshAction::Nothing => {
                    if has_installed || has_missing {
                        return Err("NothingOnlyWhenNeitherInstalledNorMissing");
                    }
                }
                RefreshAction::Run(spawns) => {
                    if spawns.is_empty() {
                        return Err("RunNeverHasEmptySpawns");
                    }
                    if !has_installed && !(has_missing && self.consent == Consent::Granted) {
                        return Err("RunRequiresInstalledOrGrantedFirstInstall");
                    }
                }
                RefreshAction::Prompt(spawns) => {
                    if spawns.is_empty()
                        || has_installed
                        || !has_missing
                        || self.consent != Consent::Prompt
                    {
                        return Err("PromptRequiresPromptConsentFirstInstall");
                    }
                }
                RefreshAction::Hint => {
                    if has_installed || !has_missing || self.consent != Consent::Hint {
                        return Err("HintRequiresHintConsentFirstInstall");
                    }
                }
            }
            Ok(())
        }
    }

    impl kla::Explore for RefreshStateModel {
        fn events(&self, out: &mut Vec<Self::Event>) {
            for state in SkillDirState::ALL {
                out.push(RefreshModelEvent::Toggle(state));
            }
            for consent in Consent::ALL {
                out.push(RefreshModelEvent::SetConsent(consent));
            }
        }
    }

    #[test]
    fn kla_refresh_spawns_exhaustive_partition_matrix() {
        let init = RefreshStateModel {
            present: std::collections::BTreeSet::new(),
            consent: Consent::Hint,
        };
        let stats = kla::checker(init)
            .exact()
            .max_states(1_000)
            .check()
            .unwrap();
        assert_eq!(
            stats.distinct,
            (1usize << SkillDirState::ALL.len()) * Consent::ALL.len()
        );
    }

    #[test]
    fn message_templates_match_the_adr_byte_for_byte() {
        assert_eq!(INSTALL_PROMPT, "Install the relate skill? [Y/n] ");
        assert_eq!(HINT_INSTALL, "run: relate skill install");
        assert_eq!(
            FOREIGN_REMEDIATION,
            "to replace it with the relate skill bundle, run: relate skill install --force"
        );
        assert_eq!(
            foreign_note(Path::new("/x/relate")),
            "note: /x/relate is not a recognizable relate skill \
             (no .relate-installed marker, and SKILL.md does not declare name: relate with a version line); leaving it untouched"
        );
    }

    #[test]
    fn skill_install_args_never_contains_force() {
        assert_eq!(skill_install_args(None), vec!["skill", "install"]);
        assert_eq!(
            skill_install_args(Some("claude-code")),
            vec!["skill", "install", "--agent", "claude-code"]
        );
        // ADR-0262: the refresh never builds a `--force` argument, for any
        // agent selection.
        for agent in [None, Some("claude-code")] {
            assert!(
                !skill_install_args(agent).iter().any(|a| a == "--force"),
                "refresh argv must not force: {:?}",
                skill_install_args(agent)
            );
        }
    }

    #[test]
    fn the_shared_answer_classifier_accepts_empty_y_and_yes() {
        for yes in ["", "  ", "y", "Y", "yes", "YES", " y ", " Yes ", "yEs\n"] {
            assert!(
                crate::prompt::answer_is_yes(yes),
                "expected yes for {yes:?}"
            );
        }
    }

    #[test]
    fn the_shared_answer_classifier_declines_everything_else() {
        for no in ["n", "N", "no", "NO", " no ", "nope", "ye", "yess", "1"] {
            assert!(!crate::prompt::answer_is_yes(no), "expected no for {no:?}");
        }
    }
}
