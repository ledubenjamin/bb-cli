use super::{Fixture, data, pull_request};
use anyhow::Result;
use serde_json::{Value, json};
use wiremock::{
    Mock, ResponseTemplate,
    matchers::{body_json, method, path, query_param, query_param_is_missing},
};

const QUEUES: &str = "/2.0/repositories/acme/widgets/merge-queues";
const QUEUE: &str = "4a8ad655-a077-44a9-b136-c87a25f25674";
const SECOND: &str = "9197b49e-2341-472e-b8ba-195bd1c0cd74";
const REPO: &str = "acme/widgets";
const PR: &str = "/2.0/repositories/acme/widgets/pullrequests/7";

fn queue(id: &str, name: &str) -> Value {
    json!({"uuid": id, "name": name, "state": "ACTIVE"})
}

async fn schema(fixture: &Fixture, verb: &str) -> Result<Value> {
    data(&fixture.run(&["schema", "queue", verb]).await?, 0)
}

#[tokio::test]
async fn list_without_a_branch_uses_the_repository_and_honors_limit() -> Result<()> {
    let fixture = Fixture::new().await?;
    Mock::given(method("GET"))
        .and(path(QUEUES))
        .and(query_param_is_missing("target_branch"))
        .and(query_param("pagelen", "1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "values": [queue(QUEUE, "main")],
            "next": format!("{}{QUEUES}?cursor=more", fixture.server.uri())
        })))
        .expect(1)
        .mount(&fixture.server)
        .await;
    let output = fixture
        .run(&[
            "queue", "list", "-R", REPO, "--limit", "1", "--json", "name",
        ])
        .await?;
    assert_eq!(data(&output, 0)?, json!([{"name":"main"}]));
    Ok(())
}

#[tokio::test]
async fn list_filters_destination_and_follows_next() -> Result<()> {
    let fixture = Fixture::new().await?;
    let next = format!("{}{QUEUES}?cursor=more", fixture.server.uri());
    Mock::given(method("GET"))
        .and(path(QUEUES))
        .and(query_param("target_branch", "release/2.0"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "values": [queue(QUEUE, "release")], "next": next
        })))
        .expect(1)
        .mount(&fixture.server)
        .await;
    Mock::given(method("GET"))
        .and(path(QUEUES))
        .and(query_param("cursor", "more"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "values": [{"uuid": SECOND, "name":"next", "state":"FUTURE_STATE"}]
        })))
        .expect(1)
        .mount(&fixture.server)
        .await;
    let output = fixture
        .run(&[
            "queue",
            "list",
            "--branch",
            "release/2.0",
            "-R",
            REPO,
            "--json",
            "*",
        ])
        .await?;
    let value = data(&output, 0)?;
    assert_eq!(value[1]["state"], "FUTURE_STATE");
    let contract = schema(&fixture, "list").await?;
    assert!(jsonschema::is_valid(&contract["outputSchema"], &value));
    assert_eq!(
        contract["apiTokenScopes"],
        json!(["read:repository:bitbucket"])
    );
    Ok(())
}

#[tokio::test]
async fn view_resolves_uuid_name_and_only_queue_with_partial_resources() -> Result<()> {
    let fixture = Fixture::new().await?;
    Mock::given(method("GET"))
        .and(path(QUEUES))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"values":[queue(QUEUE,"main queue")]})),
        )
        .expect(2)
        .mount(&fixture.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{QUEUES}/{QUEUE}/queue")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "values": [
                {"rank": 1, "status":"PROCESSING", "pullrequest":{"id":42,"title":"Fix tests"},
                    "pipeline":{"build_number":18,"state":{"name":"COMPLETED","result":{"name":"SUCCESSFUL"}}},
                    "queued_on":"2026-11-01T04:00:00Z"},
                {"rank": 2, "status":"QUEUED", "pullrequest":{"id":43}},
                {"rank": 3, "pipeline":{"build_number":21, "state":{"name":"COMPLETED","result":{}}}}
            ]
        })))
        .expect(4)
        .mount(&fixture.server)
        .await;
    let contract = schema(&fixture, "view").await?;
    let run_schema = &contract["outputSchema"]["$defs"]["RunSummary"]["properties"];
    assert!(run_schema.get("number").is_some());
    assert!(run_schema.get("buildNumber").is_none());
    for selector in [Some(QUEUE), Some("main queue"), None] {
        let mut args = vec!["queue", "view", "-R", REPO, "--json", "*"];
        args.extend(selector);
        let result = data(&fixture.run(&args).await?, 0)?;
        assert_eq!(
            result[0]["pullRequest"],
            json!({"number":42,"title":"Fix tests"})
        );
        assert_eq!(result[0]["run"]["number"], 18);
        assert_eq!(result[0]["run"]["status"], "completed");
        assert_eq!(result[0]["run"]["conclusion"], "success");
        assert_eq!(
            result[0]["run"]["nativeState"]["result"]["name"],
            "SUCCESSFUL"
        );
        assert_eq!(result[0]["queuedAt"], "2026-11-01T04:00:00Z");
        assert!(result[1]["run"].is_null());
        assert_eq!(result[2]["run"]["number"], 21);
        assert_eq!(result[2]["run"]["status"], "completed");
        assert!(result[2]["run"]["conclusion"].is_null());
        assert!(jsonschema::is_valid(&contract["outputSchema"], &result));
    }
    let human = fixture.run(&["queue", "view", QUEUE, "-R", REPO]).await?;
    assert!(human.status.success());
    let human = String::from_utf8(human.stdout)?;
    assert!(human.contains("1\tPROCESSING\t42\tFix tests\t18"));
    assert!(human.contains("2\tQUEUED\t43"));
    Ok(())
}

