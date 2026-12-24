//! Claude Code runs against a fake `claude`.

mod common;

use std::time::{Duration, Instant};

use common::{Fake, RECORD, events, result, task, wait_gone};
use hyperbox_ai::{AiBackend, AiError, Event, FailKind, RetryReason, SignIn, driver};
use serde_json::json;

const ANSWER: &str = r#"{"type":"result","subtype":"success","is_error":false,"result":"","structured_output":{"name":"Lina","html":"<p>Lina</p>"}}"#;

/// `lines` printed with printf, each on its own line.
fn print(lines: &[&str]) -> String {
    lines
        .iter()
        .map(|line| format!("printf '%s\\n' '{line}'\n"))
        .collect()
}

#[tokio::test]
async fn success_streams_and_answers() {
    let fake = Fake::new();
    let body = format!(
        "{RECORD}{}",
        print(&[
            r#"{"type":"system","subtype":"init","model":"claude-test-1"}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"name\":"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"\"Lina\"}"}}}"#,
            r#"{"type":"assistant","message":{"content":[]}}"#,
            ANSWER,
        ])
    );
    fake.backend("claude", &body);
    let mut task = task();
    task.model = Some("haiku".into());
    let all = events(driver(AiBackend::ClaudeCode, fake.env()).run(task)).await;
    assert_eq!(all[0], Event::Started);
    assert!(all.contains(&Event::Delta("{\"name\":".into())), "{all:?}");
    assert!(all.contains(&Event::Delta("\"Lina\"}".into())));
    let answer = result(&all).as_ref().expect("an answer");
    assert_eq!(answer.value, json!({"name": "Lina", "html": "<p>Lina</p>"}));
    assert_eq!(answer.model.as_deref(), Some("claude-test-1"));

    // The prompt went on stdin, never on the command line.
    assert_eq!(fake.read("stdin"), "PRIVATE-PROMPT Lina Haddad, designer");
    let args = fake.args();
    assert!(!args.iter().any(|a| a.contains("PRIVATE-PROMPT")));
    for flag in [
        "-p",
        "--strict-mcp-config",
        "--no-session-persistence",
        "--disable-slash-commands",
    ] {
        assert!(args.iter().any(|a| a == flag), "{flag} missing");
    }
    let model = args.iter().position(|a| a == "--model").unwrap();
    assert_eq!(args[model + 1], "haiku");
    // It ran in Hyperbox's empty folder.
    assert!(fake.read("cwd").trim().ends_with("work/claude"));
    assert_eq!(fake.read("cwd-files"), "");
}

