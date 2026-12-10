//! Lanes, work sources and limits (`TOK-010`..`TOK-031`, section 8.2).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::catalog::WaitReason;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum LaneState {
    Running,
    Waiting { reason: WaitReason },
    Queued,
    Done { summary: String },
}

impl LaneState {
    /// Label for the Lanes panel (`TOK-031`).
    pub fn label(&self) -> &'static str {
        match self {
            LaneState::Running => "Running",
            LaneState::Waiting {
                reason: WaitReason::User { .. },
            } => "Waiting on you",
            LaneState::Waiting {
                reason: WaitReason::Job { .. },
            } => "Waiting on job",
            LaneState::Waiting {
                reason: WaitReason::Ci { .. },
            } => "Waiting on CI",
            LaneState::Queued => "Queued",
            LaneState::Done { .. } => "Done",
        }
    }
}

/// Where background work comes from, in the order the scheduler tries them (section 8.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum WorkItem {
    /// Read-only look-ahead for a waiting lane, in a side context.
    LookAhead {
        lane: String,
    },
    Backlog {
        task: String,
    },
    ForgeIssue {
        project: String,
        iid: u64,
        title: String,
    },
    Chore {
        kind: ChoreKind,
        detail: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChoreKind {
    MissingTests,
    DocsForNewApi,
    LintFixes,
    ReviewOwnDiff,
}

/// Settings (`TOK-030`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TokenMaxxingSettings {
    pub enabled: bool,
    pub max_lanes: usize,
    pub tokens_per_hour: Option<u64>,
    pub look_ahead: bool,
    pub backlog: bool,
    pub forge_issues: bool,
    pub chores: bool,
    /// Forge label marking issues agents may take (default `agent-ok`).
    pub issue_label: String,
}

impl TokenMaxxingSettings {
    /// On by default for local models, off for paid cloud providers (`TOK-030`).
    pub fn default_for(cloud: bool) -> Self {
        Self {
            enabled: !cloud,
            max_lanes: 3,
            tokens_per_hour: None,
            look_ahead: true,
            backlog: true,
            forge_issues: true,
            chores: true,
            issue_label: "agent-ok".into(),
        }
    }

    /// Laptops on battery default to one lane (`NFR-031`).
    pub fn on_battery(mut self) -> Self {
        self.max_lanes = 1;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lane {
    pub id: String,
    pub title: String,
    pub branch: String,
    pub state: LaneState,
    pub background: bool,
}

/// Book-keeping for one project's lanes.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct LaneBoard {
    pub lanes: BTreeMap<String, Lane>,
    pub backlog: Vec<String>,
    /// Tokens produced while another lane was waiting (`TOK-032`).
    pub tokens_while_waiting: u64,
    #[serde(skip)]
    tokens_this_hour: u64,
}

impl LaneBoard {
    pub fn active(&self) -> usize {
        self.lanes
            .values()
            .filter(|l| !matches!(l.state, LaneState::Done { .. }))
            .count()
    }

    pub fn waiting(&self) -> impl Iterator<Item = &Lane> {
        self.lanes
            .values()
            .filter(|l| matches!(l.state, LaneState::Waiting { .. }))
    }

    pub fn set_state(&mut self, lane: &str, state: LaneState) {
        if let Some(l) = self.lanes.get_mut(lane) {
            l.state = state;
        }
    }

    pub fn record_tokens(&mut self, lane: &str, tokens: u64) {
        self.tokens_this_hour += tokens;
        if self.waiting().any(|l| l.id != lane) {
            self.tokens_while_waiting += tokens;
        }
    }

    pub fn reset_hour(&mut self) {
        self.tokens_this_hour = 0;
    }

