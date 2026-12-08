use crate::{
    app::App,
    args::{PrTarget, WatchArgs},
    output::{Kind, Outcome, escape_cell},
};
use anyhow::Result;
use bb_api::{
    Client, PullRequestId, RepoRef,
    mergeability::{CheckDetails, Evaluation, MergeQueue, MergeabilityCheck},
};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;
use std::{collections::BTreeMap, time::Duration};

/// The selectable fields shared by consumers of mergeability checks.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CheckView {
    #[serde(rename = "type")]
    pub(crate) check_type: String,
    pub(crate) status: String,
    pub(crate) required: bool,
    pub(crate) blocking: bool,
    pub(crate) kind: Option<String>,
    pub(crate) name: Option<String>,
    pub(crate) reason: Option<String>,
    pub(crate) requirement: Option<BTreeMap<String, Value>>,
    pub(crate) observed: Option<BTreeMap<String, Value>>,
    pub(crate) message: Option<String>,
    pub(crate) url: Option<String>,
    /// Reported by a queue check or inferred from Bitbucket's blocking OPEN state check.
    pub(crate) is_queued: Option<bool>,
    pub(crate) merge_queue: Option<MergeQueue>,
}

impl From<MergeabilityCheck> for CheckView {
    fn from(check: MergeabilityCheck) -> Self {
        let mut view = Self {
            check_type: check.check_type,
            status: check.status,
            required: check.required,
            blocking: check.blocking,
            kind: None,
            name: None,
            reason: None,
            requirement: None,
            observed: None,
            message: None,
            url: None,
            is_queued: None,
            merge_queue: None,
        };
        match check.details {
            // A queued PR may return just this state check, with no queue object.
            CheckDetails::State { state } if check.blocking && state.as_deref() == Some("OPEN") => {
                view.is_queued = Some(true);
            }
            CheckDetails::Git { reason, links } => {
                view.reason = reason;
                view.url = links.and_then(|links| links.details).map(|link| link.href);
            }
            CheckDetails::Standard {
                check,
                requirement,
                observed,
            } => {
                view.kind = check.and_then(|definition| definition.kind);
                view.requirement = requirement;
                view.observed = observed;
            }
            CheckDetails::Custom { check, message } => {
                view.name = check.and_then(|definition| definition.name);
                view.message = message;
            }
            CheckDetails::Queue {
                queued,
                merge_queue,
            } => {
                view.is_queued = queued;
                view.merge_queue = merge_queue;
            }
            _ => {}
        }
        view
    }
}

// Ordered by priority across checks. A queue entry represents a merge already in progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Assessment {
    NoBlocker,
    Undetermined,
    Blocked,
    Queued,
}

pub(crate) fn assess(checks: &[CheckView]) -> Assessment {
    checks
        .iter()
        .map(CheckView::assessment)
        .max()
        .unwrap_or(Assessment::Undetermined)
}

impl CheckView {
    pub(crate) fn assessment(&self) -> Assessment {
        if self.is_queued == Some(true) {
            return Assessment::Queued;
        }
        match self.status.as_str() {
            "PASSED" | "FAILED" | "SKIPPED" if self.blocking => Assessment::Blocked,
            "PASSED" | "FAILED" | "SKIPPED" => Assessment::NoBlocker,
            _ if self.blocking || self.required => Assessment::Undetermined,
            _ => Assessment::NoBlocker,
        }
    }

    pub(crate) fn label(&self) -> &str {
        self.kind
            .as_deref()
            .or(self.name.as_deref())
            .unwrap_or(&self.check_type)
    }

    fn human_row(&self) -> Result<String> {
        let impact = if self.is_queued == Some(true) {
            "already queued"
        } else if self.blocking {
            "blocking"
        } else if self.status == "FAILED" {
            "advisory"
        } else if self.required {
            "required"
        } else {
            "optional"
        };
        let mut details = vec![self.label().to_owned()];
        if let Some(requirement) = &self.requirement {
            details.push(format!(
                "requirement {}",
                serde_json::to_string(requirement)?
            ));
        }
        if let Some(observed) = &self.observed {
            details.push(format!("observed {}", serde_json::to_string(observed)?));
        }
        if let Some(queue) = &self.merge_queue {
            details.push(format!("{} ({})", queue.name, queue.state));
        }
        details.extend(
            [&self.reason, &self.message, &self.url]
                .into_iter()
                .filter_map(Option::as_ref)
                .cloned(),
        );
        Ok(format!(
            "{}\t{impact}\t{}",
            escape_cell(&self.status),
            escape_cell(&details.join("  "))
        ))
    }
}

