use super::{Fixture, data, pull_request};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::process::Output;
use std::time::Duration;
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const PR: &str = "/2.0/repositories/acme/widgets/pullrequests/7";
const MERGE: &str = "/2.0/repositories/acme/widgets/pullrequests/7/merge";
const TASK: &str = "/2.0/repositories/acme/widgets/pullrequests/7/merge/task-status/abc";
const ARGS: [&str; 5] = ["pr", "merge", "7", "-R", "acme/widgets"];

async fn submit(fixture: &Fixture, response: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(path(MERGE))
        .and(header("Authorization", "Bearer fixture-token"))
        .respond_with(response)
        .expect(1)
        .mount(&fixture.server)
        .await;
}

async fn run(fixture: &Fixture, options: &[&str]) -> Result<Output> {
    fixture.run(&[&ARGS[..], options].concat()).await
}

fn location() -> ResponseTemplate {
    ResponseTemplate::new(202).insert_header("Location", TASK)
}

fn queued() -> Value {
    json!({"task_status":"PENDING","queued_pullrequest":{
        "status":"PROCESSING","rank":1,"pipeline":{"uuid":"{build}"},
        "pullrequest":{"id":7,"title":"Improve checks"}
    }})
}

async fn status(fixture: &Fixture, response: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path(TASK))
        .respond_with(response)
        .expect(1)
        .mount(&fixture.server)
        .await;
}

async fn current_pr(fixture: &Fixture, response: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path(PR))
        .respond_with(response)
        .expect(1)
        .mount(&fixture.server)
        .await;
}

fn failure(output: &Output, code: i32) -> Result<Value> {
    assert_eq!(output.status.code(), Some(code));
    assert_eq!(output.stdout, [] as [u8; 0]);
    Ok(serde_json::from_slice(&output.stderr)?)
}

#[tokio::test]
async fn header_only_merge_tracks_queue_then_verifies_the_pr() -> Result<()> {
    let fixture = Fixture::new().await?;
    submit(
        &fixture,
        ResponseTemplate::new(202).insert_header("Location", "merge/task-status/abc?cursor=one"),
    )
    .await;
    Mock::given(method("GET"))
        .and(path(TASK))
        .and(query_param("cursor", "one"))
        .respond_with(ResponseTemplate::new(200).set_body_json(queued()))
        .up_to_n_times(1)
        .expect(1)
        .mount(&fixture.server)
        .await;
    Mock::given(method("GET"))
        .and(path(TASK))
        .and(query_param("cursor", "one"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "task_status":"SUCCESS","merge_result":{"id":7,"state":"MERGED"}
        })))
        .expect(1)
        .mount(&fixture.server)
        .await;
    current_pr(
        &fixture,
        ResponseTemplate::new(200).set_body_json(pull_request("MERGED")),
    )
    .await;
    let result = data(&run(&fixture, &["--json", "*"]).await?, 0)?;
    assert_eq!(result["mergeStatus"], "merged");
    assert_eq!(result["state"], "MERGED");
    assert_eq!(result["headRefName"], "feature/checks");
    assert_eq!(result["isInMergeQueue"], false);
    assert!(result["queueRank"].is_null());
    let schema = data(&fixture.run(&["schema", "pr", "merge"]).await?, 0)?;
    assert!(jsonschema::is_valid(&schema["outputSchema"], &result));
    Ok(())
}

#[tokio::test]
async fn merge_deadline_reports_partial_queue_entry_on_stdout() -> Result<()> {
    let fixture = Fixture::new().await?;
    submit(&fixture, location()).await;
    status(&fixture, ResponseTemplate::new(200).set_body_json(queued())).await;
    let output = run(&fixture, &["--timeout", "1", "--json", "*"]).await?;
    assert_eq!(output.stderr, [] as [u8; 0]);
    let value = data(&output, 8)?;
    assert_eq!(
        value,
        json!({"number":7,"state":"OPEN","nativeState":"OPEN",
        "isInMergeQueue":true,"title":"Improve checks","mergeStatus":"queued",
        "queueRank":1,"queueStatus":"PROCESSING"})
    );
    let schema = data(&fixture.run(&["schema", "pr", "merge"]).await?, 0)?;
    assert!(
        jsonschema::is_valid(&schema["outputSchema"], &value),
        "{schema}"
    );
    Ok(())
}

