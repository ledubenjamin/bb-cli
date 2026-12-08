//! Bitbucket Cloud merge queues and their current members.

use std::{fmt, str::FromStr};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{BranchName, Client, Error, Method, PullRequestId, RepoRef, models::RunState};

/// A validated merge queue UUID. Both braced and plain UUIDs are accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "String", into = "String")]
pub struct MergeQueueId(uuid::Uuid);

impl FromStr for MergeQueueId {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        uuid::Uuid::parse_str(value)
            .map(Self)
            .map_err(|_invalid_uuid| Error::invalid("merge queue ID must be a UUID"))
    }
}

impl TryFrom<String> for MergeQueueId {
    type Error = Error;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl fmt::Display for MergeQueueId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl From<MergeQueueId> for String {
    fn from(id: MergeQueueId) -> Self {
        id.to_string()
    }
}

impl MergeQueueId {
    /// Returns the API-relative path of a queued pull request, including one pending removal.
    #[must_use]
    pub fn entry_path(self, repo: &RepoRef, pr: PullRequestId) -> String {
        format!("{}/merge-queues/{self}/queue/{pr}", repo.path())
    }
}

/// Configuration of a destination branch's merge queue.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MergeQueue {
    /// Repository queue identifier.
    pub uuid: MergeQueueId,
    /// Configured queue name.
    pub name: String,
    /// Native state. Only `ACTIVE` accepts new pull requests.
    pub state: String,
}

/// Pull request information embedded in a queue entry.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct QueuePullRequest {
    /// Repository-local PR number when supplied.
    pub id: Option<u64>,
    /// Pull request title when supplied.
    pub title: Option<String>,
}

/// Pipeline information embedded in a queue entry.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct QueuePipeline {
    /// Pipeline UUID used to open the full run.
    pub uuid: Option<String>,
    /// Repository-local build number when supplied.
    pub build_number: Option<u64>,
    /// State of the validation pipeline when supplied.
    pub state: Option<RunState>,
}

/// A current queue member. The service may return partial embedded resources.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MergeQueueEntry {
    /// One-based position when assigned.
    pub rank: Option<u64>,
    /// Native queue status when available.
    pub status: Option<String>,
    /// Timestamp at which this pull request entered the queue.
    pub queued_on: Option<String>,
    /// Most recent activity timestamp.
    pub last_activity_on: Option<String>,
    /// The associated pull request.
    pub pullrequest: Option<QueuePullRequest>,
    /// The validation pipeline, if assigned.
    pub pipeline: Option<QueuePipeline>,
}

impl Client {
    /// Lists configured merge queues, optionally filtered by destination branch.
    ///
    /// # Errors
    /// Returns transport, permission, pagination or response decoding errors.
    pub async fn merge_queues(
        &self,
        repo: &RepoRef,
        branch: Option<&BranchName>,
        limit: usize,
    ) -> Result<Vec<MergeQueue>, Error> {
        let query = branch
            .map(|branch| ("target_branch".to_owned(), branch.to_string()))
            .into_iter()
            .collect::<Vec<_>>();
        self.list(&format!("{}/merge-queues", repo.path()), &query, limit)
            .await
    }

    /// Gets the configuration of a single queue.
    ///
    /// # Errors
    /// Returns transport, permission, missing resource or decoding errors.
    pub async fn merge_queue(
        &self,
        repo: &RepoRef,
        queue: MergeQueueId,
    ) -> Result<MergeQueue, Error> {
        self.get(&format!("{}/merge-queues/{queue}", repo.path()))
            .await
    }

    /// Lists current members of a merge queue, across pages up to the total limit.
    ///
    /// # Errors
    /// Returns transport, permission, pagination or decoding errors.
    pub async fn merge_queue_entries(
        &self,
        repo: &RepoRef,
        queue: MergeQueueId,
        limit: usize,
    ) -> Result<Vec<MergeQueueEntry>, Error> {
        self.list(
            &format!("{}/merge-queues/{queue}/queue", repo.path()),
            &[],
            limit,
        )
        .await
    }

    /// Fetches one queue member.
    ///
    /// # Errors
    /// A missing entry, including a PR that already left the queue, returns HTTP 404.
    /// Also returns transport, permission or decoding errors.
    pub async fn merge_queue_entry(
        &self,
        repo: &RepoRef,
        queue: MergeQueueId,
        pr: PullRequestId,
    ) -> Result<MergeQueueEntry, Error> {
        self.get(&queue.entry_path(repo, pr)).await
    }

    /// Requests asynchronous removal once. Success acknowledges the request.
    ///
    /// # Errors
    /// Returns transport or API errors. After a transport failure the request may
    /// already have been accepted.
    pub async fn remove_from_merge_queue(
        &self,
        repo: &RepoRef,
        queue: MergeQueueId,
        pr: PullRequestId,
    ) -> Result<(), Error> {
        self.raw(Method::Delete, &queue.entry_path(repo, pr), &[], None, &[])
            .await?;
        Ok(())
    }
}
