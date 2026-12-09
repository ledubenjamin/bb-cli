use super::{Fixture, data, pull_request};
use anyhow::{Context as _, Result};
use serde_json::{Value, json};
use std::{process::Output, time::Duration};
use wiremock::{
    Mock, ResponseTemplate,
    matchers::{method, path, query_param},
};

const CHECKS: &str = "/2.0/repositories/acme/widgets/pullrequests/7/mergeability/checks";
const MERGE: &str = "/2.0/repositories/acme/widgets/pullrequests/7/merge";
const COMMAND: &[&str] = &["pr", "mergeable", "7", "-R", "acme/widgets"];

fn check(check_type: &str, status: &str, required: bool, blocking: bool) -> Value {
    json!({"type": check_type, "status": status, "required": required, "blocking": blocking})
}

fn response(checks: &[Value]) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({"values": checks, "size": checks.len()}))
}

async fn mount(fixture: &Fixture, reply: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path(CHECKS))
        .respond_with(reply)
        .expect(1)
        .mount(&fixture.server)
        .await;
}

fn error(output: &Output, exit: i32) -> Result<Value> {
    assert_eq!(output.status.code(), Some(exit));
    assert_eq!(output.stdout, [] as [u8; 0]);
    Ok(serde_json::from_slice::<Value>(&output.stderr)?["error"].clone())
}

#[tokio::test]
async fn offline_discovery_describes_fields_and_destination_read_scope() -> Result<()> {
    let fixture = Fixture::new().await?;
    let schema = data(&fixture.run(&["schema", "pr", "mergeable"]).await?, 0)?;
    let fields = data(&fixture.run(&["pr", "mergeable", "--json"]).await?, 0)?;
    assert_eq!(fields["fields"], schema["jsonFields"]);
    assert_eq!(
        schema["jsonFields"],
        json!([
            "blocking",
            "isQueued",
            "kind",
            "mergeQueue",
            "message",
            "name",
            "observed",
            "reason",
            "required",
            "requirement",
            "status",
            "type",
            "url"
        ])
    );
    assert_eq!(schema["effect"], "read");
    assert_eq!(schema["oauthScopes"], json!(["pullrequest"]));
    assert_eq!(
        schema["apiTokenScopes"],
        json!(["read:pullrequest:bitbucket"])
    );
    assert!(
        schema["scopeNotes"]
            .as_str()
            .context("scope note")?
            .contains("rate limit")
    );
    assert_eq!(schema["outputSchema"]["type"], "array");
    assert_eq!(schema["dryRunOutputSchema"], schema["outputSchema"]);
    fixture.no_requests().await
}

#[tokio::test]
async fn schema_validates_all_check_types() -> Result<()> {
    let fixture = Fixture::new().await?;
    let schema = data(&fixture.run(&["schema", "pr", "mergeable"]).await?, 0)?;
    let mut state = check("pullrequest_state_check", "PASSED", true, false);
    state["state"] = json!("OPEN");
    let mut permission = check("current_user_permission_check", "PASSED", true, false);
    // Unknown additions to a different check type cannot affect queue detection or the output fields.
    permission["queued"] = json!("unrelated");
    permission["message"] = json!({"future":"extension"});
    let mut git = check("git_mergeability_check", "FAILED", true, true);
    git["reason"] = json!("conflicts");
    git["links"] =
        json!({"details":{"href":"https://api.bitbucket.org/example/conflicts"},"other":[]});
    let mut standard = check("standard_merge_check", "FAILED", true, true);
    standard["check"] = json!({"kind":"minimum_approvals"});
    standard["requirement"] = json!({"minimum_approvals":2});
    standard["observed"] = json!({"approval_count":1});
    let mut custom = check("custom_pre_merge_check", "FAILED", false, false);
    custom["check"] = json!({"name":"Policy"});
    custom["message"] = json!("waiting for review");
    let mut on_merge = check("custom_on_merge_check", "SKIPPED", false, false);
    on_merge["check"] = json!({"name":"On merge"});
    let mut queue = check("merge_queue_check", "PASSED", true, false);
    queue["queued"] = json!(false);
    queue["merge_queue"] =
        json!({"type":"merge_queue","uuid":"{queue}","name":"Main","state":"ACTIVE"});
    mount(
        &fixture,
        response(&[state, permission, git, standard, custom, on_merge, queue]),
    )
    .await;

    let rows = data(
        &fixture
            .run(&[
                "pr",
                "mergeable",
                "https://bitbucket.org/acme/widgets/pull-requests/7",
                "--json",
                "*",
            ])
            .await?,
        1,
    )?;
    assert!(jsonschema::is_valid(&schema["outputSchema"], &rows));
    assert_eq!(rows.as_array().context("check array")?.len(), 7);
    assert_eq!(
        rows[0],
        json!({"type":"pullrequest_state_check","status":"PASSED","required":true,"blocking":false,
        "kind":null,"name":null,"reason":null,"requirement":null,"observed":null,"message":null,"url":null,"isQueued":null,"mergeQueue":null})
    );
    assert!(rows[1]["isQueued"].is_null());
    assert!(rows[1]["message"].is_null());
    assert_eq!(rows[2]["reason"], "conflicts");
    assert_eq!(
        rows[2]["url"],
        "https://api.bitbucket.org/example/conflicts"
    );
    assert_eq!(rows[3]["kind"], "minimum_approvals");
    assert_eq!(rows[3]["requirement"], json!({"minimum_approvals":2}));
    assert_eq!(rows[3]["observed"], json!({"approval_count":1}));
    assert_eq!(rows[4]["name"], "Policy");
    assert_eq!(rows[4]["message"], "waiting for review");
    assert_eq!(rows[5]["name"], "On merge");
    assert!(rows[5]["message"].is_null());
    assert_eq!(rows[6]["isQueued"], false);
    assert_eq!(
        rows[6]["mergeQueue"],
        json!({"uuid":"{queue}","name":"Main","state":"ACTIVE"})
    );
    let requests = fixture
        .server
        .received_requests()
        .await
        .context("requests")?;
    assert_eq!(requests.len(), 1);
    assert!(requests[0].url.query().is_none());
    Ok(())
}

