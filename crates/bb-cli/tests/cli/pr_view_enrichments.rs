use super::{Fixture, data, pull_request};
use anyhow::{Context as _, Result};
use serde_json::{Value, json};
use std::process::Output;
use wiremock::{
    Mock, ResponseTemplate,
    matchers::{method, path, query_param, query_param_is_missing},
};

const PR: &str = "/2.0/repositories/acme/widgets/pullrequests/7";
const CHECKS: &str = "/2.0/repositories/acme/widgets/pullrequests/7/mergeability/checks";
const HEAD_STATUSES: &str = "/2.0/repositories/fork/widgets/commit/abc123/statuses";
const QUEUES: &str = "/2.0/repositories/acme/widgets/merge-queues";
const QUEUE_ID: &str = "742d4291-d3f7-43da-bf34-a8c523593fc7";
const BASE_BRANCH: &str = "release/1+rc";
const VIEW: &[&str] = &["pr", "view", "7", "-R", "acme/widgets", "--json"];

async fn view(fixture: &Fixture, fields: &str) -> Result<Output> {
    fixture.run(&[VIEW, &[fields]].concat()).await
}

async fn mount_get(fixture: &Fixture, endpoint: &str, response: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path(endpoint))
        .respond_with(response)
        .expect(1)
        .mount(&fixture.server)
        .await;
}

async fn mount_pr(fixture: &Fixture, queued: bool) {
    let mut pr = pull_request("OPEN");
    pr["queued"] = json!(queued);
    pr["source"]["repository"]["full_name"] = json!("fork/widgets");
    pr["destination"]["branch"]["name"] = json!(BASE_BRANCH);
    mount_get(fixture, PR, ResponseTemplate::new(200).set_body_json(pr)).await;
}

async fn mount_ordinary_enrichments(fixture: &Fixture) {
    for (endpoint, rows) in [
        (format!("{PR}/comments"), json!([])),
        (format!("{PR}/tasks"), json!([])),
        (
            format!("{PR}/diffstat"),
            json!([{"status":"added","lines_added":4}]),
        ),
        (
            HEAD_STATUSES.into(),
            json!([{"key":"build","state":"SUCCESSFUL"}]),
        ),
    ] {
        mount_get(
            fixture,
            &endpoint,
            ResponseTemplate::new(200).set_body_json(json!({"values":rows})),
        )
        .await;
    }
}

async fn request_count(fixture: &Fixture) -> Result<usize> {
    Ok(fixture
        .server
        .received_requests()
        .await
        .context("request recording")?
        .len())
}

#[tokio::test]
async fn wildcard_loads_the_four_ordinary_enrichments_and_leaves_named_lookups_null() -> Result<()>
{
    let fixture = Fixture::new().await?;
    mount_pr(&fixture, true).await;
    mount_ordinary_enrichments(&fixture).await;

    let pr = data(&view(&fixture, "*").await?, 0)?;
    assert_eq!(request_count(&fixture).await?, 5);
    assert_eq!(pr["isInMergeQueue"], true);
    assert_eq!(pr["comments"], json!([]));
    assert_eq!(pr["tasks"], json!([]));
    assert_eq!(pr["files"][0]["linesAdded"], 4);
    assert_eq!(pr["checks"][0]["key"], "build");
    for field in ["mergeability", "mergeQueueEntry"] {
        assert_eq!(pr.get(field), Some(&Value::Null), "{field}");
    }
    let contract = data(&fixture.run(&["schema", "pr", "view"]).await?, 0)?;
    assert!(jsonschema::is_valid(&contract["outputSchema"], &pr));
    Ok(())
}

fn checks() -> Value {
    json!([{
        "type":"standard_merge_check", "status":"FAILED", "required":true, "blocking":true,
        "check":{"kind":"minimum_approvals"}, "requirement":{"minimum_approvals":2},
        "observed":{"approval_count":1}
    }, {
        "type":"git_mergeability_check", "status":"FAILED", "required":true, "blocking":true,
        "reason":"conflicts", "links":{"details":{"href":"https://example.org/conflicts"}}
    }])
}

fn queue() -> Value {
    json!({"uuid":QUEUE_ID,"name":"Release train","state":"DRAINING"})
}

