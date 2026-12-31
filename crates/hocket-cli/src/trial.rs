//! Applying a trial always requires a separate local review in a terminal.
//! There is deliberately no matching MCP write tool.
use hocket_core::workspace::trials::Review;
use reqwest::{Client, Url};
use serde_json::{json, Value};
use std::io::{self, IsTerminal, Write};
use std::time::Duration;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn endpoint(base: &str) -> Result<Url> {
    let url = Url::parse(base)?;
    if url.scheme() != "http"
        || !matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("apply-trial requires a loopback server such as http://127.0.0.1:8787".into());
    }
    Ok(url.join("mcp")?)
}

async fn review(
    client: &Client,
    url: &Url,
    id: &str,
    revision: &str,
    task_id: &str,
) -> Result<Review> {
    let body: Value = client
        .post(url.clone())
        .json(&json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"hocket_review_trial","arguments":{
                "id":id,"revision":revision,"task_id":task_id
            }}
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let text = body
        .pointer("/result/content/0/text")
        .and_then(Value::as_str)
        .ok_or("missing trial review. Check that MCP and workspaces are enabled")?;
    if body["result"]["isError"] != false {
        return Err(format!("review rejected: {text:?}").into());
    }
    let review: Review = serde_json::from_str(text)?;
    if review.trial.id != id
        || review.trial.revision != revision
        || review.task_id != task_id
        || review.trial.origin.source_revision.is_none()
    {
        return Err("unexpected trial or verification binding".into());
    }
    Ok(review)
}

pub(super) async fn apply(base: &str, id: &str, revision: &str, task: &str) -> Result<()> {
    let url = endpoint(base)?;
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err("apply-trial requires an interactive terminal".into());
    }
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()?;
    let checked = review(&client, &url, id, revision, task).await?;
    let cwd = std::env::current_dir()?.canonicalize()?;
    if cwd != checked.trial.origin.repo {
        return Err("run apply-trial at the original checkout root".into());
    }
    println!(
        "Checkout: {cwd:?}\nTrial: {id} at {revision}\nCheck {task}: {:?}",
        checked.command
    );
    // Escape terminal controls from patch data before displaying it.
    let mut display = String::with_capacity(checked.diff.len());
    for c in checked.diff.chars() {
        if c.is_control() && !matches!(c, '\n' | '\t') {
            display.extend(c.escape_default());
        } else {
            display.push(c);
        }
    }
    print!("{display}\nType the full revision {revision} to apply without staging: ");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    if answer.trim() != revision {
        return Err("approval declined".into());
    }
    if checked != review(&client, &url, id, revision, task).await? {
        return Err("trial changed during review".into());
    }
    checked.apply(&cwd)?;
    println!("Applied {revision}. The Git index is unchanged.");
    Ok(())
}

#[test]
fn apply_uses_only_the_local_daemon() {
    assert!(endpoint("http://127.0.0.1:8787").is_ok());
    assert!(endpoint("http://[::1]:8787").is_ok());
    for bad in [
        "https://example.com",
        "http://user@127.0.0.1",
        "http://127.0.0.1/prefix",
    ] {
        assert!(endpoint(bad).is_err());
    }
}