#[tokio::test]
async fn queue_blocker_and_uncertainty_have_distinct_priority() -> Result<()> {
    let blocked = check("current_user_permission_check", "FAILED", true, true);
    let unknown = check("git_mergeability_check", "UNKNOWN", true, false);
    let mut queued_state = check("pullrequest_state_check", "FAILED", true, true);
    queued_state["state"] = json!("OPEN");
    let mut queued = check("merge_queue_check", "PENDING", true, true);
    queued["queued"] = json!(true);
    let mut draft = queued_state.clone();
    draft["state"] = json!("DRAFT");
    let mut future = check("new_check", "FUTURE_STATUS", true, true);
    future["links"] = json!(["a future format"]);
    future["check"] = json!(42);
    for (checks, code, queued_row) in [
        (
            vec![check("standard_merge_check", "FAILED", false, false)],
            0,
            None,
        ),
        (
            vec![check("custom_on_merge_check", "UNKNOWN", false, false)],
            0,
            None,
        ),
        (vec![unknown.clone()], 8, None),
        (vec![future], 8, None),
        (vec![], 8, None),
        (vec![draft], 1, None),
        (vec![blocked.clone(), unknown], 1, None),
        (vec![queued_state], 8, Some(0)),
        (vec![blocked, queued], 8, Some(1)),
    ] {
        let fixture = Fixture::new().await?;
        mount(&fixture, response(&checks)).await;
        let rows = data(
            &fixture
                .run(&[COMMAND, &["--json", "type,status,isQueued"]].concat())
                .await?,
            code,
        )?;
        assert_eq!(rows.as_array().context("array")?.len(), checks.len());
        for (index, native) in checks.iter().enumerate() {
            assert_eq!(rows[index]["type"], native["type"]);
            assert_eq!(rows[index]["status"], native["status"]);
        }
        if let Some(index) = queued_row {
            assert_eq!(rows[index]["isQueued"], true);
        }
    }
    Ok(())
}

#[tokio::test]
async fn filtered_branch_read_uses_only_destination_pr_resources() -> Result<()> {
    let fixture = Fixture::new().await?;
    let mut pr = pull_request("OPEN");
    pr["source"]["repository"]["full_name"] = json!("fork/private-source");
    Mock::given(method("GET"))
        .and(path("/2.0/repositories/acme/widgets/pullrequests"))
        .and(query_param(
            "q",
            r#"state = "OPEN" AND source.branch.name = "feature/checks""#,
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"values":[pr]})))
        .expect(1)
        .mount(&fixture.server)
        .await;
    Mock::given(method("GET"))
        .and(path(CHECKS))
        .and(query_param(
            "q",
            r#"type!="git_mergeability_check" AND check.kind!="maximum_commits_behind""#,
        ))
        .respond_with(response(&[check(
            "current_user_permission_check",
            "PASSED",
            true,
            false,
        )]))
        .expect(1)
        .mount(&fixture.server)
        .await;
    let output = fixture
        .run(&[
            "pr",
            "mergeable",
            "feature/checks",
            "-R",
            "acme/widgets",
            "--skip-expensive-checks",
        ])
        .await?;
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8(output.stdout)?;
    assert!(text.contains("Partial evaluation"));
    assert!(text.contains("current_user_permission_check"));
    assert_eq!(
        fixture
            .server
            .received_requests()
            .await
            .context("requests")?
            .len(),
        2
    );
    Ok(())
}