fn entry() -> Value {
    json!({"rank":2,"status":"PROCESSING","queued_on":"2026-11-01T04:00:00Z",
        "pullrequest":{"id":7},"pipeline":{"build_number":18,"state":{"name":"IN_PROGRESS","future_detail":"retained"}}})
}

fn entry_path() -> String {
    format!("{QUEUES}/{QUEUE_ID}/queue/7")
}

async fn mount_checks(fixture: &Fixture, rows: Value, count: u64) {
    Mock::given(method("GET"))
        .and(path(CHECKS))
        .and(query_param_is_missing("q"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"values":rows})))
        .expect(count)
        .mount(&fixture.server)
        .await;
}

async fn mount_queue_page(fixture: &Fixture, page: Value) {
    Mock::given(method("GET"))
        .and(path(QUEUES))
        .and(query_param("target_branch", BASE_BRANCH))
        .respond_with(ResponseTemplate::new(200).set_body_json(page))
        .expect(1)
        .mount(&fixture.server)
        .await;
}

#[tokio::test]
async fn named_mergeability_matches_mergeable_even_when_checks_block_the_merge() -> Result<()> {
    let fixture = Fixture::new().await?;
    let mut partial_pr = pull_request("OPEN");
    partial_pr["queued"] = json!(true);
    partial_pr["source"]["repository"] = json!({"type":"repository"});
    mount_get(
        &fixture,
        PR,
        ResponseTemplate::new(200).set_body_json(partial_pr),
    )
    .await;
    mount_checks(&fixture, checks(), 2).await;

    let pr = data(&view(&fixture, "mergeability").await?, 0)?;
    assert_eq!(request_count(&fixture).await?, 2);
    let rows = data(
        &fixture
            .run(&["pr", "mergeable", "7", "-R", "acme/widgets", "--json", "*"])
            .await?,
        1,
    )?;
    assert_eq!(pr, json!({"mergeability":rows}));
    assert_eq!(rows[0]["requirement"], json!({"minimum_approvals":2}));
    assert_eq!(rows[0]["observed"], json!({"approval_count":1}));
    Ok(())
}

#[tokio::test]
async fn named_queue_entry_matches_one_queue_view_row_with_partial_resources() -> Result<()> {
    let fixture = Fixture::new().await?;
    mount_pr(&fixture, true).await;
    mount_queue_page(&fixture, json!({"values":[queue()]})).await;
    mount_get(
        &fixture,
        &entry_path(),
        ResponseTemplate::new(200).set_body_json(entry()),
    )
    .await;
    mount_get(
        &fixture,
        &format!("{QUEUES}/{QUEUE_ID}/queue"),
        ResponseTemplate::new(200).set_body_json(json!({"values":[entry()]})),
    )
    .await;

    let pr = data(&view(&fixture, "mergeQueueEntry").await?, 0)?;
    assert_eq!(request_count(&fixture).await?, 3);
    let rows = data(
        &fixture
            .run(&[
                "queue",
                "view",
                QUEUE_ID,
                "-R",
                "acme/widgets",
                "--json",
                "*",
            ])
            .await?,
        0,
    )?;
    assert_eq!(pr, json!({"mergeQueueEntry":rows[0]}));
    assert_eq!(rows[0]["pullRequest"], json!({"number":7,"title":null}));
    assert_eq!(rows[0]["run"]["number"], 18);
    assert_eq!(rows[0]["run"]["nativeState"]["future_detail"], "retained");
    Ok(())
}

