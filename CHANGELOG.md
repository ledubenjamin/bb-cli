# Changelog

## [Unreleased]

## [0.2.0] - 2026-12-09

### Added

- In `bb tui`, press `v` to browse merge queues and open pull requests. Open a
  queue entry's pipeline or inspect a PR's merge blockers and detected issue keys.
  Downloaded lists and PR checks are also available with `--offline`.
- `bb pr merge --strategy NAME` accepts all six Bitbucket Cloud merge strategies,
  including `squash_fast_forward`, `rebase_fast_forward`, and `rebase_merge`.
- `bb pr merge` follows Bitbucket's asynchronous task link, reports queue rank
  and status on timeout, and shows the service's reason when a queued merge fails.
  The default waits for a verified merge. Use `--no-wait` to return on acceptance.
  Pull requests expose `isInMergeQueue` in JSON.
- List merge queues and their members with `bb queue list` and `bb queue view`.
  Add a pull request to its destination queue or request its removal with
  `bb queue add` and `bb queue remove`.
  Bitbucket can merge the PR directly if its destination or queue changes
  between the check and the merge request.
- Add `bb pr mergeable` to report merge blockers, advisory checks, and queue
  state, with JSON output, watching, and optional expensive-check exclusions.
- Include available blockers when Bitbucket refuses a pull request merge.
- PR and branch JSON now includes `issueKeys` detected locally in branch names
  and PR titles. Use `BB_JIRA_PROJECT_KEYS` to limit matches to known projects.
- Add `mergeability` and `mergeQueueEntry` to `bb pr view --json`. Name either
  field to fetch it. A literal `--json '*'` returns both as `null` and keeps its
  existing requests.

### Security

- Raise the minimum versions of `serde_json` to 1.0.157 and `url` to 2.5.9
  in the workspace and in `bb-api` to address four RustSec advisories.

## [0.1.3] - 2026-11-10

First release from the public repository's new history. This entry describes
the included capabilities; it is not a comparison against an earlier public tag.

### Included

- Bitbucket Cloud commands for pull requests, repositories, pipelines, logs,
  variables, permissions, and webhooks, with JSON output and offline schemas.
- An interactive terminal explorer for repositories, pipeline trees, and cached
  logs, including offline browsing and log search.
- Authentication profiles with native operating-system credential stores and
  environment-token support for automation.
- Bundled agent instructions, with `bb skills` commands to inspect, install,
  update, and remove the official skill for Codex and Claude Code.
- Native Linux x86_64 and ARM64 archives and a Windows x86_64 ZIP, with shell
  completions, schemas, documentation, and dependency notices.
- Linux and PowerShell installers with SHA-256 verification and preservation of
  an existing installation when a download or verification fails.

### Distribution

- Linux builds use an Ubuntu 22.04 baseline (glibc 2.35); the same archives are
  checked on Ubuntu 24.04 and 26.04 on both architectures.
- Windows builds and console tests run on Windows Server 2025, with installer
  checks in Windows PowerShell 5.1 and PowerShell 7.
- Release publication waits for every build and archive check, uploads assets
  into a draft, and publishes the complete stable release as Latest.

### Installation

Download the archive for your platform or follow the
[installation guide](https://github.com/ledubenjamin/bb-cli/blob/v0.1.3/docs/installation.md).
Run `bb --version` after installation; this release reports `bb 0.1.3`.
Bitbucket Server/Data Center and prebuilt macOS binaries are outside the supported
distribution matrix.
