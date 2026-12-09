# Agent contract, version 1

Start with `bb schema COMMAND`. It works without a token, Git repository, configuration file, or network. The root schema recursively describes all public commands. It is derived from the same clap command tree as `--help` and completion.

Each command includes arguments, possible values, defaults, conflicts, effect, scopes, JSON fields, a JSON Schema for results, optional output variants, and a dry-run schema. `apiRequestSchema`, when present, describes the native REST body. `scopeNotes` identifies optional reads needing additional scopes. An effect is `read`, `remote-write`, `local-write`, or `dynamic` (`api`). Required argument flags are parser requirements; semantic combinations are further validated before execution.

1. Discover: `bb schema pr create` or `bb pr create --json`.
2. Inspect: `bb pr list -R acme/widgets --json number,title,headRefName`.
3. Plan: `bb pr create -R acme/widgets --head feature --base main --title Fix --dry-run --json '*'`.
4. Execute the chosen command with explicit arguments. Add `--yes` only for an intended destructive action.
5. Check the exit code and parse stdout or the JSON error on stderr.

Bare `--json` is field discovery, **including on mutation commands**; it does not execute the command. A field list or `'*'` requests execution. Place `--json` after the command, as in `gh`. Invalid field names and invalid jq syntax are rejected before action execution. `tui` is an interactive-only exception: it rejects JSON and dry-run flags. Inspect it with `bb schema tui`; its metadata has `interactive: true`.

`bb logs search QUERY --workspace acme --json repository,runNumber,stepName,text` searches the local SQLite cache without HTTP or keyring access. Results identify the root/parent pipeline, the pipeline and step attempts, and the exact source `byteOffset`. `logComplete` and `updatedAt` describe coverage and download freshness; an empty search cannot establish that an uncached log contains no error. Search uses the current configuration/profile/account namespace or `BB_TOKEN` fingerprint. See the [terminal guide](terminal.md) for coverage and retention limits.

`bb repo list --workspace acme --search TEXT --project KEY` and `bb project list --workspace acme --search TEXT` query Bitbucket using literal, case-insensitive matching; `--limit` applies after filtering across pages. Repository matching includes its project name/key. Existing `--json` and `--jq` work unchanged.

`bb repo favorite add WORKSPACE/REPO`, `remove WORKSPACE/REPO`, and `list` manage local preferences without HTTP or keyring access. List uses the selected workspace and exposes `repository`, `workspace`, and `apiOrigin`. Add/remove are idempotent, return the normal Action contract, and support `--dry-run`; their effect is `local-write` and their required scopes are empty. Favorites are shared between profiles in the same configuration, separated by API base URL, and do not expire with cached logs.

## Result conventions

`bb skills show`, `install --agent codex|claude`, `status`, and `remove` manage only the official instructions bundled in the executable. They run without loading Bitbucket configuration or credentials. Installation and removal are idempotent local writes, support dry runs and JSON discovery, and refuse to overwrite local edits. Status returns the destination, versions, and installation state. See [agent skills](skills.md) for scope selection and the conflict behavior.

PRs expose `number`, `title`, `issueKeys`, `body`, `state`, `nativeState`, `isDraft`, `isInMergeQueue`, `headRefName`, `baseRefName`, `headRefOid`, `headRepository`, `baseRepository`, `author`, `reviewers`, `participants`, `url`, `createdAt`, `updatedAt`, and optional `comments`, `files`, `tasks`, `checks`, `mergeability`, and `mergeQueueEntry`. `isInMergeQueue` reads Bitbucket's native `queued` flag.

`pr view --json '*'` fetches `comments`, `files`, `tasks`, and `checks`. It emits `mergeability` and `mergeQueueEntry` as `null` without making their requests. Name either field explicitly to fetch it, for example `--json number,isInMergeQueue,mergeability,mergeQueueEntry`.

Named `mergeability` returns the full `pr mergeable` check array. A successful `pr view` read exits 0 for any check result, including blockers, pending checks, or an empty array. A failed named read uses the usual JSON error on stderr. On the mergeability endpoint HTTP 429 yields `rate_limited` and HTTP 500 yields `api_error`, both with exit 1.

