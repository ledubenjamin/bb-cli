use super::{Fixture, data, pull_request};
use anyhow::{Context as _, Result};
use serde_json::{Value, json};
use wiremock::{
    Mock, ResponseTemplate,
    matchers::{method, path},
};

const PR: &str = "/2.0/repositories/acme/widgets/pullrequests/7";
const VIEW: &[&str] = &["pr", "view", "7", "-R", "acme/widgets", "--json"];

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
            "/2.0/repositories/fork/widgets/commit/abc123/statuses".into(),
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

    let pr = data(&fixture.run(&[VIEW, &["*"]].concat()).await?, 0)?;
    assert_eq!(request_count(&fixture).await?, 5);
    assert_eq!(pr["isInMergeQueue"], true);
    assert_eq!(pr["comments"], json!([]));
    assert_eq!(pr["tasks"], json!([]));
    assert_eq!(pr["files"][0]["linesAdded"], 4);
    assert_eq!(pr["checks"][0]["key"], "build");
    for field in ["mergeability", "mergeQueueEntry"] {
        assert_eq!(pr.get(field), Some(&Value::Null), "{field}");
    }
    Ok(())
}
