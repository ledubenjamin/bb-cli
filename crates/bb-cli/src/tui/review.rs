//! Read-only repository views in Explore's third pane.

use std::{fmt, num::NonZeroU64};

use anyhow::{Context, Result, bail};
use bb_api::{
    PullRequestId, RepoRef,
    merge_queues::{MergeQueue, MergeQueueEntry, MergeQueueId},
    models::{PullRequest, Run},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use super::{
    keys::move_index,
    service::{Request, Snapshot},
    state::{Focus, Notice, Panel, Screen, State},
};
use crate::{
    log_cache::EntityKind,
    pull_requests::mergeability::{Assessment, CheckView, assess},
};

/// The same collection bound used by the other Explore panes.
pub const REVIEW_LIMIT: usize = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewPage {
    Queues,
    Entries(MergeQueueId),
    PullRequests,
    Checks(PullRequestId),
}

impl ReviewPage {
    pub fn cache_key(self, repo: &RepoRef) -> (EntityKind, String) {
        match self {
            Self::Queues => (EntityKind::MergeQueues, repo.to_string()),
            Self::Entries(queue) => (EntityKind::QueueEntries, format!("{repo}/{queue}")),
            Self::PullRequests => (EntityKind::OpenPullRequests, repo.to_string()),
            Self::Checks(pr) => (EntityKind::MergeChecks, format!("{repo}/{pr}")),
        }
    }

    pub fn scope(self) -> &'static str {
        match self {
            Self::Queues => "read:repository:bitbucket (API token) or repository (OAuth)",
            Self::Entries(_) | Self::PullRequests | Self::Checks(_) => {
                "read:pullrequest:bitbucket (API token) or pullrequest (OAuth)"
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrSummary {
    pub number: u64,
    pub title: String,
    pub source: String,
}

impl From<PullRequest> for PrSummary {
    fn from(pr: PullRequest) -> Self {
        Self {
            number: pr.id,
            title: pr.title,
            source: pr.source.branch.name,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub rank: Option<u64>,
    pub status: Option<String>,
    pub pr_number: Option<u64>,
    pub pr_title: Option<String>,
    pub pipeline: Option<EntryPipeline>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntryPipeline {
    pub uuid: Option<String>,
    pub number: Option<u64>,
    pub status: Option<String>,
}

impl From<Map<String, Value>> for EntryPipeline {
    fn from(pipeline: Map<String, Value>) -> Self {
        let status = pipeline.get("state").and_then(|state| {
            state
                .pointer("/result/name")
                .and_then(Value::as_str)
                .or_else(|| state.get("name")?.as_str())
        });
        Self {
            uuid: pipeline
                .get("uuid")
                .and_then(Value::as_str)
                .map(str::to_owned),
            number: pipeline.get("build_number").and_then(Value::as_u64),
            status: status.map(str::to_owned),
        }
    }
}

impl From<MergeQueueEntry> for Entry {
    fn from(entry: MergeQueueEntry) -> Self {
        Self {
            rank: entry.rank,
            status: entry.status,
            pr_number: entry.pullrequest.as_ref().and_then(|pr| pr.id),
            pr_title: entry.pullrequest.and_then(|pr| pr.title),
            pipeline: entry.pipeline.map(EntryPipeline::from),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueRunId {
    Uuid(Uuid),
    Build(NonZeroU64),
}

#[derive(Debug)]
pub struct ResolvedRun {
    pub run: Run,
    pub cached: bool,
    pub warning: Option<String>,
}

impl Entry {
    pub fn run_id(&self) -> Result<QueueRunId> {
        let pipeline = self
            .pipeline
            .as_ref()
            .context("No pipeline assigned to this entry")?;
        if let Some(uuid) = &pipeline.uuid {
            return Ok(QueueRunId::Uuid(
                uuid.parse().context("Invalid queue pipeline UUID")?,
            ));
        }
        if let Some(number) = pipeline.number.and_then(NonZeroU64::new) {
            return Ok(QueueRunId::Build(number));
        }
        bail!("Pipeline identifier unavailable for this entry")
    }
}

impl fmt::Display for QueueRunId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Uuid(uuid) => uuid.braced().fmt(f),
            Self::Build(number) => number.fmt(f),
        }
    }
}

#[derive(Debug)]
pub enum ReviewData {
    Queues(Snapshot<MergeQueue>),
    Entries(Snapshot<Entry>),
    PullRequests(Snapshot<PrSummary>),
    Checks(Snapshot<CheckView>),
}

#[derive(Debug, Default)]
pub struct Reviews {
    /// Pipelines occupy this pane when no review page is open.
    pub page: Option<ReviewPage>,
    pub queues: Panel<MergeQueue>,
    pub entries: Panel<Entry>,
    pub prs: Panel<PrSummary>,
    pub checks: Panel<String>,
    pub error: Option<String>,
    pub scroll: usize,
}

impl Reviews {
    pub fn selected_entry(&self) -> Option<&Entry> {
        self.entries.items.get(self.entries.selected)
    }

    pub fn selected_pr(&self) -> Option<&PrSummary> {
        self.prs.items.get(self.prs.selected)
    }

    pub fn move_selection(&mut self, page: ReviewPage, up: bool, amount: usize) {
        let (selected, length) = match page {
            ReviewPage::Queues => (&mut self.queues.selected, self.queues.items.len()),
            ReviewPage::Entries(_) => (&mut self.entries.selected, self.entries.items.len()),
            ReviewPage::PullRequests => (&mut self.prs.selected, self.prs.items.len()),
            // The renderer clamps the offset to the wrapped height of the detail.
            ReviewPage::Checks(_) => (&mut self.scroll, usize::MAX),
        };
        *selected = move_index(*selected, up, amount, length);
    }

    pub fn accept(&mut self, data: ReviewData) {
        self.error = match data {
            ReviewData::Queues(snapshot) => {
                replace(&mut self.queues, snapshot, |queue| Some(queue.uuid))
            }
            ReviewData::Entries(mut snapshot) => {
                // Unranked members follow assigned positions in their native order.
                snapshot
                    .page
                    .values
                    .sort_by_key(|entry| (entry.rank.is_none(), entry.rank));
                replace(&mut self.entries, snapshot, |entry| entry.pr_number)
            }
            ReviewData::PullRequests(snapshot) => {
                replace(&mut self.prs, snapshot, |pr| Some(pr.number))
            }
            ReviewData::Checks(snapshot) => {
                self.checks = Panel {
                    items: check_lines(&snapshot.page.values),
                    updated: snapshot.page.updated_at,
                    cached: snapshot.cached,
                    ..Panel::default()
                };
                snapshot.warning
            }
        };
    }
}

fn check_lines(checks: &[CheckView]) -> Vec<String> {
    let summary = match assess(checks) {
        Assessment::Queued => "Already queued",
        Assessment::Blocked => "Merge blockers",
        Assessment::Undetermined if checks.is_empty() => {
            "No checks returned · Mergeability undetermined"
        }
        Assessment::Undetermined => "Mergeability undetermined",
        Assessment::NoBlocker => "No reported merge blockers",
    };
    let mut lines = vec![summary.to_owned()];
    for check in checks {
        if check.blocking || check.assessment() != Assessment::NoBlocker {
            let row = check
                .human_row()
                .unwrap_or_else(|error| format!("{} · {error}", check.label()));
            lines.push(row.replace('\t', " · "));
        }
    }
    lines
}

// These are complete, bounded snapshots. Keep anonymous members as distinct rows.
fn replace<T, K: PartialEq>(
    panel: &mut Panel<T>,
    snapshot: Snapshot<T>,
    key: impl Fn(&T) -> Option<K>,
) -> Option<String> {
    let selected = panel.items.get(panel.selected).and_then(&key);
    panel.items = snapshot.page.values;
    panel.selected = selected
        .and_then(|id| {
            panel
                .items
                .iter()
                .position(|item| key(item).as_ref() == Some(&id))
        })
        .unwrap_or(panel.selected)
        .min(panel.items.len().saturating_sub(1));
    panel.cached = snapshot.cached;
    panel.updated = snapshot.page.updated_at;
    snapshot.warning
}

impl State {
    pub fn cycle_review(&mut self) -> Vec<Request> {
        let mut requests = self.focus_number(2);
        self.reviews.page = match self.reviews.page {
            None => Some(ReviewPage::Queues),
            Some(ReviewPage::Queues | ReviewPage::Entries(_)) => Some(ReviewPage::PullRequests),
            Some(ReviewPage::PullRequests | ReviewPage::Checks(_)) => None,
        };
        self.notice = Notice::None;
        self.reviews.error = None;
        if let Some(page) = self.reviews.page {
            requests.extend(self.load_review(page));
        } else if let Some(repository) = &self.repository {
            self.runs_loading = true;
            requests.push(Request::page(super::service::Resource::Runs(
                repository.clone(),
            )));
        }
        requests
    }

    pub fn load_review(&mut self, page: ReviewPage) -> Vec<Request> {
        self.reviews.error = None;
        match self.review_repo() {
            Ok(repository) => vec![Request::Review { repository, page }],
            Err(error) => {
                self.reviews.error = Some(error.to_string());
                Vec::new()
            }
        }
    }

    fn review_repo(&self) -> Result<RepoRef> {
        let name = self.repository.as_deref().context("Select a repository")?;
        self.repository_ref(name)
    }

    pub(super) fn repository_ref(&self, name: &str) -> Result<RepoRef> {
        let repo = RepoRef::from_full_name(name)?;
        // A workspace selected by UUID still returns slug-qualified repository names.
        let workspace_matches = repo
            .workspace()
            .as_str()
            .eq_ignore_ascii_case(&self.workspace)
            || self.workspace.parse::<Uuid>().is_ok();
        anyhow::ensure!(workspace_matches, "Invalid repository in this workspace");
        Ok(repo)
    }

    pub fn open_review(&mut self, page: ReviewPage) -> Vec<Request> {
        self.notice = Notice::None;
        let next = match page {
            ReviewPage::Queues => {
                let Some(queue) = self.reviews.queues.items.get(self.reviews.queues.selected)
                else {
                    return Vec::new();
                };
                self.reviews.entries = Panel::default();
                ReviewPage::Entries(queue.uuid)
            }
            ReviewPage::PullRequests => {
                let Some(pr) = self.reviews.selected_pr() else {
                    return Vec::new();
                };
                let Ok(id) = pr.number.to_string().parse() else {
                    self.notice = Notice::error("Invalid pull request number");
                    return Vec::new();
                };
                self.reviews.checks = Panel::default();
                self.reviews.scroll = 0;
                ReviewPage::Checks(id)
            }
            ReviewPage::Entries(queue) => {
                let Some(entry) = self.reviews.selected_entry() else {
                    return Vec::new();
                };
                return match entry.run_id().and_then(|id| Ok((self.review_repo()?, id))) {
                    Ok((repository, id)) => vec![Request::QueueRun {
                        repository,
                        queue,
                        id,
                    }],
                    Err(error) => {
                        self.notice = Notice::error(error.to_string());
                        Vec::new()
                    }
                };
            }
            ReviewPage::Checks(_) => return Vec::new(),
        };
        self.reviews.page = Some(next);
        self.load_review(next)
    }

    pub fn review_is_current(&self, request: &Request) -> bool {
        let (repository, page) = match request {
            Request::Review { repository, page } => (repository, *page),
            Request::QueueRun {
                repository,
                queue,
                id,
            } if self.focused(Focus::Runs)
                && self
                    .reviews
                    .selected_entry()
                    .and_then(|entry| entry.run_id().ok())
                    == Some(*id) =>
            {
                (repository, ReviewPage::Entries(*queue))
            }
            _ => return false,
        };
        self.screen() == Screen::Explore
            && self.reviews.page == Some(page)
            && self.repository.as_deref() == Some(&repository.to_string())
    }
}
