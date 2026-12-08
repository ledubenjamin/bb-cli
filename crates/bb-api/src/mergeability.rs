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

/// Conflict endpoint reported by a Git check.
#[derive(Debug, Clone, Deserialize)]
pub struct ConflictLinks {
    /// API link to the conflicts for this pull request.
    pub details: Option<Link>,
}

/// Identity of a configured branch restriction.
#[derive(Debug, Clone, Deserialize)]
pub struct StandardCheck {
    /// Native restriction kind, such as `minimum_approvals`.
    pub kind: Option<String>,
}

/// Identity of a configured custom check.
#[derive(Debug, Clone, Deserialize)]
pub struct CustomCheck {
    /// Display name provided by the check.
    pub name: Option<String>,
}

/// Evidence decoded according to the check's native discriminator.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type")]
#[non_exhaustive]
pub enum CheckDetails {
    /// Pull request lifecycle.
    #[serde(rename = "pullrequest_state_check")]
    State {
        /// Public pull request state.
        state: Option<String>,
    },
    /// Git-level eligibility for the two heads.
    #[serde(rename = "git_mergeability_check")]
    Git {
        /// Git merge outcome, when known.
        reason: Option<String>,
        /// Optional link to conflict details.
        links: Option<ConflictLinks>,
    },
    /// Evaluation of a standard branch restriction.
    #[serde(rename = "standard_merge_check")]
    Standard {
        /// Restriction definition.
        check: Option<StandardCheck>,
        /// Configured threshold in its native shape.
        requirement: Option<BTreeMap<String, Value>>,
        /// Measured value in its native shape.
        observed: Option<BTreeMap<String, Value>>,
    },
    /// Result from a pre-merge or on-merge custom check.
    #[serde(rename = "custom_pre_merge_check", alias = "custom_on_merge_check")]
    Custom {
        /// Custom check definition.
        check: Option<CustomCheck>,
        /// Message provided by the check.
        message: Option<String>,
    },
    /// State of the destination queue.
    #[serde(rename = "merge_queue_check")]
    Queue {
        /// Whether the PR is already queued.
        queued: Option<bool>,
        /// Queue configured for the destination.
        merge_queue: Option<MergeQueue>,
    },
    /// Permission checks and future types use the common outcome fields.
    #[serde(other)]
    Other,
}

/// Common outcome and type-specific evidence for a single Bitbucket check.
#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "WireCheck")]
pub struct MergeabilityCheck {
    /// Native discriminator, including future check types.
    pub check_type: String,
    /// Native evaluation status.
    pub status: String,
    /// Whether this check must pass for the PR to be mergeable.
    pub required: bool,
    /// Whether Bitbucket reports that this check currently blocks merging.
    pub blocking: bool,
    /// Fields specific to this check type.
    pub details: CheckDetails,
}

#[derive(Deserialize)]
struct WireCheck {
    status: String,
    required: bool,
    blocking: bool,
    #[serde(flatten)]
    details: Value,
}

impl TryFrom<WireCheck> for MergeabilityCheck {
    type Error = serde_json::Error;

    fn try_from(check: WireCheck) -> Result<Self, Self::Error> {
        // Keep the original discriminator even when the tagged enum selects Other.
        let check_type = check.details["type"]
            .as_str()
            .ok_or_else(|| {
                <Self::Error as serde::de::Error>::custom(
                    "mergeability check requires a string type",
                )
            })?
            .to_owned();
        Ok(Self {
            check_type,
            status: check.status,
            required: check.required,
            blocking: check.blocking,
            details: serde_json::from_value(check.details)?,
        })
    }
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