    /// Pick the next piece of background work, if any is allowed now.
    pub fn next_work(
        &self,
        settings: &TokenMaxxingSettings,
        issues: &[(String, u64, String)],
        chores: &[(ChoreKind, String)],
        already_looked_ahead: &[String],
    ) -> Option<WorkItem> {
        if !settings.enabled {
            return None;
        }
        if settings
            .tokens_per_hour
            .is_some_and(|cap| self.tokens_this_hour >= cap)
        {
            return None;
        }
        if settings.look_ahead {
            if let Some(l) = self.waiting().find(|l| {
                matches!(
                    l.state,
                    LaneState::Waiting {
                        reason: WaitReason::Job { .. } | WaitReason::Ci { .. }
                    }
                ) && !already_looked_ahead.contains(&l.id)
            }) {
                return Some(WorkItem::LookAhead { lane: l.id.clone() });
            }
        }
        // New lanes beyond this point need capacity.
        if self.active() >= settings.max_lanes {
            return None;
        }
        if settings.backlog {
            if let Some(t) = self.backlog.first() {
                return Some(WorkItem::Backlog { task: t.clone() });
            }
        }
        if settings.forge_issues {
            if let Some((p, iid, title)) = issues.first() {
                return Some(WorkItem::ForgeIssue {
                    project: p.clone(),
                    iid: *iid,
                    title: title.clone(),
                });
            }
        }
        if settings.chores {
            if let Some((k, d)) = chores.first() {
                return Some(WorkItem::Chore {
                    kind: *k,
                    detail: d.clone(),
                });
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lane(id: &str, state: LaneState) -> Lane {
        Lane {
            id: id.into(),
            title: id.into(),
            branch: format!("app/lane/{id}"),
            state,
            background: true,
        }
    }

    #[test]
    fn tok_work_order_look_ahead_backlog_issues_chores() {
        let s = TokenMaxxingSettings::default_for(false);
        let mut b = LaneBoard::default();
        b.lanes.insert(
            "a".into(),
            lane(
                "a",
                LaneState::Waiting {
                    reason: WaitReason::Job {
                        job_id: "j1".into(),
                        command: "cargo test".into(),
                    },
                },
            ),
        );
        b.backlog.push("write docs".into());
        let issues = vec![("grp/proj".to_string(), 7u64, "Fix flaky test".to_string())];
        let chores = vec![(ChoreKind::LintFixes, "clippy".to_string())];

        assert_eq!(
            b.next_work(&s, &issues, &chores, &[]),
            Some(WorkItem::LookAhead { lane: "a".into() })
        );
        assert_eq!(
            b.next_work(&s, &issues, &chores, &["a".into()]),
            Some(WorkItem::Backlog {
                task: "write docs".into()
            })
        );
        b.backlog.clear();
        assert!(matches!(
            b.next_work(&s, &issues, &chores, &["a".into()]),
            Some(WorkItem::ForgeIssue { iid: 7, .. })
        ));
        assert!(matches!(
            b.next_work(&s, &[], &chores, &["a".into()]),
            Some(WorkItem::Chore { .. })
        ));
    }

    #[test]
    fn tok_030_limits() {
        let mut s = TokenMaxxingSettings::default_for(true);
        assert!(!s.enabled, "off by default for paid cloud providers");
        assert!(TokenMaxxingSettings::default_for(false).enabled);
        assert_eq!(
            TokenMaxxingSettings::default_for(false)
                .on_battery()
                .max_lanes,
            1
        );
        s.enabled = true;
        s.max_lanes = 1;
        let mut b = LaneBoard::default();
        b.backlog.push("t".into());
        b.lanes.insert("x".into(), lane("x", LaneState::Running));
        assert_eq!(b.next_work(&s, &[], &[], &[]), None, "lane limit reached");
        s.max_lanes = 3;
        s.tokens_per_hour = Some(100);
        b.record_tokens("x", 150);
        assert_eq!(b.next_work(&s, &[], &[], &[]), None, "hourly budget spent");
    }

    #[test]
    fn tok_032_tokens_while_waiting() {
        let mut b = LaneBoard::default();
        b.lanes.insert(
            "a".into(),
            lane(
                "a",
                LaneState::Waiting {
                    reason: WaitReason::User {
                        surface_id: "s".into(),
                    },
                },
            ),
        );
        b.lanes.insert("b".into(), lane("b", LaneState::Running));
        b.record_tokens("b", 40);
        b.record_tokens("a", 5);
        assert_eq!(b.tokens_while_waiting, 40);
        assert_eq!(b.lanes["a"].state.label(), "Waiting on you");
    }
}