#[tokio::test]
async fn watch_waits_through_a_blocker_and_fail_fast_stops_on_one() -> Result<()> {
    let blocked = check("current_user_permission_check", "FAILED", true, true);
    let passed = check("current_user_permission_check", "PASSED", true, false);
    for fail_fast in [true, false] {
        let fixture = Fixture::new().await?;
        Mock::given(method("GET"))
            .and(path(CHECKS))
            .respond_with(response(std::slice::from_ref(&blocked)))
            .up_to_n_times(1)
            .expect(1)
            .mount(&fixture.server)
            .await;
        if !fail_fast {
            mount(&fixture, response(std::slice::from_ref(&passed))).await;
        }
        let mut args = [
            COMMAND,
            &[
                "--watch",
                "--timeout",
                "5",
                "--interval",
                "1",
                "--json",
                "status",
            ],
        ]
        .concat();
        if fail_fast {
            args.push("--fail-fast");
        }
        let rows = data(&fixture.run(&args).await?, i32::from(fail_fast))?;
        assert_eq!(
            rows,
            json!([{"status": if fail_fast {"FAILED"} else {"PASSED"}}])
        );
    }
    Ok(())
}

#[tokio::test]
async fn fail_fast_waits_for_queued_and_undetermined_checks() -> Result<()> {
    let fixture = Fixture::new().await?;
    let mut queued = check("pullrequest_state_check", "FAILED", true, true);
    queued["state"] = json!("OPEN");
    for checks in [
        vec![queued],
        vec![
            check("git_mergeability_check", "UNKNOWN", true, false),
            check("custom_pre_merge_check", "FAILED", false, false),
        ],
        vec![check("git_mergeability_check", "PASSED", true, false)],
    ] {
        Mock::given(method("GET"))
            .and(path(CHECKS))
            .respond_with(response(&checks))
            .up_to_n_times(1)
            .expect(1)
            .mount(&fixture.server)
            .await;
    }
    let rows = data(
        &fixture
            .run(
                &[
                    COMMAND,
                    &[
                        "--watch",
                        "--interval",
                        "1",
                        "--timeout",
                        "0",
                        "--fail-fast",
                        "--json",
                        "status",
                    ],
                ]
                .concat(),
            )
            .await?,
        0,
    )?;
    assert_eq!(rows, json!([{"status":"PASSED"}]));
    Ok(())
}

#[tokio::test]
async fn pr_checks_still_reads_the_fork_head_build_statuses() -> Result<()> {
    let fixture = Fixture::new().await?;
    let mut pr = pull_request("OPEN");
    pr["source"]["repository"]["full_name"] = json!("fork/widgets");
    Mock::given(method("GET"))
        .and(path("/2.0/repositories/acme/widgets/pullrequests/7"))
        .respond_with(ResponseTemplate::new(200).set_body_json(pr))
        .expect(1)
        .mount(&fixture.server)
        .await;
    Mock::given(method("GET"))
        .and(path(
            "/2.0/repositories/fork/widgets/commit/abc123/statuses",
        ))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"values":[{"key":"ci","state":"SUCCESSFUL"}]})),
        )
        .expect(1)
        .mount(&fixture.server)
        .await;
    let rows = data(
        &fixture
            .run(&[
                "pr",
                "checks",
                "7",
                "-R",
                "acme/widgets",
                "--json",
                "key,state",
            ])
            .await?,
        0,
    )?;
    assert_eq!(rows, json!([{"key":"ci","state":"SUCCESSFUL"}]));
    assert_eq!(
        fixture
            .server
            .received_requests()
            .await
            .context("requests")?
            .len(),
        2
    );
    Ok(())
}

#[tokio::test]
async fn watch_timeout_returns_the_last_complete_assessment() -> Result<()> {
    for (status, delay, code) in [("FAILED", 0, 1), ("PENDING", 0, 8), ("PASSED", 3, 8)] {
        let fixture = Fixture::new().await?;
        mount(
            &fixture,
            response(&[check("git_mergeability_check", status, true, true)])
                .set_delay(Duration::from_secs(delay)),
        )
        .await;
        let rows = data(
            &fixture
                .run(&[COMMAND, &["--watch", "--timeout", "1", "--json", "status"]].concat())
                .await?,
            code,
        )?;
        assert_eq!(
            rows,
            if delay > 0 {
                json!([])
            } else {
                json!([{"status":status}])
            }
        );
    }
    Ok(())
}

