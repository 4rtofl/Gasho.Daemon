// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The working servers, and the sessions and worktrees of all of them, as gasho-hub last told them (daemons): what the
// hub parts read with the `daemons` interface, in the order they came, and what calls and views name a session or a
// worktree by.
use gasho_protocol::{GitHubRepo, HubPartAgent, HubPartMachine, HubPartSession, HubPartWorktree, Int};
use gasho_wasm_host::core::{Agent, AgentModel, Session, WorkingServer, Worktree};
use serde_json::Value;

#[derive(Default)]
pub struct World {
    pub machines: Vec<HubPartMachine>,
    pub sessions: Vec<Session>,
    pub worktrees: Vec<Worktree>,
    /// What came last, to tell which lists changed.
    last: Option<(Value, Value, Value)>,
}

fn github(g: &Option<GitHubRepo>) -> Option<(String, String)> {
    g.as_ref().map(|g| (g.owner.clone(), g.name.clone()))
}

pub fn session_of(s: &HubPartSession) -> Session {
    Session {
        id: s.session_id.clone(),
        machine: s.machine.clone(),
        agent: s.agent.clone().unwrap_or_else(|| "claude".into()),
        cwd: s.cwd.clone(),
        name: s.name.clone().filter(|n| !n.is_empty()),
        managed: s.managed == Some(true),
        profile: s.profile.clone(),
        // Those the WIT names; another one is a status it does not know.
        status: match s.status.as_str() {
            st @ ("idle" | "busy" | "waiting") => st.into(),
            _ => "unknown".into(),
        },
        github: github(&s.github),
        branch: s.git_branch.clone(),
        repos: s
            .repos
            .iter()
            .flatten()
            .map(|r| {
                (
                    r.path.clone(),
                    r.dir
                        .clone()
                        .unwrap_or_else(|| format!("{}/{}", s.cwd.trim_end_matches('/'), r.path)),
                    github(&r.github),
                    r.branch.clone(),
                )
            })
            .collect(),
        title: s.title.clone().filter(|t| !t.is_empty()),
        started_at: time(&s.started_at),
        last_activity_at: time(&s.last_activity_at),
        pending_inputs: count(&s.pending_inputs),
        background: count(&s.background),
        awaiting: s.awaiting.clone(),
        previous_ids: s.previous_session_ids.clone().unwrap_or_default(),
        model: s.model.clone(),
    }
}

fn time(ms: &Option<Int>) -> Option<u64> {
    ms.as_ref().and_then(|n| u64::try_from(n.0).ok())
}

fn count(n: &Option<Int>) -> u32 {
    n.as_ref().map_or(0, |n| u32::try_from(n.0.max(0)).unwrap_or(u32::MAX))
}

fn agent_of(a: &HubPartAgent) -> Agent {
    Agent {
        id: a.id.clone(),
        status: a.status.clone(),
        can_launch: a.can_launch,
        operations: a.operations.clone(),
        models: a
            .models
            .iter()
            .map(|m| AgentModel {
                id: m.id.clone(),
                name: m.name.clone(),
                efforts: m.efforts.clone(),
                default_effort: m.default_effort.clone(),
            })
            .collect(),
    }
}

pub fn worktree_of(w: &HubPartWorktree) -> Worktree {
    Worktree {
        machine: w.machine.clone(),
        path: w.path.clone(),
        branch: w.branch.clone(),
        repo: w.repo.clone(),
        github: github(&w.github),
        sessions: w.sessions.clone(),
    }
}

impl World {
    /// Takes what gasho-hub told: the lists that changed ("machines", "sessions", "worktrees"), for lifecycle.changed.
    pub fn update(
        &mut self,
        machines: Vec<HubPartMachine>,
        sessions: Vec<HubPartSession>,
        worktrees: Vec<HubPartWorktree>,
    ) -> Vec<&'static str> {
        let now = (
            serde_json::to_value(&machines).unwrap_or_default(),
            serde_json::to_value(&sessions).unwrap_or_default(),
            serde_json::to_value(&worktrees).unwrap_or_default(),
        );
        let mut changed = Vec::new();
        match &self.last {
            None => changed.extend(["machines", "sessions", "worktrees"]),
            Some(was) => {
                if was.0 != now.0 {
                    changed.push("machines");
                }
                if was.1 != now.1 {
                    changed.push("sessions");
                }
                if was.2 != now.2 {
                    changed.push("worktrees");
                }
            }
        }
        self.sessions = sessions.iter().map(session_of).collect();
        self.worktrees = worktrees.iter().map(worktree_of).collect();
        self.machines = machines;
        self.last = Some(now);
        changed
    }

    /// The working servers, for the plugin `plugin` (the version of it enabled on each).
    pub fn machines(&self, plugin: &str) -> Vec<WorkingServer> {
        self.machines
            .iter()
            .map(|m| WorkingServer {
                id: m.id.clone(),
                name: m.name.clone(),
                online: m.online,
                plugin_version: m.plugins.get(plugin).cloned(),
                agents: m.agents.iter().flatten().map(agent_of).collect(),
                profiles: m.profiles.clone().unwrap_or_default(),
            })
            .collect()
    }

    pub fn session(&self, machine: Option<&str>, id: Option<&str>) -> Option<Session> {
        let id = id?;
        self.sessions
            .iter()
            .find(|s| s.id == id && machine.is_none_or(|m| s.machine == m))
            .cloned()
    }

    pub fn worktree(&self, machine: Option<&str>, path: Option<&str>) -> Option<Worktree> {
        let path = path?;
        self.worktrees
            .iter()
            .find(|w| w.path == path && machine.is_none_or(|m| w.machine == m))
            .cloned()
    }
}