Named `mergeQueueEntry` returns one `queue view` entry. If the PR reports `isInMergeQueue: false`, the value is `null` and the CLI skips all queue reads. Otherwise, discovery needs the additional `repository` / `read:repository:bitbucket` scope on the destination repository. An empty branch-filtered queue list or a subsequent HTTP 404 for the individual entry yields `null`. In that case `isInMergeQueue` still describes the original PR read. Multiple matching queues produce an error.

`pr merge` also exposes `mergeStatus` (`accepted`, `queued`, or `merged`), `queueRank`, and `queueStatus`. Rank and status are nullable. A queued timeout returns the PR fields available in the last observation. When `--no-wait` receives a 202 and the follow-up PR read is unavailable, the result contains the PR number and `mergeStatus: accepted`. Selecting an unavailable field returns `null`.

`pr mergeable --json '*'` returns an array of checks on the destination PR. Each row has `type`, `status`, `required`, `blocking`, `kind`, `name`, `reason`, `requirement`, `observed`, `message`, `url`, `isQueued`, and `mergeQueue`. Inapplicable fields are `null`. A Git conflict check can include Bitbucket's REST endpoint for conflict details in `url`. Standard checks preserve Bitbucket's native keys inside `requirement` and `observed`. A queue object contains `uuid`, `name`, and `state`. A blocking `OPEN` state check also sets `isQueued` to true, even when Bitbucket omits the queue check.

`issueKeys` lists Jira keys detected in the source branch name followed by the PR title. Each key appears once in first-seen order. Both `bb pr status` and `bb status` include it on each PR in `createdByMe` and `reviewRequested`. Branch results use the branch name alone, including branches without a PR. A result with no matches has `issueKeys: []`. Detection skips descriptions and commit messages. It makes no Jira request and cannot confirm issue existence or linkage.

The detector accepts project names of at least two characters starting with an ASCII uppercase letter. The remaining characters can be uppercase letters, digits, or underscores. A hyphen and one or more ASCII digits follow. For example, `feature_MY_PROJ-12` yields `MY_PROJ-12`. By default, `UTF-8`, `SHA-256`, and `CVE-2026` can also match. Set `BB_JIRA_PROJECT_KEYS=APP,OPS` to keep only those exact project keys. Entries are case-sensitive and surrounding whitespace is ignored. An unset variable or a list with no entries allows all projects.

`OPEN` and `MERGED` match their native state. Native `DECLINED` and `SUPERSEDED` become `CLOSED`; `nativeState` preserves their distinction. A future unrecognized state becomes `UNKNOWN`, never a successful merge.

Runs expose `uuid`, `number`, `status`, `conclusion`, `nativeState`, `headBranch`, `headSha`, `createdAt`, `completedAt`, `url`, `steps`. Typical statuses are `queued`, `in_progress`, `completed`; conclusions are `success`, `failure`, `cancelled`, `timed_out`, or `null`. Native states remain available.

Repositories use `nameWithOwner`, `isPrivate`, `defaultBranch`. Other resources use camelCase field names. Native identities are retained. Permission lists describe explicit assignments at the selected resource, not effective/inherited access.

An explicit field list returns only the named properties. Selected collection enrichments on `pr view` and `run view` are `[]` when empty. List and mutation results leave enrichment properties `null`. A normal list has a total item limit (`--limit`, default 30) across all API pages. Read commands such as `pr view` retain their result schema under `--dry-run`. A mutation dry-run returns an action envelope, so select `--json '*'` or action fields when planning.

```json
{"operation":"pr create","status":"planned","dryRun":true,"actions":[{"method":"POST","path":"repositories/acme/widgets/pullrequests","body":{"title":"Fix","source":{"branch":{"name":"feature"}},"destination":{"branch":{"name":"main"}},"draft":false,"close_source_branch":false}}]}
```

Action bodies retain REST names. Credentials and secured variable values are redacted. Action status is `planned` for a dry run, `success` for a completed request, or `requested` when Bitbucket acknowledges an asynchronous removal.

