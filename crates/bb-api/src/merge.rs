//! Submission and observation of a single pull request merge.

use crate::client::encode_json;
use crate::models::{MergeQueueEntry, PullRequestSnapshot};
use crate::transport::{ResponseMode, Transport};
use crate::{Client, Error, Method, PullRequestId, RepoRef};
use reqwest::{StatusCode, header::LOCATION};
use serde::{Deserialize, Serialize};
use std::fmt;
use url::Url;

/// The result of submitting a merge request once.
#[derive(Debug)]
pub enum MergeSubmission {
    /// Bitbucket returned a synchronous response. The PR can now be verified.
    Synchronous,
    /// Bitbucket accepted the request. A task reference is usually supplied.
    Accepted(Option<MergeTask>),
}

/// An origin-checked merge task reference returned by Bitbucket.
pub struct MergeTask(Url);

impl fmt::Debug for MergeTask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Opaque task links can include a query string.
        f.debug_struct("MergeTask").finish_non_exhaustive()
    }
}

/// Bitbucket's latest observation of the submitted merge.
#[derive(Debug)]
pub enum MergeTaskStatus {
    /// Still running, with a queue entry once queue membership is confirmed.
    Pending(Option<Box<MergeQueueEntry>>),
    /// The task completed. Read the PR to verify its current state.
    Success,
}

impl Client {
    /// Submits a merge once and resolves a 202 Location relative to the request.
    /// Older responses can identify their task with a JSON `task_id` instead.
    ///
    /// ```no_run
    /// use bb_api::{Client, MergeSubmission, MergeTaskStatus};
    /// # async fn example(client: Client) -> Result<(), Box<dyn std::error::Error>> {
    /// let repo = "acme/widgets".parse()?;
    /// let id = "7".parse()?;
    /// let merge = client.merge_pull_request(&repo, id, &serde_json::json!({})).await?;
    /// if let MergeSubmission::Accepted(Some(task)) = merge
    ///     && let MergeTaskStatus::Pending(Some(entry)) = client.merge_task_status(&task).await?
    /// {
    ///     println!("Queue rank: {:?}", entry.rank);
    /// }
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Returns submission errors and rejects malformed or unconfined task links.
    /// An error after submission can leave the remote outcome uncertain.
    pub async fn merge_pull_request(
        &self,
        repo: &RepoRef,
        id: PullRequestId,
        parameters: &impl Serialize,
    ) -> Result<MergeSubmission, Error> {
        let path = format!("{}/pullrequests/{id}/merge", repo.path());
        let response = self
            .inner
            .send(
                Method::Post,
                &path,
                &[],
                encode_json(Some(parameters))?,
                &[],
                ResponseMode::Api,
            )
            .await?;
        if response.status() != StatusCode::ACCEPTED {
            return Ok(MergeSubmission::Synchronous);
        }
        let mut url = response.url().clone();
        let locations = response.headers().get_all(LOCATION);
        let mut locations = locations.iter();
        if let Some(location) = locations.next() {
            if locations.next().is_some() {
                return Err(Error::api("merge accepted with multiple task Locations"));
            }
            let location = location
                .to_str()
                .ok()
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| Error::api("merge accepted with an invalid task Location"))?;
            // Join as an HTTP Location first. A leading slash is origin-relative,
            // unlike a caller-supplied API path passed to resolve_url.
            url = self.resolve_url(url.join(location)?.as_str())?;
        } else {
            #[derive(Deserialize)]
            struct LegacyTask {
                task_id: Option<String>,
            }
            let body = Transport::read_body(response, self.inner.max_body).await?;
            let task = if body.is_empty() {
                None
            } else {
                self.inner
                    .decode_json::<Option<LegacyTask>>(&body)?
                    .and_then(|task| task.task_id)
            };
            let Some(task) = task else {
                return Ok(MergeSubmission::Accepted(None));
            };
            if task.is_empty()
                || matches!(task.as_str(), "." | "..")
                || task.chars().any(char::is_control)
            {
                return Err(Error::api("merge accepted with an invalid task ID"));
            }
            url.path_segments_mut()
                .map_err(|()| Error::invalid("invalid merge endpoint"))?
                .extend(["task-status", &task]);
        }
        Ok(MergeSubmission::Accepted(Some(MergeTask(url))))
    }

    /// Reads one task observation, using the normal origin-confined GET policy.
    ///
    /// # Errors
    /// Returns HTTP and decoding errors or Bitbucket's reason for a failed merge.
    pub async fn merge_task_status(&self, task: &MergeTask) -> Result<MergeTaskStatus, Error> {
        #[derive(Deserialize)]
        struct TaskError {
            message: String,
        }
        #[derive(Deserialize)]
        struct Reply {
            task_status: Option<String>,
            queued_pullrequest: Option<Box<MergeQueueEntry>>,
            error: Option<TaskError>,
            message: Option<String>,
        }
        let reply: Reply = self.get(task.0.as_str()).await?;
        if let Some(error) = reply.error {
            return Err(Error::api(self.inner.redact(error.message)));
        }
        match reply.task_status.as_deref() {
            Some("PENDING") => Ok(MergeTaskStatus::Pending(reply.queued_pullrequest)),
            Some("SUCCESS") => Ok(MergeTaskStatus::Success),
            status => Err(Error::api(self.inner.redact(reply.message.unwrap_or_else(
                || format!("merge task returned status {}", status.unwrap_or("UNKNOWN")),
            )))),
        }
    }

    /// Reads the available fields of the requested PR, including native queue
    /// membership. The close reason is safe to include in error diagnostics.
    ///
    /// # Errors
    /// Returns HTTP and decoding errors or an error if the PR number differs.
    pub async fn pull_request_snapshot(
        &self,
        repo: &RepoRef,
        id: PullRequestId,
    ) -> Result<PullRequestSnapshot, Error> {
        let mut pr: PullRequestSnapshot = self
            .get(&format!("{}/pullrequests/{id}", repo.path()))
            .await?;
        if pr.id != Some(id.get()) {
            return Err(Error::api(
                "Bitbucket did not return the requested pull request",
            ));
        }
        pr.reason = pr.reason.map(|reason| self.inner.redact(reason));
        Ok(pr)
    }
}