#[tokio::test]
async fn merge_deadline_shows_rank_and_status_in_text() -> Result<()> {
    let fixture = Fixture::new().await?;
    submit(&fixture, location()).await;
    status(
        &fixture,
        ResponseTemplate::new(200).set_body_json(json!({
            "task_status":"PENDING","queued_pullrequest":{"rank":2,"status":"FUTURE_STATUS"}
        })),
    )
    .await;
    let output = run(&fixture, &["--timeout", "1"]).await?;
    assert_eq!(output.status.code(), Some(8));
    let text = String::from_utf8(output.stdout)?;
    for field in ["OPEN", "queued", "rank 2", "FUTURE_STATUS"] {
        assert!(text.contains(field), "{text}");
    }
    Ok(())
}

#[tokio::test]
async fn departed_merge_reports_the_bitbucket_message_and_redacts_the_token() -> Result<()> {
    for http_status in [200, 409] {
        let fixture = Fixture::new().await?;
        submit(&fixture, location()).await;
        Mock::given(method("GET"))
            .and(path(TASK))
            .respond_with(ResponseTemplate::new(200).set_body_json(queued()))
            .up_to_n_times(1)
            .expect(1)
            .mount(&fixture.server)
            .await;
        status(
            &fixture,
            ResponseTemplate::new(http_status).set_body_json(json!({
                "type":"error","error":{"message":"Removed after **new commits** by fixture-token"}
            })),
        )
        .await;
        let error = failure(&run(&fixture, &["--json", "*"]).await?, 1)?;
        let message = error["error"]["message"]
            .as_str()
            .context("missing error")?;
        assert!(
            message.contains("Removed after **new commits** by [REDACTED]"),
            "{error}"
        );
        assert!(!message.contains("fixture-token"));
    }
    Ok(())
}