#[tokio::test]
async fn the_persons_memory_files_stay_out_with_and_without_tools() {
    let fake = Fake::new();
    let body = format!(
        "{RECORD}printf '%s' \"$CLAUDE_CODE_DISABLE_CLAUDE_MDS\" > \"$FAKE_LOG/no-memory\"\n{}",
        print(&[ANSWER])
    );
    fake.backend("claude", &body);
    let folder = tempfile::tempdir().unwrap();
    for workspace in [None, Some(folder.path().to_path_buf())] {
        // The person's own setting does not turn them on again.
        let env = fake.env().set_var("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "0");
        let mut task = task();
        task.workspace = workspace;
        let all = events(driver(AiBackend::ClaudeCode, env).run(task)).await;
        assert!(result(&all).is_ok(), "{:?}", result(&all));
        assert_eq!(fake.read("no-memory"), "1");
    }
}

#[tokio::test]
async fn split_lines_are_joined() {
    let fake = Fake::new();
    fake.backend(
        "claude",
        r#"cat > /dev/null
printf '{"type":"system","subt'
sleep 0.1
printf 'ype":"init","model":"m"}\n{"type":"result","subtype":"success",'
sleep 0.1
printf '"is_error":false,"structured_output":{"name":"A","html":"B"}}'
"#,
    );
    let answer = driver(AiBackend::ClaudeCode, fake.env())
        .run(task())
        .finish()
        .await
        .unwrap();
    assert_eq!(answer.value, json!({"name": "A", "html": "B"}));
    assert_eq!(answer.model.as_deref(), Some("m"));
}

#[tokio::test]
async fn oversize_line_stops_the_run() {
    let fake = Fake::new();
    fake.backend(
        "claude",
        r#"cat > /dev/null
printf '{"type":"assistant","x":"'
head -c 200000 /dev/zero | tr '\0' 'x'
printf '"}\n'
"#,
    );
    let mut task = task();
    task.limits.max_line = 64 * 1024;
    let error = driver(AiBackend::ClaudeCode, fake.env())
        .run(task)
        .finish()
        .await
        .unwrap_err();
    assert_eq!(error, AiError::Failed(FailKind::OutputTooLarge));
}

#[tokio::test]
async fn malformed_json_is_a_clear_error() {
    let fake = Fake::new();
    fake.backend(
        "claude",
        "cat > /dev/null\necho 'a notice that is not JSON'\necho '{\"type\": broken'\n",
    );
    let error = driver(AiBackend::ClaudeCode, fake.env())
        .run(task())
        .finish()
        .await
        .unwrap_err();
    assert_eq!(error, AiError::Failed(FailKind::BadOutput));
}

#[tokio::test]
async fn words_without_structured_output_are_no_answer() {
    let fake = Fake::new();
    fake.backend(
        "claude",
        &format!(
            "cat > /dev/null\n{}",
            print(&[
                r#"{"type":"result","subtype":"success","is_error":false,"result":"I will not write that."}"#
            ])
        ),
    );
    let error = driver(AiBackend::ClaudeCode, fake.env())
        .run(task())
        .finish()
        .await
        .unwrap_err();
    assert_eq!(error, AiError::NoAnswer);
}

#[tokio::test]
async fn answer_that_breaks_the_schema_is_invalid() {
    let fake = Fake::new();
    fake.backend(
        "claude",
        &format!(
            "cat > /dev/null\n{}",
            print(&[
                r#"{"type":"result","subtype":"success","is_error":false,"structured_output":{"name":"A"}}"#
            ])
        ),
    );
    let error = driver(AiBackend::ClaudeCode, fake.env())
        .run(task())
        .finish()
        .await
        .unwrap_err();
    assert_eq!(
        error,
        AiError::InvalidAnswer("the answer has no \"html\"".into())
    );
}

#[tokio::test]
async fn not_signed_in() {
    let fake = Fake::new();
    fake.backend(
        "claude",
        &format!(
            "cat > /dev/null\n{}exit 1\n",
            print(&[
                r#"{"type":"result","subtype":"success","is_error":true,"result":"Not logged in · Please run /login"}"#
            ])
        ),
    );
    let error = driver(AiBackend::ClaudeCode, fake.env())
        .run(task())
        .finish()
        .await
        .unwrap_err();
    assert_eq!(error, AiError::NotSignedIn);
}

#[tokio::test]
async fn rate_limit_after_retries() {
    let fake = Fake::new();
    fake.backend(
        "claude",
        &format!(
            "cat > /dev/null\n{}exit 1\n",
            print(&[
                r#"{"type":"system","subtype":"api_retry","attempt":1,"max_retries":3,"retry_delay_ms":200,"error_status":429,"error":"rate_limit"}"#,
                r#"{"type":"result","subtype":"success","is_error":true,"result":"API Error: Rate limited","api_error_status":429}"#,
            ])
        ),
    );
    let all = events(driver(AiBackend::ClaudeCode, fake.env()).run(task())).await;
    assert!(all.contains(&Event::Retrying {
        attempt: 1,
        max_attempts: Some(3),
        delay: Some(Duration::from_millis(200)),
        reason: RetryReason::RateLimit,
    }));
    assert_eq!(
        result(&all),
        &Err(AiError::RateLimited {
            retry_after: Some(Duration::from_millis(200))
        })
    );
}

#[tokio::test]
async fn non_zero_exit_without_output() {
    let fake = Fake::new();
    fake.backend(
        "claude",
        "cat > /dev/null\necho 'something broke' >&2\nexit 3\n",
    );
    let error = driver(AiBackend::ClaudeCode, fake.env())
        .run(task())
        .finish()
        .await
        .unwrap_err();
    assert_eq!(error, AiError::Failed(FailKind::ToolError));
}

#[tokio::test]
async fn managed_mcp_runs_again_with_mcp_tools_denied() {
    let fake = Fake::new();
    fake.backend(
        "claude",
        &format!(
            r#"cat > /dev/null
for a in "$@"; do
  if [ "$a" = "--strict-mcp-config" ]; then
    echo 'Error: You cannot use --strict-mcp-config when an enterprise MCP config is present' >&2
    exit 1
  fi
done
printf '%s\n' "$@" > "$FAKE_LOG/args"
{}"#,
            print(&[ANSWER])
        ),
    );
    let answer = driver(AiBackend::ClaudeCode, fake.env())
        .run(task())
        .finish()
        .await;
    assert!(answer.is_ok(), "{answer:?}");
    let args = fake.args();
    let denied = args.iter().position(|a| a == "--disallowedTools").unwrap();
    assert_eq!(args[denied + 1], "mcp__*");
}

#[tokio::test]
async fn silence_ends_with_an_idle_timeout() {
    let fake = Fake::new();
    fake.backend(
        "claude",
        "cat > /dev/null\necho '{\"type\":\"system\",\"subtype\":\"init\"}'\nexec sleep 30\n",
    );
    let mut task = task();
    task.limits.idle = Duration::from_millis(300);
    let started = Instant::now();
    let error = driver(AiBackend::ClaudeCode, fake.env())
        .run(task)
        .finish()
        .await
        .unwrap_err();
    assert_eq!(error, AiError::Timeout { idle: true });
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn busy_but_too_long_ends_with_a_total_timeout() {
    let fake = Fake::new();
    fake.backend(
        "claude",
        "cat > /dev/null\nwhile true; do echo '{\"type\":\"assistant\"}'; sleep 0.05; done\n",
    );
    let mut task = task();
    task.limits.total = Duration::from_millis(400);
    let error = driver(AiBackend::ClaudeCode, fake.env())
        .run(task)
        .finish()
        .await
        .unwrap_err();
    assert_eq!(error, AiError::Timeout { idle: false });
}

/// A fake that starts a child of its own, writes both pids, and waits.
const HANGS_WITH_A_CHILD: &str = r#"cat > /dev/null
sleep 300 &
echo $! > "$FAKE_LOG/child.pid"
echo $$ > "$FAKE_LOG/tool.pid"
echo '{"type":"system","subtype":"init"}'
wait
"#;

#[tokio::test]
async fn stop_mid_run_leaves_no_process() {
    let fake = Fake::new();
    fake.backend("claude", HANGS_WITH_A_CHILD);
    let mut run = driver(AiBackend::ClaudeCode, fake.env()).run(task());
    assert_eq!(run.next().await, Some(Event::Started));
    let backend: i32 = fake.wait_for("tool.pid").await.parse().unwrap();
    let child: i32 = fake.wait_for("child.pid").await.parse().unwrap();
    run.stop_handle().stop();
    assert_eq!(run.finish().await.unwrap_err(), AiError::Cancelled);
    assert!(wait_gone(backend).await, "the tool still runs");
    assert!(wait_gone(child).await, "the tool's child still runs");
}

#[tokio::test]
async fn dropping_the_run_leaves_no_process() {
    let fake = Fake::new();
    fake.backend("claude", HANGS_WITH_A_CHILD);
    let run = driver(AiBackend::ClaudeCode, fake.env()).run(task());
    let backend: i32 = fake.wait_for("tool.pid").await.parse().unwrap();
    let child: i32 = fake.wait_for("child.pid").await.parse().unwrap();
    drop(run);
    assert!(wait_gone(backend).await, "the tool still runs");
    assert!(wait_gone(child).await, "the tool's child still runs");
}

#[tokio::test]
async fn huge_stderr_does_not_block() {
    let fake = Fake::new();
    fake.backend(
        "claude",
        &format!(
            "cat > /dev/null\nhead -c 5000000 /dev/zero | tr '\\0' 'e' >&2\n{}",
            print(&[ANSWER])
        ),
    );
    let answer = driver(AiBackend::ClaudeCode, fake.env())
        .run(task())
        .finish()
        .await;
    assert!(answer.is_ok(), "{answer:?}");
}

#[tokio::test]
async fn not_installed() {
    let fake = Fake::new();
    let backend = driver(AiBackend::ClaudeCode, fake.env());
    assert_eq!(
        backend.run(task()).finish().await.unwrap_err(),
        AiError::NotInstalled
    );
    let status = backend.status().await;
    assert_eq!(status.install, None);
    assert!(!status.ready());
}

#[tokio::test]
async fn bad_model_name_never_reaches_the_tool() {
    let fake = Fake::new();
    fake.backend("claude", &format!("{RECORD}{}", print(&[ANSWER])));
    let mut task = task();
    task.model = Some("--dangerously-skip-permissions".into());
    let error = driver(AiBackend::ClaudeCode, fake.env())
        .run(task)
        .finish()
        .await
        .unwrap_err();
    assert_eq!(error, AiError::Failed(FailKind::BadTask));
    assert_eq!(fake.read("args"), "");
}

#[tokio::test]
async fn status_reads_version_and_sign_in() {
    let fake = Fake::new();
    fake.backend(
        "claude",
        r#"case "$1" in
  --version) echo '2.1.285 (Claude Code)' ;;
  auth) echo '{"loggedIn": true, "email": "someone@example.com", "orgName": "Example"}' ;;
esac
"#,
    );
    let status = driver(AiBackend::ClaudeCode, fake.env()).status().await;
    let install = status.install.as_ref().unwrap();
    assert_eq!(install.version.as_deref(), Some("2.1.285"));
    assert_eq!(install.path, fake.bin.join("claude"));
    assert_eq!(status.signed_in, SignIn::Yes);
    assert!(status.ready());

    fake.backend("claude", "echo '{\"loggedIn\": false}'\nexit 1\n");
    let status = driver(AiBackend::ClaudeCode, fake.env()).status().await;
    assert_eq!(status.signed_in, SignIn::No);
}