`queue list` returns queue UUIDs, names and native states. `queue view` returns
an array of entries with a one-based `rank`, native `status`, `queuedAt`,
`lastActivityAt`, `pullRequest` and `run`. Embedded PRs and pipelines can be
partial. A `null` run means Bitbucket supplied no validation pipeline.
Runs expose `uuid`, `number`, normalized `status` and `conclusion`, and
the available `nativeState`. Missing pipeline fields are `null`.
`queue add` returns the same merge result as `pr merge --no-wait`. An accepted
request can have `mergeStatus` of `accepted`, `queued`, or `merged`.
`queue remove` returns action status `planned` in a dry run and `requested`
after Bitbucket acknowledges the asynchronous removal.

## Error handling

```json
{"error":{"code":"authentication_required","message":"run bb auth login or set BB_TOKEN"},"exitCode":4}
```

Common error codes: `invalid_arguments`, `authentication_required`, `permission_denied`, `not_found`, `rate_limited`, `transport_error`, `api_error`, `pending`, `cancelled`, and `error`. Use the numeric exit code as the stable process contract; do not match English error text.

A failed or timed-out write can already have changed the server. Inspect remote state before retrying. `bb` does not automatically repeat POST/PUT/PATCH/DELETE, including pipeline triggers and merges. Cancellation does not roll back completed batch operations or cancel an accepted remote merge/pipeline. Ctrl+C also interrupts startup, stdin reads, lock contention, terminal prompts, and output filtering. It returns exit 2, with a JSON error on stderr when requested. Local cleanup has a one-second budget; stdout may be incomplete if interruption occurs during rendering.

`checks` can return populated JSON with exit 1 or 8. A pipeline watcher similarly returns its last known run. Empty/unknown checks are pending, not successful. `--fail-fast` can return failure while other checks/steps continue. By default, `pr merge` exits 0 after verifying the requested PR is `MERGED`. On timeout, exit 8 carries a PR on stdout when queue membership was observed, or a `pending` error on stderr otherwise. `--no-wait` also exits 0 for an accepted asynchronous request.

For `pr mergeable`, apply the following precedence to the check array.

1. An already queued PR exits with 8.
2. A blocking check with a completed status (`PASSED`, `FAILED`, or `SKIPPED`) exits with 1.
3. An empty array, or a required or blocking check with `PENDING`, `UNKNOWN`, or an unrecognized status, exits with 8.
4. Otherwise the command exits with 0. A `FAILED` check with `blocking: false` is advisory. Bitbucket can still refuse the actual merge.

`--watch` waits for exit 0 and returns the last array and its exit code on timeout. `--fail-fast` stops on a confirmed blocker. `--skip-expensive-checks` omits Git conflicts and the maximum-commits-behind evaluation. The endpoint's dedicated HTTP 429 produces `rate_limited`. HTTP 500, including unavailable custom check results or queue configuration, produces `api_error`. A failed read produces the regular error on stderr, including when an earlier poll returned checks.

Use `BB_TOKEN` in CI. Git and mutation confirmations never prompt when stdin is not a terminal. HTTPS Git credentials are supplied through a host-scoped helper, not remote URLs or process arguments. SSH uses the user's keys and agent in batch mode; explicitly configured SSH commands remain under the user's control.

## jq

Examples supported by the embedded jaq engine:

```sh
bb pr list -R acme/widgets --json number,title --jq 'map({number,title})'
bb pr list -R acme/widgets --json number,isDraft --jq '.[] | select(.isDraft == false) | .number'
bb run list -R acme/widgets --json number,conclusion --jq '[.[] | select(.conclusion == "failure")]'
bb api user --jq '.uuid'
```

Filters support JSON traversal, selection, mapping, reduction, arithmetic, regular expressions, and string formatting from jaq's core/standard/JSON libraries. This is not an external jq process: no shell execution, module-file imports, environment access, process-exit filters (`halt`/`halt_error`), or jq CLI flags are provided. A filter may emit at most 100,000 results. Evaluation has no automatic CPU deadline; Ctrl+C interrupts the command even while a filter computes without producing a result. Strings are emitted raw, one result per line; other filter results are serialized as JSON. Outside `api`, `--jq` requires `--json`.

Diffs and logs are raw streamed bytes unless JSON is requested, in which case the result is a UTF-8 `{"text":"..."}` object. `bb api` keeps native REST JSON, and `--paginate --slurp` returns page objects rather than flattening `values`.