#[tokio::test]
async fn merge_no_wait_distinguishes_confirmed_queue_from_acceptance() -> Result<()> {
    for (queued, expected) in [(true, "queued"), (false, "accepted")] {
        let fixture = Fixture::new().await?;
        submit(&fixture, location()).await;
        current_pr(
            &fixture,
            ResponseTemplate::new(200).set_body_json(json!({
                "id":7, "state":"OPEN", "queued":queued
            })),
        )
        .await;
        let output = run(
            &fixture,
            &[
                "--no-wait",
                "--json",
                "number,state,isInMergeQueue,mergeStatus",
            ],
        )
        .await?;
        assert_eq!(
            data(&output, 0)?,
            json!({"number":7,"state":"OPEN","isInMergeQueue":queued,"mergeStatus":expected})
        );
        assert_eq!(
            fixture
                .server
                .received_requests()
                .await
                .context("requests missing")?
                .len(),
            2
        );
    }
    let foreign = MockServer::start().await;
    for unavailable in [
        ResponseTemplate::new(403),
        ResponseTemplate::new(200).set_body_string("invalid snapshot"),
        ResponseTemplate::new(200).set_body_json(json!({"id":8,"state":"MERGED","queued":true})),
        ResponseTemplate::new(302).insert_header("Location", foreign.uri().as_str()),
    ] {
        let fixture = Fixture::new().await?;
        submit(&fixture, location()).await;
        current_pr(&fixture, unavailable).await;
        assert_eq!(
            data(
                &run(
                    &fixture,
                    &[
                        "--no-wait",
                        "--json",
                        "number,state,mergeStatus,isInMergeQueue"
                    ]
                )
                .await?,
                0
            )?,
            json!({"number":7,"state":null,"mergeStatus":"accepted","isInMergeQueue":null})
        );
    }
    assert!(
        foreign
            .received_requests()
            .await
            .context("requests missing")?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn merge_verification_requires_the_requested_merged_pr() -> Result<()> {
    for (response, no_wait, state, id, exit) in [
        (200, false, "MERGED", 7, 0),
        (200, true, "OPEN", 7, 1),
        (202, false, "OPEN", 7, 1),
        (202, false, "MERGED", 8, 1),
    ] {
        let fixture = Fixture::new().await?;
        submit(
            &fixture,
            ResponseTemplate::new(response)
                .insert_header("Location", TASK)
                .set_body_json(json!({"id":7,"state":"MERGED","task_id":"ignored"})),
        )
        .await;
        if response == 202 {
            status(
                &fixture,
                ResponseTemplate::new(200).set_body_json(json!({
                    "task_status":"SUCCESS","merge_result":{"id":7,"state":"MERGED"}
                })),
            )
            .await;
        }
        current_pr(
            &fixture,
            ResponseTemplate::new(200).set_body_json(json!({"id":id,"state":state})),
        )
        .await;
        let mut options = vec!["--json", "number,state"];
        if no_wait {
            options.push("--no-wait");
        }
        let output = run(&fixture, &options).await?;
        if exit == 0 {
            assert_eq!(data(&output, exit)?, json!({"number":7,"state":"MERGED"}));
        } else {
            failure(&output, exit)?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn merge_rejects_foreign_or_unversioned_location_and_redirects() -> Result<()> {
    let other = MockServer::start().await;
    for is_redirect in [false, true] {
        for location in [
            format!("{}/2.0/foreign", other.uri()),
            "/outside".into(),
            other.uri().replacen("http:", "", 1) + "/2.0/foreign",
        ] {
            let fixture = Fixture::new().await?;
            if is_redirect {
                submit(&fixture, self::location()).await;
                status(
                    &fixture,
                    ResponseTemplate::new(302).insert_header("Location", location.as_str()),
                )
                .await;
            } else {
                submit(
                    &fixture,
                    ResponseTemplate::new(202)
                        .insert_header("Location", location.as_str())
                        .set_body_json(json!({"task_id":"unused"})),
                )
                .await;
            }
            let options = if is_redirect {
                vec!["--json", "*"]
            } else {
                vec!["--no-wait", "--json", "*"]
            };
            let error = failure(&run(&fixture, &options).await?, 1)?;
            assert_eq!(error["error"]["code"], "api_error");
            let message = error["error"]["message"].as_str().context("message")?;
            for expected in ["accepted", "origin or version", "before retrying"] {
                assert!(message.contains(expected), "{message}");
            }
            assert_eq!(
                fixture
                    .server
                    .received_requests()
                    .await
                    .context("requests missing")?
                    .len(),
                if is_redirect { 2 } else { 1 }
            );
        }
    }
    assert!(
        other
            .received_requests()
            .await
            .context("requests missing")?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn merge_post_is_never_retried_or_redirected() -> Result<()> {
    for code in [307, 429, 503] {
        let fixture = Fixture::new().await?;
        submit(
            &fixture,
            ResponseTemplate::new(code)
                .insert_header("Location", MERGE)
                .insert_header("Retry-After", "0"),
        )
        .await;
        failure(&run(&fixture, &["--json", "*"]).await?, 1)?;
    }
    Ok(())
}

#[tokio::test]
async fn merge_final_verification_observes_the_deadline() -> Result<()> {
    let fixture = Fixture::new().await?;
    submit(&fixture, location()).await;
    status(
        &fixture,
        ResponseTemplate::new(200).set_body_json(json!({"task_status":"SUCCESS"})),
    )
    .await;
    current_pr(
        &fixture,
        ResponseTemplate::new(200)
            .set_delay(Duration::from_secs(4))
            .set_body_json(pull_request("MERGED")),
    )
    .await;
    let error = failure(&run(&fixture, &["--timeout", "1", "--json", "*"]).await?, 8)?;
    assert_eq!(error["error"]["code"], "pending");
    Ok(())
}

#[tokio::test]
async fn untracked_merge_observes_the_pr_leaving_the_queue() -> Result<()> {
    let fixture = Fixture::new().await?;
    submit(&fixture, ResponseTemplate::new(202)).await;
    Mock::given(method("GET"))
        .and(path(PR))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id":7,"state":"OPEN","queued":true
        })))
        .up_to_n_times(1)
        .expect(1)
        .mount(&fixture.server)
        .await;
    current_pr(
        &fixture,
        ResponseTemplate::new(200).set_body_json(json!({
            "id":7,"state":"OPEN","queued":false,"reason":"A newer commit was pushed"
        })),
    )
    .await;
    let error = failure(&run(&fixture, &["--timeout", "5", "--json", "*"]).await?, 1)?;
    assert!(
        error["error"]["message"]
            .as_str()
            .context("message")?
            .contains("A newer commit was pushed")
    );
    Ok(())
}

#[tokio::test]
async fn accepted_merge_observes_the_pr_when_the_legacy_body_is_unusable() -> Result<()> {
    for (body, no_wait) in [
        ("<html>accepted</html>", true),
        (r#"{"task_id":123}"#, false),
    ] {
        let fixture = Fixture::new().await?;
        submit(&fixture, ResponseTemplate::new(202).set_body_string(body)).await;
        let state = if no_wait { "OPEN" } else { "MERGED" };
        current_pr(
            &fixture,
            ResponseTemplate::new(200).set_body_json(json!({"id":7,"state":state})),
        )
        .await;
        let mut options = vec!["--json", "number,state,mergeStatus"];
        if no_wait {
            options.push("--no-wait");
        }
        assert_eq!(
            data(&run(&fixture, &options).await?, 0)?,
            json!({
                "number":7,"state":state,"mergeStatus":if no_wait {"accepted"} else {"merged"}
            })
        );
    }
    Ok(())
}

#[tokio::test]
async fn untracked_merge_confirms_an_open_unqueued_pr_before_reporting_removal() -> Result<()> {
    for (state, exit) in [("MERGED", 0), ("OPEN", 1)] {
        let fixture = Fixture::new().await?;
        submit(&fixture, ResponseTemplate::new(202)).await;
        for queued in [true, false] {
            Mock::given(method("GET"))
                .and(path(PR))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({"id":7,"state":"OPEN","queued":queued})),
                )
                .up_to_n_times(1)
                .expect(1)
                .mount(&fixture.server)
                .await;
        }
        current_pr(
            &fixture,
            ResponseTemplate::new(200).set_body_json(json!({"id":7,"state":state,"queued":false})),
        )
        .await;
        let output = run(&fixture, &["--timeout", "10", "--json", "state"]).await?;
        if exit == 0 {
            assert_eq!(data(&output, exit)?, json!({"state":"MERGED"}));
        } else {
            failure(&output, exit)?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn ordinary_pending_merge_keeps_the_pending_error_contract() -> Result<()> {
    let fixture = Fixture::new().await?;
    submit(&fixture, location()).await;
    status(
        &fixture,
        ResponseTemplate::new(200).set_body_json(json!({"task_status":"PENDING"})),
    )
    .await;
    let error = failure(&run(&fixture, &["--timeout", "1", "--json", "*"]).await?, 8)?;
    assert_eq!(error["error"]["code"], "pending");
    Ok(())
}

#[tokio::test]
async fn merge_discovery_dry_run_and_pr_queue_field_match_their_schemas() -> Result<()> {
    let fixture = Fixture::new().await?;
    let fields = data(&run(&fixture, &["--json"]).await?, 0)?;
    for field in ["isInMergeQueue", "queueRank", "queueStatus", "mergeStatus"] {
        assert!(
            fields["fields"]
                .as_array()
                .context("fields")?
                .contains(&json!(field))
        );
    }
    let plan = data(
        &run(&fixture, &["--no-wait", "--dry-run", "--json", "*"]).await?,
        0,
    )?;
    assert_eq!(plan["actions"].as_array().context("actions")?.len(), 1);
    assert_eq!(plan["actions"][0]["method"], "POST");
    fixture.no_requests().await?;
    let mut pr = pull_request("OPEN");
    pr["queued"] = json!(true);
    current_pr(&fixture, ResponseTemplate::new(200).set_body_json(pr)).await;
    let view = fixture
        .run(&[
            "pr",
            "view",
            "7",
            "-R",
            "acme/widgets",
            "--json",
            "number,isInMergeQueue",
        ])
        .await?;
    assert_eq!(data(&view, 0)?, json!({"number":7,"isInMergeQueue":true}));
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn interrupt_during_an_accepted_merge_exits_without_another_post() -> Result<()> {
    let fixture = Fixture::new().await?;
    submit(&fixture, location()).await;
    status(
        &fixture,
        ResponseTemplate::new(200)
            .set_delay(Duration::from_secs(10))
            .set_body_json(queued()),
    )
    .await;
    let child = fixture
        .command(&[&ARGS[..], &["--timeout", "0", "--json", "*"]].concat())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    let pid = child.id().context("missing child PID")?;
    tokio::time::timeout(Duration::from_secs(5), async {
        while fixture
            .server
            .received_requests()
            .await
            .is_none_or(|requests| requests.len() < 2)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    assert!(
        tokio::process::Command::new("kill")
            .args(["-INT", &pid.to_string()])
            .status()
            .await?
            .success()
    );
    let output = tokio::time::timeout(Duration::from_secs(3), child.wait_with_output()).await??;
    assert_eq!(failure(&output, 2)?["error"]["code"], "cancelled");
    Ok(())
}
