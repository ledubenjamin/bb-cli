use super::{Fixture, data, pull_request};
use anyhow::Result;
use serde_json::{Value, json};
use wiremock::{
    Mock, ResponseTemplate,
    matchers::{method, path, query_param, query_param_is_missing},
};

const QUEUES: &str = "/2.0/repositories/acme/widgets/merge-queues";
const QUEUE: &str = "4a8ad655-a077-44a9-b136-c87a25f25674";
const SECOND: &str = "9197b49e-2341-472e-b8ba-195bd1c0cd74";
const REPO: &str = "acme/widgets";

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
                    "pipeline":{"build_number":18}, "queued_on":"2026-11-01T04:00:00Z"},
                {"rank": 2, "status":"QUEUED", "pullrequest":{"id":43}}
            ]
        })))
        .expect(4)
        .mount(&fixture.server)
        .await;
    let contract = schema(&fixture, "view").await?;
    for selector in [Some(QUEUE), Some("main queue"), None] {
        let mut args = vec!["queue", "view", "-R", REPO, "--json", "*"];
        args.extend(selector);
        let result = data(&fixture.run(&args).await?, 0)?;
        assert_eq!(
            result[0]["pullRequest"],
            json!({"number":42,"title":"Fix tests"})
        );
        assert_eq!(result[0]["run"]["number"], 18);
        assert_eq!(result[0]["queuedAt"], "2026-11-01T04:00:00Z");
        assert!(result[1]["run"].is_null());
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
