//! Read-only pull request mergeability checks from the destination repository.

use crate::{Client, Error, Method, PullRequestId, RepoRef, models::Link};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Which evaluations Bitbucket should perform for this read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Evaluation {
    /// Request all checks Bitbucket can evaluate before a merge.
    #[default]
    All,
    /// Exclude Git conflicts and the maximum-commits-behind check.
    SkipExpensive,
}

/// A configured queue for the destination branch.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct MergeQueue {
    /// Bitbucket queue UUID.
    pub uuid: String,
    /// Display name of the queue.
    pub name: String,
    /// Native queue state, including future values.
    pub state: String,
}

/// Identity of a configured standard or custom check.
#[derive(Debug, Clone, Deserialize)]
pub struct CheckDefinition {
    /// Branch restriction kind for a standard check.
    pub kind: Option<String>,
    /// Display name for a custom check.
    pub name: Option<String>,
}

/// Common outcome and type-specific evidence for a single Bitbucket check.
#[derive(Debug, Clone, Deserialize)]
pub struct MergeabilityCheck {
    /// Native discriminator, including future check types.
    #[serde(rename = "type")]
    pub check_type: String,
    /// Native evaluation status.
    pub status: String,
    /// Whether this check must pass for the PR to be mergeable.
    pub required: bool,
    /// Whether Bitbucket reports that this check currently blocks merging.
    pub blocking: bool,
    /// Public PR state on a state check.
    pub state: Option<String>,
    /// Git merge outcome, when known.
    pub reason: Option<String>,
    /// Git checks may link to conflict details.
    #[serde(default)]
    pub links: BTreeMap<String, Link>,
    /// Definition for a standard or custom check.
    pub check: Option<CheckDefinition>,
    /// Configured threshold, in the standard check's native shape.
    pub requirement: Option<BTreeMap<String, Value>>,
    /// Measured value, in the standard check's native shape.
    pub observed: Option<BTreeMap<String, Value>>,
    /// Optional message from a custom check.
    pub message: Option<String>,
    /// Whether the PR is already queued, when a queue check is present.
    pub queued: Option<bool>,
    /// Destination queue reported by a queue check.
    pub merge_queue: Option<MergeQueue>,
}

impl Client {
    /// Reads mergeability checks without triggering checks or accessing the source repository.
    ///
    /// Bitbucket returns one collection. Some conditions are only evaluated during a real merge.
    ///
    /// ```no_run
    /// use bb_api::{Client, PullRequestId, RepoRef, mergeability::Evaluation};
    /// # async fn example(client: &Client, repo: &RepoRef, pr: PullRequestId) -> Result<(), bb_api::Error> {
    /// let checks = client.mergeability_checks(repo, pr, Evaluation::All).await?;
    /// for check in checks.iter().filter(|check| check.blocking) {
    ///     println!("{}: {}", check.check_type, check.status);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    /// Returns transport, decoding, or API errors, including this endpoint's dedicated rate limit.
    pub async fn mergeability_checks(
        &self,
        repo: &RepoRef,
        id: PullRequestId,
        evaluation: Evaluation,
    ) -> Result<Vec<MergeabilityCheck>, Error> {
        #[derive(Deserialize)]
        struct Checks {
            values: Vec<MergeabilityCheck>,
        }
        let path = format!("{}/pullrequests/{id}/mergeability/checks", repo.path());
        let query = match evaluation {
            Evaluation::All => vec![],
            Evaluation::SkipExpensive => vec![(
                "q".into(),
                r#"type!="git_mergeability_check" AND check.kind!="maximum_commits_behind""#.into(),
            )],
        };
        let response = self.raw(Method::Get, &path, &query, None, &[]).await?;
        Ok(serde_json::from_slice::<Checks>(&response.body)?.values)
    }
}