#[tokio::test]
async fn offline_discovery_and_read_dry_run_describe_the_populated_pr() -> Result<()> {
    let fixture = Fixture::new().await?;
    let discover = fixture
        .command(&["pr", "view", "--json"])
        .env_remove("BB_TOKEN")
        .output()
        .await?;
    let schema = fixture
        .command(&["schema", "pr", "view"])
        .env_remove("BB_TOKEN")
        .output()
        .await?;
    let discovery = data(&discover, 0)?;
    let contract = data(&schema, 0)?;
    assert_eq!(discovery["fields"], contract["jsonFields"]);
    assert_eq!(discovery["schema"], contract["outputSchema"]);
    assert_eq!(contract["dryRunOutputSchema"], contract["outputSchema"]);
    assert_eq!(contract["effect"], "read");
    assert_eq!(contract["oauthScopes"], json!(["pullrequest"]));
    assert_eq!(
        contract["apiTokenScopes"],
        json!(["read:pullrequest:bitbucket"])
    );
    let notes = contract["scopeNotes"]
        .as_str()
        .context("pr view scope notes")?;
    for term in [
        "checks",
        "mergeability",
        "mergeQueueEntry",
        "read:repository:bitbucket",
    ] {
        assert!(notes.contains(term), "{term}");
    }
    fixture.no_requests().await?;

    mount_pr(&fixture, true).await;
    mount_ordinary_enrichments(&fixture).await;
    mount_checks(&fixture, checks(), 1).await;
    mount_queue_page(&fixture, json!({"values":[queue()]})).await;
    mount_get(
        &fixture,
        &entry_path(),
        ResponseTemplate::new(200).set_body_json(entry()),
    )
    .await;
    let fields: Vec<String> = serde_json::from_value(discovery["fields"].clone())?;
    let pr = data(
        &fixture
            .run(&[VIEW, &[&fields.join(","), "--dry-run"]].concat())
            .await?,
        0,
    )?;
    assert_eq!(request_count(&fixture).await?, 8);
    assert_eq!(
        pr["mergeability"][0]["observed"],
        json!({"approval_count":1})
    );
    assert_eq!(pr["mergeQueueEntry"]["rank"], 2);
    assert!(jsonschema::is_valid(&contract["dryRunOutputSchema"], &pr));
    Ok(())
}

#[tokio::test]
async fn unqueued_pr_skips_queue_requests_and_empty_checks_remain_an_array() -> Result<()> {
    let fixture = Fixture::new().await?;
    mount_pr(&fixture, false).await;
    mount_checks(&fixture, json!([]), 1).await;
    let pr = data(
        &view(&fixture, "isInMergeQueue,mergeQueueEntry,mergeability").await?,
        0,
    )?;
    assert_eq!(
        pr,
        json!({"isInMergeQueue":false,"mergeQueueEntry":null,"mergeability":[]})
    );
    assert_eq!(request_count(&fixture).await?, 2);
    Ok(())
}

#[tokio::test]
async fn ordinary_selections_lists_and_mutations_only_make_their_own_requests() -> Result<()> {
    let fixture = Fixture::new().await?;
    mount_pr(&fixture, true).await;
    let mut queued = pull_request("OPEN");
    queued["queued"] = json!(true);
    mount_get(
        &fixture,
        "/2.0/repositories/acme/widgets/pullrequests",
        ResponseTemplate::new(200).set_body_json(json!({"values":[queued]})),
    )
    .await;
    Mock::given(method("PUT"))
        .and(path(PR))
        .respond_with(ResponseTemplate::new(200).set_body_json(queued))
        .expect(1)
        .mount(&fixture.server)
        .await;

    assert_eq!(
        data(&view(&fixture, "number,isInMergeQueue").await?, 0)?,
        json!({"number":7,"isInMergeQueue":true})
    );
    let fields = "number,mergeability,mergeQueueEntry";
    let expected = json!({"number":7,"mergeability":null,"mergeQueueEntry":null});
    for (args, result) in [
        (
            vec!["pr", "list", "-R", "acme/widgets", "--json", fields],
            json!([expected]),
        ),
        (
            vec!["pr", "ready", "7", "-R", "acme/widgets", "--json", fields],
            expected,
        ),
    ] {
        assert_eq!(data(&fixture.run(&args).await?, 0)?, result);
    }
    assert_eq!(request_count(&fixture).await?, 3);
    Ok(())
}

#[tokio::test]
async fn unconfigured_destination_or_departed_entry_gives_null() -> Result<()> {
    for configured in [false, true] {
        let fixture = Fixture::new().await?;
        mount_pr(&fixture, true).await;
        if configured {
            mount_queue_page(&fixture, json!({"values":[queue()]})).await;
            mount_get(&fixture, &entry_path(), ResponseTemplate::new(404)).await;
        } else {
            mount_queue_page(&fixture, json!({"values":[]})).await;
        }
        let pr = data(&view(&fixture, "isInMergeQueue,mergeQueueEntry").await?, 0)?;
        assert_eq!(pr, json!({"isInMergeQueue":true,"mergeQueueEntry":null}));
        assert_eq!(
            request_count(&fixture).await?,
            if configured { 3 } else { 2 }
        );
    }
    Ok(())
}

