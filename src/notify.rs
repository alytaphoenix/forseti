use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{
    model::{AgentTool, NotificationSettings},
    run::PendingHuman,
    store::{ApprovalRecord, CallRecord, RunRecord},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationEvent {
    pub event: String,
    pub workflow_name: String,
    pub run_id: String,
    pub request_id: String,
    pub task_id: Option<String>,
    pub title: String,
    pub instructions: String,
}

impl NotificationEvent {
    pub fn for_human_gate(run: &RunRecord, pending: &PendingHuman) -> (String, Self) {
        let run_id = run.id.0.to_string();
        (
            format!("human:{run_id}:{}", pending.node_id.0),
            Self {
                event: "human_gate".to_owned(),
                workflow_name: run.workflow.name.clone(),
                run_id,
                request_id: pending.node_id.0.to_string(),
                task_id: None,
                title: pending.title.clone(),
                instructions: pending.instructions.clone(),
            },
        )
    }

    pub fn for_approval(
        run: &RunRecord,
        _approval: &ApprovalRecord,
        call: &CallRecord,
    ) -> (String, Self) {
        let tool_name = match &call.tool {
            AgentTool::Command(tool) => tool.name.as_str(),
            AgentTool::Workflow(tool) => tool.name.as_str(),
        };
        let task_id = call.task_id.map(|id| id.0.to_string());
        let title = format!("Approval required for tool {tool_name}");
        (
            format!("approval:{}:{}", run.id.0, call.id),
            Self {
                event: "tool_approval".to_owned(),
                workflow_name: run.workflow.name.clone(),
                run_id: run.id.0.to_string(),
                request_id: call.id.to_string(),
                task_id: task_id.clone(),
                instructions: task_id
                    .map(|id| format!("task_id: {id}"))
                    .unwrap_or_else(|| title.clone()),
                title,
            },
        )
    }

    pub fn for_review(
        run: &RunRecord,
        review: &crate::review::ReviewRecord,
        task: &crate::task::TaskRecord,
    ) -> (String, Self) {
        let kind = match review.kind {
            crate::review::ReviewKind::Plan => "plan",
            crate::review::ReviewKind::Diff => "diff",
        };
        (
            format!("review:{}:{}", run.id.0, review.id.0),
            Self {
                event: format!("{kind}_review"),
                workflow_name: run.workflow.name.clone(),
                run_id: run.id.0.to_string(),
                request_id: review.id.0.to_string(),
                task_id: Some(task.id.0.to_string()),
                title: format!("{kind} review: {}", task.title),
                instructions: format!("{kind} review requested for {}", task.title),
            },
        )
    }
}

/// Deliver both configured sinks, attempting the second even if the first fails.
pub async fn deliver_notification(
    settings: &NotificationSettings,
    event: &NotificationEvent,
) -> Result<(), String> {
    let mut errors = Vec::new();
    if settings.system {
        if let Err(error) = deliver_system(event).await {
            errors.push(error);
        }
    }
    if let Some(url) = settings
        .webhook_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
    {
        if let Err(error) = deliver_webhook(url, settings.webhook_token_env.as_deref(), event).await
        {
            errors.push(error);
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

async fn deliver_system(event: &NotificationEvent) -> Result<(), String> {
    let title = event.title.clone();
    let body: String = event.instructions.chars().take(240).collect();
    let output = tokio::task::spawn_blocking(move || {
        std::process::Command::new("osascript")
            .args([
                "-e",
                "on run argv",
                "-e",
                "display notification (item 2 of argv) with title (item 1 of argv)",
                "-e",
                "end run",
                "--",
                &title,
                &body,
            ])
            .output()
    })
    .await
    .map_err(|error| format!("system notification task failed: {error}"))?
    .map_err(|error| format!("system notification failed to start: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "system notification exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(())
}

async fn deliver_webhook(
    url: &str,
    token_env: Option<&str>,
    event: &NotificationEvent,
) -> Result<(), String> {
    let token = match token_env.map(str::trim).filter(|value| !value.is_empty()) {
        Some(name) => Some(
            std::env::var(name)
                .map_err(|_| format!("webhook token environment variable {name} is missing"))?,
        ),
        None => None,
    };
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|error| format!("webhook client build failed: {error}"))?;
    let mut request = client.post(url).json(event);
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let response = request
        .send()
        .await
        .map_err(|error| format!("webhook request failed: {error}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "webhook returned HTTP {}",
            response.status().as_u16()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
    };

    use super::*;
    use crate::{
        model::{AgentTool, CommandTool, NodeId},
        review::{ReviewContent, ReviewId, ReviewKind, ReviewStatus},
        task::TaskRecord,
    };

    struct RecordedRequest {
        headers: String,
        json: serde_json::Value,
    }

    struct Receiver {
        url: String,
        stop: Arc<AtomicBool>,
        items: Arc<Mutex<Vec<RecordedRequest>>>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl Receiver {
        fn start(status: u16) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
            listener.set_nonblocking(true).expect("nonblocking");
            let addr = listener.local_addr().expect("addr");
            let stop = Arc::new(AtomicBool::new(false));
            let items = Arc::new(Mutex::new(Vec::new()));
            let thread_stop = stop.clone();
            let thread_items = items.clone();
            let handle = std::thread::spawn(move || {
                while !thread_stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            stream.set_nonblocking(false).ok();
                            stream.set_read_timeout(Some(Duration::from_secs(2))).ok();
                            let mut buf = Vec::new();
                            let mut chunk = [0u8; 1024];
                            let header_end = loop {
                                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                    break pos + 4;
                                }
                                match stream.read(&mut chunk) {
                                    Ok(0) | Err(_) => return,
                                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                                }
                            };
                            let headers = String::from_utf8_lossy(&buf[..header_end]).to_string();
                            let content_length = headers
                                .lines()
                                .find_map(|line| {
                                    let (name, value) = line.split_once(':')?;
                                    name.eq_ignore_ascii_case("content-length")
                                        .then(|| value.trim().parse::<usize>().ok())
                                        .flatten()
                                })
                                .unwrap_or(0);
                            while buf.len() < header_end + content_length {
                                match stream.read(&mut chunk) {
                                    Ok(0) | Err(_) => break,
                                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                                }
                            }
                            let body = &buf[header_end..buf.len().min(header_end + content_length)];
                            if let Ok(json) = serde_json::from_slice::<serde_json::Value>(body) {
                                thread_items
                                    .lock()
                                    .expect("lock")
                                    .push(RecordedRequest { headers, json });
                            }
                            let reason = if status == 200 {
                                "OK"
                            } else {
                                "Internal Server Error"
                            };
                            let response = format!(
                                "HTTP/1.1 {status} {reason}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
                            );
                            let _ = stream.write_all(response.as_bytes());
                        }
                        Err(_) => std::thread::sleep(Duration::from_millis(2)),
                    }
                }
            });
            Self {
                url: format!("http://{addr}/notify"),
                stop,
                items,
                handle: Some(handle),
            }
        }

        fn count(&self) -> usize {
            self.items.lock().expect("lock").len()
        }
    }

    impl Drop for Receiver {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn test_run() -> RunRecord {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = crate::store::Store::open(dir.path().join("run.redb")).expect("store");
        let mut workflow = crate::model::Workflow::default();
        workflow.name = "Notify Flow".into();
        store
            .create_run(None, std::path::PathBuf::from("."), workflow, None)
            .expect("create run")
    }

    #[tokio::test]
    async fn webhook_delivery_posts_exact_fields_for_all_four_event_kinds() {
        let receiver = Receiver::start(200);
        let run = test_run();
        let pending = PendingHuman {
            node_id: NodeId(7),
            title: "Approve launch".into(),
            instructions: "Check the launch checklist".into(),
            values: Vec::new(),
            parameters: Vec::new(),
        };
        let (human_key, human_event) = NotificationEvent::for_human_gate(&run, &pending);
        assert_eq!(human_key, format!("human:{}:7", run.id.0));
        assert_eq!(human_event.event, "human_gate");
        assert_eq!(human_event.task_id, None);

        let tool = AgentTool::Command(CommandTool {
            name: "deploy_prod".into(),
            description: "deploy".into(),
            program: "true".into(),
            ..CommandTool::default()
        });
        let mut call = CallRecord {
            format_version: 1,
            id: uuid::Uuid::new_v4(),
            run_id: run.id,
            task_id: None,
            node_id: None,
            agent_id: "worker".into(),
            tool,
            arguments: serde_json::json!({"secret": "should-not-leak"}),
            matched_rule_ids: Vec::new(),
            status: crate::store::CallStatus::PendingApproval,
            owner_id: None,
            heartbeat_at_ms: None,
            result: None,
        };
        let approval = ApprovalRecord {
            format_version: 1,
            revision: 1,
            id: uuid::Uuid::new_v4(),
            run_id: run.id,
            call_id: call.id,
            status: crate::store::ApprovalStatus::Pending,
            created_at_ms: 1,
            resolved_at_ms: None,
        };
        let (approval_key, approval_event) =
            NotificationEvent::for_approval(&run, &approval, &call);
        assert_eq!(approval_key, format!("approval:{}:{}", run.id.0, call.id));
        assert_eq!(approval_event.event, "tool_approval");
        assert_eq!(
            approval_event.title,
            "Approval required for tool deploy_prod"
        );
        assert!(!approval_event.instructions.contains("should-not-leak"));

        call.task_id = Some(crate::model::TaskId(uuid::Uuid::new_v4()));
        let task = TaskRecord::new(
            crate::model::GroupId(uuid::Uuid::new_v4()),
            run.id,
            None,
            None,
            0,
            "worker".into(),
            "Fix parser".into(),
            "instructions".into(),
            Vec::new(),
            Vec::new(),
            Default::default(),
        );
        let mut task_with_call = call.clone();
        task_with_call.task_id = Some(task.id);
        let review = crate::review::ReviewRecord {
            format_version: 1,
            revision: 1,
            id: ReviewId(uuid::Uuid::new_v4()),
            task_id: task.id,
            kind: ReviewKind::Plan,
            version: 1,
            content: ReviewContent::Plan {
                text: "plan".into(),
            },
            status: ReviewStatus::Pending,
            overall_note: String::new(),
            reviewer: crate::model::ReviewerKind::Human,
            reviewer_agent_id: None,
            agent_review: None,
            threads: Vec::new(),
            comments: Vec::new(),
        };
        let (plan_key, plan_event) = NotificationEvent::for_review(&run, &review, &task);
        assert!(plan_key.starts_with(&format!("review:{}:", run.id.0)));
        assert_eq!(plan_event.event, "plan_review");
        assert_eq!(plan_event.title, "plan review: Fix parser");
        let mut diff_review = review.clone();
        diff_review.kind = ReviewKind::Diff;
        diff_review.id = ReviewId(uuid::Uuid::new_v4());
        let (_, diff_event) = NotificationEvent::for_review(&run, &diff_review, &task);
        assert_eq!(diff_event.event, "diff_review");

        let token_env = "FORSETI_NOTIFY_TEST_TOKEN_ENV_UNIQUE";
        unsafe { std::env::set_var(token_env, "bearer-secret-123") };
        let settings = NotificationSettings {
            system: false,
            webhook_url: Some(receiver.url.clone()),
            webhook_token_env: Some(token_env.into()),
        };
        for event in [&human_event, &approval_event, &plan_event, &diff_event] {
            deliver_notification(&settings, event)
                .await
                .expect("deliver");
        }
        for _ in 0..50 {
            if receiver.count() >= 4 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let items = receiver.items.lock().expect("lock");
        assert_eq!(items.len(), 4);
        for item in items.iter() {
            assert!(
                item.headers
                    .to_lowercase()
                    .contains("authorization: bearer bearer-secret-123")
            );
            assert_eq!(item.json["workflow_name"], "Notify Flow");
            assert_eq!(item.json["run_id"], run.id.0.to_string());
        }
        assert_eq!(items[0].json["event"], "human_gate");
        assert_eq!(
            items[1].json["title"],
            "Approval required for tool deploy_prod"
        );
        assert_eq!(items[2].json["event"], "plan_review");
        assert_eq!(items[3].json["event"], "diff_review");
    }

    #[tokio::test]
    async fn webhook_errors_missing_env_and_claims_prevent_duplicate_requests() {
        let failing = Receiver::start(500);
        let event = NotificationEvent {
            event: "human_gate".into(),
            workflow_name: "W".into(),
            run_id: "r".into(),
            request_id: "1".into(),
            task_id: None,
            title: "T".into(),
            instructions: "I".into(),
        };
        let settings = NotificationSettings {
            system: false,
            webhook_url: Some(failing.url.clone()),
            webhook_token_env: None,
        };
        let error = deliver_notification(&settings, &event)
            .await
            .expect_err("500 fails");
        assert!(error.contains("500"));
        assert_eq!(failing.count(), 1, "non-2xx must not retry");

        let missing_env_settings = NotificationSettings {
            system: false,
            webhook_url: Some(failing.url.clone()),
            webhook_token_env: Some("FORSETI_NOTIFY_TEST_ENV_NEVER_SET_42ABCD".into()),
        };
        let missing_error = deliver_notification(&missing_env_settings, &event)
            .await
            .expect_err("missing env fails");
        assert!(missing_error.contains("FORSETI_NOTIFY_TEST_ENV_NEVER_SET_42ABCD"));
        assert_eq!(failing.count(), 1, "missing env sends zero requests");

        let receiver = Receiver::start(200);
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("notify-claims.redb");
        let store = crate::store::Store::open(&path).expect("store");
        let ok_settings = NotificationSettings {
            system: false,
            webhook_url: Some(receiver.url.clone()),
            webhook_token_env: None,
        };
        assert!(store.claim_notification("human:r:1", 10).unwrap());
        deliver_notification(&ok_settings, &event).await.unwrap();
        if store.claim_notification("human:r:1", 11).unwrap() {
            deliver_notification(&ok_settings, &event).await.unwrap();
        }
        drop(store);
        let reopened = crate::store::Store::open(&path).expect("reopen");
        if reopened.claim_notification("human:r:1", 12).unwrap() {
            deliver_notification(&ok_settings, &event).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            receiver.count(),
            1,
            "second claim and reopen make no second request"
        );
    }
}
