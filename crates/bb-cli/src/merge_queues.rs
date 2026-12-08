use anyhow::{Result, bail, ensure};
use bb_api::{
    BranchName, Client, Method, PullRequestId, RepoRef,
    merge_queues::{MergeQueue, MergeQueueEntry, MergeQueueId},
    models::RunState,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    app::App,
    args::QueueCommand,
    output::{Action, Kind, Outcome},
    pull_requests,
};

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QueueEntryView {
    rank: Option<u64>,
    status: Option<String>,
    queued_at: Option<String>,
    last_activity_at: Option<String>,
    pull_request: Option<PullRequestSummary>,
    run: Option<RunSummary>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct PullRequestSummary {
    number: Option<u64>,
    title: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
struct RunSummary {
    uuid: Option<String>,
    #[serde(rename(deserialize = "build_number"))]
    #[schemars(rename = "number")]
    number: Option<u64>,
    state: Option<RunState>,
}

impl TryFrom<MergeQueueEntry> for QueueEntryView {
    type Error = serde_json::Error;

    fn try_from(entry: MergeQueueEntry) -> Result<Self, Self::Error> {
        Ok(Self {
            rank: entry.rank,
            status: entry.status,
            queued_at: entry.queued_on,
            last_activity_at: entry.last_activity_on,
            pull_request: entry.pullrequest.map(|pr| PullRequestSummary {
                number: pr.id,
                title: pr.title,
            }),
            run: entry
                .pipeline
                .map(|run| serde_json::from_value(Value::Object(run)))
                .transpose()?,
        })
    }
}

pub(crate) async fn execute(app: &App<'_>, command: &QueueCommand) -> Result<Outcome> {
    match command {
        QueueCommand::List { branch, list } => {
            let queues = app
                .client()
                .await?
                .merge_queues(app.repo().await?, branch.as_ref(), list.limit as usize)
                .await?;
            Outcome::resource(Kind::MergeQueue, queues)
        }
        QueueCommand::Add { pr, options } => {
            let (repo, id) = pull_requests::resolve_target(app, Some(pr)).await?;
            let queue = destination_queue(app.client().await?, &repo, id).await?;
            if queue.state != "ACTIVE" {
                bail!(
                    "merge queue {:?} ({}) has state {:?}; an ACTIVE queue is required",
                    queue.name,
                    queue.uuid,
                    queue.state
                );
            }
            pull_requests::submit_merge(
                app,
                &repo,
                id,
                pull_requests::MergeAction::Enqueue(options),
            )
            .await
        }
        QueueCommand::View {
            queue,
            branch,
            list,
        } => {
            let client = app.client().await?;
            let repo = app.repo().await?;
            let id = match (branch, queue.as_deref().and_then(|s| s.parse().ok())) {
                (None, Some(id)) => id,
                _ => {
                    matching_queue(client, repo, branch.as_ref(), queue.as_deref())
                        .await?
                        .uuid
                }
            };
            let entries = client
                .merge_queue_entries(repo, id, list.limit as usize)
                .await?;
            let rows: Vec<_> = entries
                .into_iter()
                .map(QueueEntryView::try_from)
                .collect::<Result<_, _>>()?;
            Outcome::resource(Kind::QueueEntry, rows)
        }
        QueueCommand::Remove { pr, queue } => {
            let (repo, id) = pull_requests::resolve_target(app, Some(pr)).await?;
            let queue = match queue {
                Some(id) => *id,
                None => {
                    destination_queue(app.client().await?, &repo, id)
                        .await?
                        .uuid
                }
            };
            let path = queue.entry_path(&repo, id);
            if app.cli.dry_run {
                return App::plan("queue remove", Method::Delete, &path, None);
            }
            app.confirm(&format!(
                "Remove PR #{id} from merge queue {queue} in {repo}?"
            ))
            .await?;
            app.client()
                .await?
                .remove_from_merge_queue(&repo, queue, id)
                .await?;
            Outcome::resource(
                Kind::Action,
                Action {
                    operation: "queue remove".into(),
                    status: "requested".into(),
                    dry_run: false,
                    actions: vec![json!({"method": "DELETE", "path": path})],
                },
            )
        }
    }
}

async fn destination_queue(
    client: &Client,
    repo: &RepoRef,
    id: PullRequestId,
) -> Result<MergeQueue> {
    let pr = client.pull_request(repo, id).await?;
    ensure!(
        pr.id == id.get(),
        "Bitbucket returned a different pull request while resolving the destination queue"
    );
    let branch = pr.destination.branch.name.parse()?;
    matching_queue(client, repo, Some(&branch), None).await
}

async fn matching_queue(
    client: &Client,
    repo: &RepoRef,
    branch: Option<&BranchName>,
    selector: Option<&str>,
) -> Result<MergeQueue> {
    let mut matches = client.merge_queues(repo, branch, usize::MAX).await?;
    if let Some(selector) = selector {
        if let Ok(id) = selector.parse::<MergeQueueId>() {
            matches.retain(|queue| queue.uuid == id);
        } else {
            matches.retain(|queue| queue.name == selector);
        }
    }
    let mut scope = branch.map_or_else(
        || repo.to_string(),
        |branch| format!("{repo} on branch '{branch}'"),
    );
    if let Some(selector) = selector {
        use std::fmt::Write;
        write!(scope, " matching {selector:?}")?;
    }
    if matches.len() > 1 {
        let names = matches
            .iter()
            .map(|q| format!("{:?} ({})", q.name, q.uuid))
            .collect::<Vec<_>>();
        bail!("multiple merge queues for {scope}: {}", names.join(", "));
    }
    matches
        .pop()
        .ok_or_else(|| anyhow::anyhow!("no matching merge queue for {scope}"))
}