fn failure(output: &Output, exit: i32, code: &str) -> Result<Value> {
    assert_eq!(output.stdout, [] as [u8; 0]);
    assert_eq!(output.status.code(), Some(exit));
    let body: Value = serde_json::from_slice(&output.stderr)?;
    assert_eq!(body["exitCode"], exit);
    assert_eq!(body["error"]["code"], code);
    Ok(body["error"].clone())
}

#[tokio::test]
async fn ambiguous_destination_across_pages_does_not_pick_an_entry() -> Result<()> {
    let fixture = Fixture::new().await?;
    mount_pr(&fixture, true).await;
    mount_queue_page(
        &fixture,
        json!({"values":[queue()],
        "next":format!("{}{QUEUES}?page=2", fixture.server.uri())}),
    )
    .await;
    Mock::given(method("GET"))
        .and(path(QUEUES))
        .and(query_param("page", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"values":[
            {"uuid":"733fc5a8-c79b-4f29-89bd-362030c11ceb","name":"Second queue","state":"ACTIVE"}
        ]})))
        .expect(1)
        .mount(&fixture.server)
        .await;
    let output = view(&fixture, "mergeQueueEntry").await?;
    let error = failure(&output, 1, "error")?;
    let message = error["message"].as_str().context("ambiguity diagnostic")?;
    assert!(message.contains("Release train") && message.contains("Second queue"));
    assert_eq!(request_count(&fixture).await?, 3);
    Ok(())
}

#[tokio::test]
async fn named_remote_failures_keep_the_json_error_and_exit_code() -> Result<()> {
    let entry = entry_path();
    let entry = entry.as_str();
    for (field, endpoint, status, exit, code) in [
        ("checks", HEAD_STATUSES, 403, 1, "permission_denied"),
        ("mergeability", CHECKS, 429, 1, "rate_limited"),
        ("mergeability", CHECKS, 500, 1, "api_error"),
        ("mergeability", CHECKS, 403, 1, "permission_denied"),
        ("mergeQueueEntry", QUEUES, 403, 1, "permission_denied"),
        ("mergeQueueEntry", QUEUES, 404, 1, "not_found"),
        ("mergeQueueEntry", QUEUES, 429, 1, "rate_limited"),
        ("mergeQueueEntry", entry, 401, 4, "authentication_required"),
        ("mergeQueueEntry", entry, 403, 1, "permission_denied"),
        ("mergeQueueEntry", entry, 429, 1, "rate_limited"),
        ("mergeQueueEntry", entry, 500, 1, "api_error"),
    ] {
        let fixture = Fixture::new().await?;
        mount_pr(&fixture, true).await;
        if endpoint == entry {
            mount_queue_page(&fixture, json!({"values":[queue()]})).await;
        }
        mount_get(
            &fixture,
            endpoint,
            ResponseTemplate::new(status).insert_header("Retry-After", "90"),
        )
        .await;
        let output = view(&fixture, field).await?;
        failure(&output, exit, code)?;
        assert_eq!(
            request_count(&fixture).await?,
            if endpoint == entry { 3 } else { 2 }
        );
    }
    Ok(())
}

#[tokio::test]
async fn queue_enrichment_cannot_be_attached_to_a_different_pr() -> Result<()> {
    let fixture = Fixture::new().await?;
    let mut other = pull_request("OPEN");
    other["id"] = json!(8);
    other["queued"] = json!(true);
    mount_get(
        &fixture,
        PR,
        ResponseTemplate::new(200).set_body_json(other),
    )
    .await;
    failure(&view(&fixture, "mergeQueueEntry").await?, 1, "error")?;
    assert_eq!(request_count(&fixture).await?, 1);

    let fixture = Fixture::new().await?;
    mount_pr(&fixture, true).await;
    mount_queue_page(&fixture, json!({"values":[queue()]})).await;
    let mut other = entry();
    other["pullrequest"]["id"] = json!(8);
    mount_get(
        &fixture,
        &entry_path(),
        ResponseTemplate::new(200).set_body_json(other),
    )
    .await;
    failure(&view(&fixture, "mergeQueueEntry").await?, 1, "error")?;
    assert_eq!(request_count(&fixture).await?, 3);
    Ok(())
}
