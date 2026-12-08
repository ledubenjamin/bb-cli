use crate::app::Failure;
use crate::output::{self, Outcome};
use anyhow::{Result, bail, ensure};
use bb_api::models::{MergeQueueEntry, PullRequestSnapshot, PullRequestState};
use bb_api::{Client, MergeSubmission, MergeTask, MergeTaskStatus, PullRequestId, RepoRef};
use std::time::Duration;

const POLL_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Default)]
struct LastObservation {
    entry: Option<Box<MergeQueueEntry>>,
    pr: Option<PullRequestSnapshot>,
}

pub(super) async fn finish(
    client: &Client,
    repo: &RepoRef,
    id: PullRequestId,
    submission: MergeSubmission,
    no_wait: bool,
    timeout: u64,
) -> Result<Outcome> {
    let accepted = matches!(submission, MergeSubmission::Accepted(_)) && no_wait;
    let mut last = LastObservation::default();
    let mut task_read_failed = false;
    let observe = async {
        match &submission {
            MergeSubmission::Accepted(_) if no_wait => {
                // Acceptance is already known. One PR read can confirm queue
                // membership without sleeping or waiting for the remote task.
                let pr = client.pull_request_snapshot(repo, id).await.ok();
                return output::merge_result(id, pr.as_ref(), None, 0);
            }
            MergeSubmission::Accepted(Some(task)) => {
                if let Err(error) = poll_task(client, id, task, &mut last).await {
                    task_read_failed = true;
                    return Err(error);
                }
            }
            MergeSubmission::Accepted(None) => {
                return poll_pr(client, repo, id, &mut last.pr).await;
            }
            MergeSubmission::Synchronous => {}
        }
        verified(id, &client.pull_request_snapshot(repo, id).await?)
    };
    let result = if timeout == 0 {
        Some(observe.await)
    } else {
        tokio::time::timeout(Duration::from_secs(timeout), observe)
            .await
            .ok()
    };
    if let Some(result) = result {
        return match result {
            // A failed task read can report a refused merge. A denied read, a final
            // PR lookup or a timeout must retain its own error and needs no checks.
            Err(error) if task_read_failed => {
                Err(
                    super::mergeability::explain_refusal(client, repo, id, error, &[400, 409])
                        .await,
                )
            }
            result => result,
        };
    }
    if accepted {
        return output::merge_result(id, None, None, 0);
    }
    if last.entry.is_some() || last.pr.as_ref().and_then(|pr| pr.queued) == Some(true) {
        return output::merge_result(id, last.pr.as_ref(), last.entry.as_deref(), 8);
    }
    Err(Failure {
        code: "pending",
        message: format!("merge may still be running; inspect bb pr view {id} before retrying"),
        exit: 8,
    }
    .into())
}

async fn poll_pr(
    client: &Client,
    repo: &RepoRef,
    id: PullRequestId,
    last: &mut Option<PullRequestSnapshot>,
) -> Result<Outcome> {
    let mut seen_in_queue = false;
    loop {
        let pr = client.pull_request_snapshot(repo, id).await?;
        let left_queue = seen_in_queue && pr.queued == Some(false);
        // Queue membership can clear before Bitbucket publishes MERGED. A
        // reason or a second OPEN, unqueued observation confirms the departure.
        let confirmed = pr.reason.as_deref().is_some_and(|s| !s.trim().is_empty())
            || last.as_ref().and_then(|last| last.queued) == Some(false);
        if !matches!(pr.state, Some(PullRequestState::Open)) || (left_queue && confirmed) {
            return verified(id, &pr);
        }
        seen_in_queue |= pr.queued == Some(true);
        *last = Some(pr);
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

async fn poll_task(
    client: &Client,
    id: PullRequestId,
    task: &MergeTask,
    last: &mut LastObservation,
) -> Result<()> {
    loop {
        match client.merge_task_status(task).await? {
            MergeTaskStatus::Success => {
                last.entry = None;
                return Ok(());
            }
            MergeTaskStatus::Pending(entry) => {
                if let Some(number) = entry
                    .as_ref()
                    .and_then(|entry| entry.pullrequest.as_ref())
                    .and_then(|pr| pr.id)
                {
                    ensure!(
                        number == id.get(),
                        "merge task returned a different pull request"
                    );
                }
                last.entry = entry;
                tokio::time::sleep(POLL_INTERVAL).await;
            }
        }
    }
}

fn verified(id: PullRequestId, pr: &PullRequestSnapshot) -> Result<Outcome> {
    if !matches!(pr.state, Some(PullRequestState::Merged)) {
        if let Some(reason) = pr
            .reason
            .as_deref()
            .filter(|reason| !reason.trim().is_empty())
        {
            bail!("PR is not MERGED: {reason}");
        }
        bail!("PR is not MERGED; inspect its state before retrying");
    }
    output::merge_result(id, Some(pr), None, 0)
}