#[tokio::test]
async fn http_and_decode_errors_take_precedence_over_check_results() -> Result<()> {
    for (reply, code) in [
        (
            ResponseTemplate::new(429).insert_header("Retry-After", "90"),
            "rate_limited",
        ),
        (ResponseTemplate::new(500), "api_error"),
        (
            ResponseTemplate::new(200).set_body_json(json!({})),
            "api_error",
        ),
        (
            ResponseTemplate::new(200)
                .set_body_json(json!({"values":[{"type":"new_check","status":"PASSED"}]})),
            "api_error",
        ),
    ] {
        let fixture = Fixture::new().await?;
        Mock::given(method("GET"))
            .and(path(CHECKS))
            .respond_with(response(&[check(
                "git_mergeability_check",
                "FAILED",
                true,
                true,
            )]))
            .up_to_n_times(1)
            .expect(1)
            .mount(&fixture.server)
            .await;
        mount(&fixture, reply).await;
        let output = fixture
            .run(
                &[
                    COMMAND,
                    &[
                        "--watch",
                        "--interval",
                        "1",
                        "--timeout",
                        "10",
                        "--json",
                        "*",
                    ],
                ]
                .concat(),
            )
            .await?;
        assert_eq!(error(&output, 1)?["code"], code);
    }
    Ok(())
}

#[tokio::test]
async fn refused_merge_preserves_its_original_error_and_lists_only_current_blockers() -> Result<()>
{
    let mut standard = check("standard_merge_check", "FAILED", true, true);
    standard["check"] = json!({"kind":"minimum_approvals"});
    let mut advisory = check("custom_pre_merge_check", "FAILED", false, false);
    advisory["check"] = json!({"name":"advisory policy"});
    for (status, reply, blockers) in [
        (403, response(&[standard, advisory]), true),
        (400, ResponseTemplate::new(500), false),
        (409, response(&[]), false),
        (409, response(&[]).set_delay(Duration::from_secs(20)), false),
        (
            422,
            ResponseTemplate::new(429).insert_header("Retry-After", "90"),
            false,
        ),
    ] {
        let fixture = Fixture::new().await?;
        Mock::given(method("POST"))
            .and(path(MERGE))
            .respond_with(
                ResponseTemplate::new(status)
                    .set_body_json(json!({"error":{"message":"merge refused"}})),
            )
            .expect(1)
            .mount(&fixture.server)
            .await;
        mount(&fixture, reply).await;
        let failure = error(
            &fixture
                .run(&["pr", "merge", "7", "-R", "acme/widgets", "--json", "number"])
                .await?,
            1,
        )?;
        assert_eq!(
            failure["code"],
            if status == 403 {
                "permission_denied"
            } else {
                "api_error"
            }
        );
        let original = format!("Bitbucket returned {status}: merge refused");
        if blockers {
            let message = failure["message"].as_str().context("message")?;
            assert!(message.contains(&original));
            assert!(message.contains("minimum_approvals"));
            assert!(!message.contains("advisory policy"));
        } else {
            assert_eq!(failure["message"], original);
        }
    }
    Ok(())
}

#[tokio::test]
async fn refused_merge_task_keeps_its_error_and_includes_the_git_blocker() -> Result<()> {
    let fixture = Fixture::new().await?;
    Mock::given(method("POST"))
        .and(path(MERGE))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"task_id":"job"})))
        .expect(1)
        .mount(&fixture.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{MERGE}/task-status/job")))
        .respond_with(
            ResponseTemplate::new(409).set_body_json(json!({"error":{"message":"refs changed"}})),
        )
        .expect(1)
        .mount(&fixture.server)
        .await;
    let mut git = check("git_mergeability_check", "FAILED", true, true);
    git["reason"] = json!("conflicts");
    mount(&fixture, response(&[git])).await;
    let failure = error(
        &fixture
            .run(&["pr", "merge", "7", "-R", "acme/widgets", "--json", "number"])
            .await?,
        1,
    )?;
    assert_eq!(failure["code"], "api_error");
    let message = failure["message"].as_str().context("message")?;
    assert!(message.contains("Bitbucket returned 409: refs changed"));
    assert!(message.contains("conflicts"));
    Ok(())
}

#[tokio::test]
async fn human_rows_distinguish_optional_passes_and_advisories_and_escape_messages() -> Result<()> {
    let fixture = Fixture::new().await?;
    let mut advisory = check("custom_pre_merge_check", "FAILED", false, false);
    advisory["check"] = json!({"name":"Policy"});
    advisory["message"] = json!("review\nneeded");
    mount(
        &fixture,
        response(&[
            check("current_user_permission_check", "PASSED", false, false),
            advisory,
        ]),
    )
    .await;
    let output = fixture.run(COMMAND).await?;
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(output.stdout)?,
        "PASSED\toptional\tcurrent_user_permission_check\nFAILED\tadvisory\tPolicy  review\\nneeded\n"
    );
    Ok(())
}