pub(crate) async fn fetch(
    client: &Client,
    repo: &RepoRef,
    id: PullRequestId,
    evaluation: Evaluation,
) -> Result<Vec<CheckView>, bb_api::Error> {
    Ok(client
        .mergeability_checks(repo, id, evaluation)
        .await?
        .into_iter()
        .map(CheckView::from)
        .collect())
}

pub(super) async fn run(
    app: &App<'_>,
    pr: &PrTarget,
    watch: &WatchArgs,
    skip_expensive: bool,
) -> Result<Outcome> {
    let evaluation = if skip_expensive {
        Evaluation::SkipExpensive
    } else {
        Evaluation::All
    };
    let mut latest = Vec::new();
    let mut assessment = Assessment::Undetermined;
    let poll = async {
        let (repo, id) = super::target(app, pr).await?;
        let client = app.client().await?;
        loop {
            latest = fetch(client, &repo, id, evaluation).await?;
            assessment = assess(&latest);
            if !watch.watch
                || assessment == Assessment::NoBlocker
                || watch.fail_fast && assessment == Assessment::Blocked
            {
                break;
            }
            tokio::time::sleep(Duration::from_secs(watch.interval)).await;
        }
        Ok::<_, anyhow::Error>(())
    };
    if watch.watch && watch.timeout != 0 {
        // The deadline covers target resolution, requests, and sleeps. Keep the last complete read.
        if let Ok(result) = tokio::time::timeout(Duration::from_secs(watch.timeout), poll).await {
            result?;
        }
    } else {
        poll.await?;
    }
    // Threshold and observation keys belong to the check kind and retain their native spelling.
    let mut outcome = Outcome::new(Kind::MergeabilityCheck, serde_json::to_value(&latest)?);
    outcome.code = match assessment {
        Assessment::NoBlocker => 0,
        Assessment::Blocked => 1,
        Assessment::Undetermined | Assessment::Queued => 8,
    };
    if app.cli.json.is_none() {
        let mut rows = Vec::new();
        if skip_expensive {
            rows.push(
                "Partial evaluation. Git conflicts and maximum commits behind were excluded."
                    .into(),
            );
        }
        if latest.is_empty() {
            rows.push("No mergeability checks available. Mergeability is undetermined.".into());
        }
        for check in &latest {
            rows.push(check.human_row()?);
        }
        outcome.text = Some(rows.join("\n"));
    }
    Ok(outcome)
}

pub(super) async fn explain_refusal(
    app: &App<'_>,
    repo: &RepoRef,
    id: PullRequestId,
    error: anyhow::Error,
    refusal_statuses: &[u16],
) -> anyhow::Error {
    if !error
        .downcast_ref::<bb_api::Error>()
        .and_then(bb_api::Error::status)
        .is_some_and(|status| refusal_statuses.contains(&status))
    {
        return error;
    }
    let Ok(client) = app.client().await else {
        return error;
    };
    // A best-effort read on a separately rate-limited endpoint must not hold up the merge error.
    let Ok(Ok(checks)) = tokio::time::timeout(
        Duration::from_secs(5),
        fetch(client, repo, id, Evaluation::All),
    )
    .await
    else {
        return error;
    };
    let blockers: Vec<_> = checks
        .iter()
        .filter(|check| check.blocking || check.is_queued == Some(true))
        .map(|check| {
            if check.is_queued == Some(true) {
                "already queued".to_owned()
            } else {
                escape_cell(check.reason.as_deref().unwrap_or_else(|| check.label()))
            }
        })
        .collect();
    if blockers.is_empty() {
        error
    } else {
        error.context(format!("current merge blockers: {}", blockers.join(", ")))
    }
}