#[tokio::test]
async fn view_applies_the_destination_filter_to_omitted_name_and_uuid_selectors() -> Result<()> {
    let fixture = Fixture::new().await?;
    Mock::given(method("GET"))
        .and(path(QUEUES))
        .and(query_param("target_branch", "release/2.0"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"values":[queue(QUEUE,"release")]})),
        )
        .expect(4)
        .mount(&fixture.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{QUEUES}/{QUEUE}/queue")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"values":[]})))
        .expect(3)
        .mount(&fixture.server)
        .await;
    for selector in [None, Some("release"), Some(QUEUE), Some(SECOND)] {
        let mut args = vec![
            "queue",
            "view",
            "--branch",
            "release/2.0",
            "-R",
            REPO,
            "--json",
            "*",
        ];
        args.extend(selector);
        let result = fixture.run(&args).await?;
        if selector == Some(SECOND) {
            assert_eq!(result.status.code(), Some(1));
        } else {
            assert_eq!(data(&result, 0)?, json!([]));
        }
    }
    Ok(())
}

#[tokio::test]
async fn remove_uses_explicit_uuid_or_detects_destination_and_reports_requested() -> Result<()> {
    let fixture = Fixture::new().await?;
    let entry = format!("{QUEUES}/{QUEUE}/queue/7");
    let args = [
        "queue", "remove", "7", "--queue", QUEUE, "-R", REPO, "--json", "*",
    ];
    let dry_args: Vec<_> = args.iter().copied().chain(["--dry-run"]).collect();
    let plan = data(&fixture.run(&dry_args).await?, 0)?;
    assert_eq!(plan["status"], "planned");
    assert_eq!(plan["actions"][0]["method"], "DELETE");
    assert_eq!(
        plan["actions"][0]["path"],
        entry.trim_start_matches("/2.0/")
    );
    let unconfirmed = fixture.run(&args).await?;
    assert!(!unconfirmed.status.success());
    assert!(String::from_utf8(unconfirmed.stderr)?.contains("--yes"));
    fixture.no_requests().await?;
    Mock::given(method("GET"))
        .and(path("/2.0/repositories/acme/widgets/pullrequests/7"))
        .respond_with(ResponseTemplate::new(200).set_body_json(pull_request("OPEN")))
        .expect(1)
        .mount(&fixture.server)
        .await;
    Mock::given(method("GET"))
        .and(path(QUEUES))
        .and(query_param("target_branch", "main"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"values":[queue(QUEUE,"main")]})),
        )
        .expect(1)
        .mount(&fixture.server)
        .await;
    Mock::given(method("DELETE"))
        .and(path(entry))
        .respond_with(ResponseTemplate::new(202))
        .expect(2)
        .mount(&fixture.server)
        .await;
    let explicit: Vec<_> = args.iter().copied().chain(["--yes"]).collect();
    let contract = schema(&fixture, "remove").await?;
    for command in [
        explicit,
        vec!["queue", "remove", "7", "-R", REPO, "--json", "*", "--yes"],
    ] {
        let result = data(&fixture.run(&command).await?, 0)?;
        assert_eq!(result["status"], "requested");
        assert_eq!(result["dryRun"], false);
        assert!(jsonschema::is_valid(&contract["outputSchema"], &result));
    }
    Ok(())
}

