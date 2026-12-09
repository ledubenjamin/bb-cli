use anyhow::{Context, Result, ensure};
use bb_api::{
    Client, RepoRef,
    mergeability::Evaluation,
    models::{PullRequestState, Run},
};
use serde::{Serialize, de::DeserializeOwned};
use tokio::sync::mpsc;

use super::{Progress, Response, Snapshot};
use crate::{
    log_cache::{Cache, CachedPage, EntityKind, now},
    pull_requests::mergeability,
    tui::review::{
        Entry, PrSummary, QueueRunId, REVIEW_LIMIT, ResolvedRun, ReviewData, ReviewPage,
    },
};

pub(super) async fn read(
    cache: &Cache,
    client: Option<&Client>,
    repository: &RepoRef,
    page: ReviewPage,
    epoch: u64,
    ticket: u64,
    progress: &mpsc::Sender<Progress>,
) -> Result<Response> {
    let source = Source {
        cache,
        client,
        repository,
        page,
        epoch,
        ticket,
        progress,
    };
    match page {
        ReviewPage::Queues => {
            source
                .snapshot(ReviewData::Queues, async |client| {
                    client.merge_queues(repository, None, REVIEW_LIMIT).await
                })
                .await
        }
        ReviewPage::Entries(queue) => {
            source
                .snapshot(ReviewData::Entries, async |client| {
                    Ok(client
                        .merge_queue_entries(repository, queue, REVIEW_LIMIT)
                        .await?
                        .into_iter()
                        .map(Entry::from)
                        .collect())
                })
                .await
        }
        ReviewPage::PullRequests => {
            source
                .snapshot(ReviewData::PullRequests, async |client| {
                    Ok(client
                        .pull_requests(repository, r#"state = "OPEN""#, REVIEW_LIMIT)
                        .await?
                        .into_iter()
                        .filter(|pr| matches!(pr.state, PullRequestState::Open))
                        .map(PrSummary::from)
                        .collect())
                })
                .await
        }
        ReviewPage::Checks(pr) => {
            source
                .snapshot(ReviewData::Checks, async |client| {
                    mergeability::fetch(client, repository, pr, Evaluation::All).await
                })
                .await
        }
    }
}

struct Source<'a> {
    cache: &'a Cache,
    client: Option<&'a Client>,
    repository: &'a RepoRef,
    page: ReviewPage,
    epoch: u64,
    ticket: u64,
    progress: &'a mpsc::Sender<Progress>,
}

impl Source<'_> {
    async fn snapshot<T: Clone + DeserializeOwned + Serialize + Send + 'static>(
        &self,
        wrap: fn(Snapshot<T>) -> ReviewData,
        fetch: impl AsyncFnOnce(&Client) -> Result<Vec<T>, bb_api::Error>,
    ) -> Result<Response> {
        let (kind, key) = self.page.cache_key(self.repository);
        let cached = self.cache.load(kind, key.clone()).await?;
        let response = |page, cached, warning| {
            Response::Review(wrap(Snapshot {
                page,
                cached,
                warning,
            }))
        };
        let Some(client) = self.client else {
            return Ok(response(
                cached.unwrap_or(CachedPage {
                    values: Vec::new(),
                    next: None,
                    updated_at: 0,
                }),
                true,
                None,
            ));
        };
        if let Some(cached) = &cached {
            self.progress
                .send(Progress {
                    epoch: self.epoch,
                    ticket: self.ticket,
                    response: response(cached.clone(), true, None),
                })
                .await
                .context("terminal closed")?;
        }
        let values = match fetch(client).await {
            Ok(values) => values,
            Err(error) => {
                let error = if error.is_forbidden() {
                    anyhow::Error::new(error).context(format!(
                        "Access denied · {} required, with access to this repository",
                        self.page.scope()
                    ))
                } else {
                    error.into()
                };
                if let Some(cached) = cached {
                    return Ok(response(
                        cached,
                        true,
                        Some(format!("Using cached data · {error:#}")),
                    ));
                }
                return Err(error);
            }
        };
        let warning = self
            .cache
            .save(kind, key, &values, None)
            .await
            .err()
            .map(|error| format!("Could not update cache · {error:#}"));
        Ok(response(
            CachedPage {
                values,
                next: None,
                updated_at: now(),
            },
            false,
            warning,
        ))
    }
}

/// Resolve a partial pipeline reference before handing a real run to the inspector.
pub(super) async fn queue_run(
    cache: &Cache,
    client: Option<&Client>,
    repo: &RepoRef,
    id: QueueRunId,
) -> Result<ResolvedRun> {
    let key = match id {
        QueueRunId::Uuid(_) => format!("{repo}:{id}"),
        QueueRunId::Build(_) => format!("{repo}:#{id}"),
    };
    let matches = |run: &Run| {
        let Ok(uuid) = run.uuid.parse::<uuid::Uuid>() else {
            return false;
        };
        match id {
            QueueRunId::Uuid(expected) => uuid == expected,
            QueueRunId::Build(number) => run.build_number == number.get(),
        }
    };
    let mut snapshots = vec![(EntityKind::Runs, key.clone())];
    if let QueueRunId::Uuid(uuid) = id {
        // Inspector snapshots use the server's original spelling, which may be unbraced.
        snapshots.push((EntityKind::Runs, format!("{repo}:{uuid}")));
    }
    snapshots.extend([
        (EntityKind::Runs, repo.to_string()),
        (EntityKind::Children, repo.to_string()),
    ]);
    let mut cached_build = None;
    for (kind, cache_key) in snapshots {
        let exact_key = cache_key == key;
        if let Some(page) = cache.load::<Run>(kind, cache_key).await?
            && let Some(run) = page.values.into_iter().find(&matches)
        {
            if exact_key || client.is_none() || matches!(id, QueueRunId::Uuid(_)) {
                return Ok(ResolvedRun {
                    run,
                    cached: true,
                    warning: None,
                });
            }
            // Persist a fresh number lookup so it survives replacement of the runs list.
            cached_build = Some(run);
            break;
        }
    }
    let client = client.context("Pipeline has not been cached for this repository")?;
    let run = match crate::pipelines::resolve_run(client, repo, &id.to_string()).await {
        Ok(run) => run,
        Err(error) => {
            return match cached_build {
                Some(run) => Ok(ResolvedRun {
                    run,
                    cached: true,
                    warning: Some(format!("Using cached pipeline · {error:#}")),
                }),
                None => Err(error),
            };
        }
    };
    ensure!(
        matches(&run),
        "Returned pipeline does not match this queue entry"
    );
    let warning = async {
        let by_uuid = format!("{repo}:{}", run.uuid);
        let values = std::slice::from_ref(&run);
        if key != by_uuid {
            cache.save(EntityKind::Runs, by_uuid, values, None).await?;
        }
        cache.save(EntityKind::Runs, key, values, None).await
    }
    .await
    .err()
    .map(|error| format!("Could not cache pipeline · {error:#}"));
    Ok(ResolvedRun {
        run,
        cached: false,
        warning,
    })
}