#[tokio::test]
async fn ambiguous_queues_enumerate_candidates_and_never_remove() -> Result<()> {
    let fixture = Fixture::new().await?;
    Mock::given(method("GET"))
        .and(path("/2.0/repositories/acme/widgets/pullrequests/7"))
        .respond_with(ResponseTemplate::new(200).set_body_json(pull_request("OPEN")))
        .expect(1)
        .mount(&fixture.server)
        .await;
    Mock::given(method("GET"))
        .and(path(QUEUES))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "values":[queue(QUEUE,"release-queue"),queue(SECOND,"default-queue")]
        })))
        .expect(2)
        .mount(&fixture.server)
        .await;
    Mock::given(method("DELETE"))
        .respond_with(ResponseTemplate::new(202))
        .expect(0)
        .mount(&fixture.server)
        .await;
    for args in [
        vec!["queue", "view", "-R", REPO],
        vec!["queue", "remove", "7", "-R", REPO, "--yes"],
    ] {
        let result = fixture.run(&args).await?;
        assert_eq!(result.status.code(), Some(1));
        let error = String::from_utf8(result.stderr)?;
        assert!(error.contains(QUEUE) && error.contains(SECOND), "{error}");
    }
    Ok(())
}

#[tokio::test]
async fn add_requires_one_active_destination_queue_before_submitting() -> Result<()> {
    for candidates in [
        json!([]),
        json!([{"uuid": QUEUE, "name": "main", "state": "DRAINING"}]),
        json!([{"uuid": QUEUE, "name": "main", "state": "INACTIVE"}]),
        json!([{"uuid": QUEUE, "name": "main", "state": "NEW_STATE"}]),
        json!([queue(QUEUE, "main"), queue(SECOND, "other")]),
    ] {
        let fixture = Fixture::new().await?;
        Mock::given(method("GET"))
            .and(path(PR))
            .respond_with(ResponseTemplate::new(200).set_body_json(pull_request("OPEN")))
            .expect(1)
            .mount(&fixture.server)
            .await;
        Mock::given(method("GET"))
            .and(path(QUEUES))
            .and(query_param("target_branch", "main"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"values":candidates})))
            .expect(1)
            .mount(&fixture.server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(202))
            .expect(0)
            .mount(&fixture.server)
            .await;
        let result = fixture
            .run(&["queue", "add", "7", "-R", REPO, "--yes"])
            .await?;
        assert_eq!(result.status.code(), Some(1));
        assert!(String::from_utf8(result.stderr)?.contains("merge queue"));
    }
    Ok(())
}

#[tokio::test]
async fn a_mismatched_pull_request_cannot_select_the_queue_for_a_write() -> Result<()> {
    let fixture = Fixture::new().await?;
    let mut other = pull_request("OPEN");
    other["id"] = json!(8);
    Mock::given(method("GET"))
        .and(path(PR))
        .respond_with(ResponseTemplate::new(200).set_body_json(other))
        .expect(2)
        .mount(&fixture.server)
        .await;
    for verb in ["add", "remove"] {
        let result = fixture
            .run(&["queue", verb, "7", "-R", REPO, "--yes"])
            .await?;
        assert_eq!(result.status.code(), Some(1));
        assert!(String::from_utf8(result.stderr)?.contains("different pull request"));
    }
    let requests = fixture.server.received_requests().await.unwrap_or_default();
    assert_eq!(requests.len(), 2);
    Ok(())
}

#[tokio::test]
async fn add_previews_and_submits_the_selected_merge_once() -> Result<()> {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let fixture = Fixture::new().await?;
    let submitted = Arc::new(AtomicBool::new(false));
    let observed = Arc::clone(&submitted);
    Mock::given(method("GET"))
        .and(path(PR))
        .respond_with(move |_: &wiremock::Request| {
            let mut pr = pull_request("OPEN");
            pr["queued"] = json!(observed.load(Ordering::SeqCst));
            ResponseTemplate::new(200).set_body_json(pr)
        })
        .mount(&fixture.server)
        .await;
    Mock::given(method("GET"))
        .and(path(QUEUES))
        .and(query_param("target_branch", "main"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"values":[queue(QUEUE,"main")]})),
        )
        .expect(2)
        .mount(&fixture.server)
        .await;
    let body =
        json!({"close_source_branch":false,"merge_strategy":"rebase_merge","message":"Ready"});
    let task = format!("{PR}/merge/task-status/accepted");
    let location = format!("{}{task}", fixture.server.uri());
    Mock::given(method("POST"))
        .and(path(format!("{PR}/merge")))
        .and(body_json(&body))
        .respond_with(move |_: &wiremock::Request| {
            submitted.store(true, Ordering::SeqCst);
            ResponseTemplate::new(202).insert_header("Location", location.as_str())
        })
        .expect(1)
        .mount(&fixture.server)
        .await;
    Mock::given(method("GET"))
        .and(path(task))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "task_status":"PENDING", "queued_pullrequest":{"rank":1,"status":"QUEUED"}
        })))
        .mount(&fixture.server)
        .await;
    let command = [
        "queue",
        "add",
        "https://bitbucket.org/acme/widgets/pull-requests/7",
        "-R",
        REPO,
        "--strategy",
        "rebase_merge",
        "--message",
        "Ready",
        "--json",
        "*",
    ];
    let mut dry_run = command.to_vec();
    dry_run.push("--dry-run");
    let contract = schema(&fixture, "add").await?;
    assert_eq!(contract["effect"], "remote-write");
    assert_eq!(
        contract["oauthScopes"],
        json!(["repository", "pullrequest:write"])
    );
    assert_eq!(
        contract["apiTokenScopes"],
        json!([
            "read:repository:bitbucket",
            "read:pullrequest:bitbucket",
            "write:pullrequest:bitbucket"
        ])
    );
    let plan = data(&fixture.run(&dry_run).await?, 0)?;
    assert_eq!(plan["operation"], "queue add");
    assert_eq!(plan["actions"][0]["method"], "POST");
    assert_eq!(plan["actions"][0]["body"], body);
    assert!(jsonschema::is_valid(&contract["dryRunOutputSchema"], &plan));
    let result = data(&fixture.run(&command).await?, 0)?;
    assert_eq!(result["state"], "OPEN");
    assert_eq!(result["isInMergeQueue"], true);
    assert_eq!(result["mergeStatus"], "queued");
    assert_eq!(result["number"], 7);
    assert!(jsonschema::is_valid(&contract["outputSchema"], &result));
    Ok(())
}

#[tokio::test]
async fn add_reports_an_immediate_merge_if_queue_configuration_changed() -> Result<()> {
    let fixture = Fixture::new().await?;
    Mock::given(method("GET"))
        .and(path(PR))
        .respond_with(ResponseTemplate::new(200).set_body_json(pull_request("OPEN")))
        .with_priority(1)
        .up_to_n_times(1)
        .mount(&fixture.server)
        .await;
    Mock::given(method("GET"))
        .and(path(PR))
        .respond_with(ResponseTemplate::new(200).set_body_json(pull_request("MERGED")))
        .expect(1)
        .mount(&fixture.server)
        .await;
    Mock::given(method("GET"))
        .and(path(QUEUES))
        .and(query_param("target_branch", "main"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"values":[queue(QUEUE,"main")]})),
        )
        .expect(1)
        .mount(&fixture.server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{PR}/merge")))
        .and(body_json(json!({"close_source_branch":false})))
        .respond_with(ResponseTemplate::new(200).set_body_json(pull_request("MERGED")))
        .expect(1)
        .mount(&fixture.server)
        .await;
    let output = fixture
        .run(&[
            "queue",
            "add",
            "7",
            "-R",
            REPO,
            "--json",
            "mergeStatus,state",
        ])
        .await?;
    let result = data(&output, 0)?;
    assert!(String::from_utf8(output.stderr)?.contains("already merged"));
    assert_eq!(result, json!({"mergeStatus":"merged", "state":"MERGED"}));
    Ok(())
}

#[tokio::test]
async fn remove_by_source_branch_resolves_the_open_pr_and_previews_its_number() -> Result<()> {
    let fixture = Fixture::new().await?;
    Mock::given(method("GET"))
        .and(path("/2.0/repositories/acme/widgets/pullrequests"))
        .and(query_param(
            "q",
            r#"state = "OPEN" AND source.branch.name = "feature/checks""#,
        ))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"values":[pull_request("OPEN")]})),
        )
        .expect(1)
        .mount(&fixture.server)
        .await;
    let plan = data(
        &fixture
            .run(&[
                "queue",
                "remove",
                "feature/checks",
                "--queue",
                QUEUE,
                "-R",
                REPO,
                "--dry-run",
                "--json",
                "*",
            ])
            .await?,
        0,
    )?;
    assert_eq!(
        plan["actions"][0]["path"],
        format!("repositories/acme/widgets/merge-queues/{QUEUE}/queue/7")
    );
    Ok(())
}
