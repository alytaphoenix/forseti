//! Deterministic CI/CD-style pipeline stages.
//!
//! Every stage here runs with the Forseti process's own permissions, exactly like
//! the existing `Scope`/`Media` input nodes: it is not brokered by policy and is
//! never exposed to an agent as a tool. Stages with `STAGE_OUTPUTS` emit their
//! primary payload on `Out`, the check result on `Decision`, and the same payload
//! on exactly one of `True`/`False` so downstream nodes form exclusive paths.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use regex::Regex;
use reqwest::{
    Method, StatusCode, Url,
    header::{HeaderName, HeaderValue},
};

use crate::{
    model::{
        CodeStageDefinition, FilePredicate, GithubPrDefinition, HttpRequestDefinition,
        HumanGateParameter, JiraIssueDefinition, NodeKind, PortId, Value as GraphValue,
    },
    run::{NodeFailure, NodeOutput, ReceivedValue},
    tool,
};

/// Response body ceiling shared by the HTTP and Jira stages.
pub const MAX_HTTP_BODY_BYTES: usize = 1_048_576;

pub async fn execute(
    kind: &NodeKind,
    received: Vec<ReceivedValue>,
    run_working_dir: &Path,
) -> Result<NodeOutput, NodeFailure> {
    let label = kind.default_title();
    match kind {
        NodeKind::CodeStage(definition) => {
            code_stage(definition, &received, &label, run_working_dir).await
        }
        NodeKind::FileRead { path, max_bytes } => file_read(path, *max_bytes, run_working_dir),
        NodeKind::FileCheck {
            path,
            max_bytes,
            predicate,
        } => file_check(path, *max_bytes, predicate, run_working_dir),
        NodeKind::HttpRequest(definition) => http_request(definition, &received, &label).await,
        NodeKind::JsonExtract { pointer } => json_extract(pointer, &received),
        NodeKind::FileWrite { path } => file_write(path, &received, &label, run_working_dir),
        NodeKind::Env { name } => environment_value(name),
        NodeKind::GithubPr(definition) => github_pr(definition, &received, run_working_dir).await,
        NodeKind::JiraIssue(definition) => jira_issue(definition, &received).await,
        other => Err(NodeFailure::new(format!(
            "{} is not a pipeline stage",
            other.kind_label()
        ))),
    }
}

/// Received text joined with newlines, matching how the End part joins values.
/// Optional-input stages receive an empty string when nothing arrived. File and
/// image inputs, which Start reads from a path, reach a stage as that path: the
/// stage reads or writes the file itself.
fn received_text(received: &[ReceivedValue], label: &str) -> Result<String, NodeFailure> {
    let mut parts = Vec::with_capacity(received.len());
    for value in received {
        match value.value.as_ref() {
            GraphValue::Text(text) => parts.push(text.clone()),
            GraphValue::File(file) => parts.push(file.path.display().to_string()),
            GraphValue::Image(image) => parts.push(image.path.display().to_string()),
            other => {
                return Err(NodeFailure::new(format!(
                    "{label} requires Text input; received {}",
                    other.data_type().label()
                )));
            }
        }
    }
    Ok(parts.join("\n"))
}

fn stage_values(payload: &str, decision: bool) -> BTreeMap<PortId, Vec<Arc<GraphValue>>> {
    let text = Arc::new(GraphValue::Text(payload.to_owned()));
    BTreeMap::from([
        (PortId::Out, vec![text.clone()]),
        (
            if decision {
                PortId::True
            } else {
                PortId::False
            },
            vec![text],
        ),
        (
            PortId::Decision,
            vec![Arc::new(GraphValue::Boolean(decision))],
        ),
    ])
}

fn stage_output(payload: String, decision: bool, diagnostics: Vec<String>) -> NodeOutput {
    NodeOutput {
        emitted: stage_values(&payload, decision),
        diagnostics,
        ..NodeOutput::empty()
    }
}

fn text_output(payload: String, diagnostics: Vec<String>) -> NodeOutput {
    NodeOutput {
        emitted: BTreeMap::from([(PortId::Out, vec![Arc::new(GraphValue::Text(payload))])]),
        diagnostics,
        ..NodeOutput::empty()
    }
}

fn resolve_path(path: &Path, run_working_dir: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        run_working_dir.join(path)
    }
}

/// Map a finished child process onto stage outputs: stdout is the payload, the
/// exit status is the decision, and a nonzero exit is a route rather than a
/// node failure.
fn process_output(output: tool::ProcessOutput) -> NodeOutput {
    let payload = String::from_utf8_lossy(&output.stdout).into_owned();
    let decision = output.status.success();
    let mut diagnostics = Vec::new();
    if !decision {
        diagnostics.push(tool::exit_description(&output.status));
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.is_empty() {
        diagnostics.push(format!("stderr: {stderr}"));
    }
    stage_output(payload, decision, diagnostics)
}

async fn code_stage(
    definition: &CodeStageDefinition,
    received: &[ReceivedValue],
    label: &str,
    run_working_dir: &Path,
) -> Result<NodeOutput, NodeFailure> {
    let stdin = received_text(received, label)?.into_bytes();
    let working_dir = definition
        .working_dir
        .as_deref()
        .map(|dir| resolve_path(dir, run_working_dir))
        .unwrap_or_else(|| run_working_dir.to_path_buf());
    match tool::run_process(
        &definition.program,
        &definition.args,
        &working_dir,
        definition.timeout_secs,
        stdin,
    )
    .await
    {
        Ok(output) => Ok(process_output(output)),
        Err(message) => Err(NodeFailure::new(message)),
    }
}

fn read_capped(path: &Path, max_bytes: u64) -> Result<Vec<u8>, String> {
    let bytes = std::fs::read(path)
        .map_err(|error| format!("could not read {}: {error}", path.display()))?;
    if bytes.len() as u64 > max_bytes {
        return Err(format!(
            "{} is {} bytes, over the {max_bytes} byte limit",
            path.display(),
            bytes.len()
        ));
    }
    Ok(bytes)
}

fn file_read(
    path: &Path,
    max_bytes: u64,
    run_working_dir: &Path,
) -> Result<NodeOutput, NodeFailure> {
    let resolved = resolve_path(path, run_working_dir);
    match read_capped(&resolved, max_bytes).and_then(|bytes| {
        String::from_utf8(bytes).map_err(|_| format!("{} is not valid UTF-8", resolved.display()))
    }) {
        Ok(text) => Ok(text_output(text, Vec::new())),
        Err(message) => Err(NodeFailure::new(message)),
    }
}

fn file_check(
    path: &Path,
    max_bytes: u64,
    predicate: &FilePredicate,
    run_working_dir: &Path,
) -> Result<NodeOutput, NodeFailure> {
    let resolved = resolve_path(path, run_working_dir);
    let presence_only = matches!(predicate, FilePredicate::Exists | FilePredicate::NotExists);
    let contents = match read_capped(&resolved, max_bytes) {
        Ok(bytes) => Some(String::from_utf8_lossy(&bytes).into_owned()),
        Err(_) if presence_only => None,
        Err(message) => return Err(NodeFailure::new(message)),
    };
    let decision = match predicate {
        FilePredicate::Exists => contents.is_some(),
        FilePredicate::NotExists => contents.is_none(),
        FilePredicate::Contains(needle) => contents
            .as_ref()
            .is_some_and(|text| text.contains(needle.as_str())),
        FilePredicate::Matches(pattern) => {
            let regex = Regex::new(pattern).map_err(|error| {
                NodeFailure::new(format!("invalid regular expression: {error}"))
            })?;
            contents.as_ref().is_some_and(|text| regex.is_match(text))
        }
        FilePredicate::IsEmpty => contents.as_ref().is_some_and(String::is_empty),
    };
    Ok(stage_output(
        contents.unwrap_or_default(),
        decision,
        Vec::new(),
    ))
}

/// Send `request`, then stream the response body up to `MAX_HTTP_BODY_BYTES`.
async fn send_and_read(
    request: reqwest::RequestBuilder,
) -> Result<(StatusCode, String), NodeFailure> {
    let response = request
        .send()
        .await
        .map_err(|error| NodeFailure::new(format!("http request failed: {error}")))?;
    let status = response.status();
    let mut response = response;
    let mut body: Vec<u8> = Vec::new();
    loop {
        let chunk = response
            .chunk()
            .await
            .map_err(|error| NodeFailure::new(format!("http request failed: {error}")))?;
        let Some(chunk) = chunk else {
            break;
        };
        if body.len() + chunk.len() > MAX_HTTP_BODY_BYTES {
            return Err(NodeFailure::new(format!(
                "http response exceeded {MAX_HTTP_BODY_BYTES} bytes"
            )));
        }
        body.extend_from_slice(&chunk);
    }
    Ok((status, String::from_utf8_lossy(&body).into_owned()))
}

fn http_client(timeout_secs: u64) -> Result<reqwest::Client, NodeFailure> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .build()
        .map_err(|error| NodeFailure::new(format!("could not create HTTP client: {error}")))
}

async fn http_request(
    definition: &HttpRequestDefinition,
    received: &[ReceivedValue],
    label: &str,
) -> Result<NodeOutput, NodeFailure> {
    let url = Url::parse(&definition.url)
        .map_err(|error| NodeFailure::new(format!("invalid request URL: {error}")))?;
    let method = Method::from_bytes(definition.method.label().as_bytes())
        .map_err(|error| NodeFailure::new(format!("invalid HTTP method: {error}")))?;
    let client = http_client(definition.timeout_secs)?;
    let mut request = client.request(method, url);
    for header in &definition.headers {
        let name = HeaderName::from_bytes(header.name.as_bytes())
            .map_err(|error| NodeFailure::new(format!("invalid header name: {error}")))?;
        let value = HeaderValue::from_str(&header.value)
            .map_err(|error| NodeFailure::new(format!("invalid header value: {error}")))?;
        request = request.header(name, value);
    }
    let body = if received.is_empty() {
        definition.body.clone()
    } else {
        received_text(received, label)?
    };
    if !body.is_empty() {
        request = request.body(body);
    }
    match send_and_read(request).await {
        Ok((status, payload)) => Ok(stage_output(
            payload,
            status.is_success(),
            vec![format!("HTTP {status}")],
        )),
        Err(failure) => Err(failure),
    }
}

fn json_extract(pointer: &str, received: &[ReceivedValue]) -> Result<NodeOutput, NodeFailure> {
    let mut extracted = Vec::with_capacity(received.len());
    for value in received {
        let GraphValue::Text(text) = value.value.as_ref() else {
            return Err(NodeFailure::new(format!(
                "JSON Extract requires Text input; received {}",
                value.value.data_type().label()
            )));
        };
        let document: serde_json::Value = serde_json::from_str(text)
            .map_err(|error| NodeFailure::new(format!("invalid JSON input: {error}")))?;
        let found = document.pointer(pointer).ok_or_else(|| {
            NodeFailure::new(format!("JSON pointer {pointer} did not match any value"))
        })?;
        let text = match found {
            serde_json::Value::String(value) => value.clone(),
            other => other.to_string(),
        };
        extracted.push(Arc::new(GraphValue::Text(text)));
    }
    Ok(NodeOutput {
        emitted: BTreeMap::from([(PortId::Out, extracted)]),
        diagnostics: Vec::new(),
        ..NodeOutput::empty()
    })
}

fn file_write(
    path: &Path,
    received: &[ReceivedValue],
    label: &str,
    run_working_dir: &Path,
) -> Result<NodeOutput, NodeFailure> {
    let text = received_text(received, label)?;
    let resolved = resolve_path(path, run_working_dir);
    if let Err(error) = crate::files::write_atomic(&resolved, text.as_bytes()) {
        return Err(NodeFailure::new(format!(
            "could not write {}: {error}",
            resolved.display()
        )));
    }
    let display = resolved.display().to_string();
    Ok(text_output(
        display.clone(),
        vec![format!("wrote {} bytes to {display}", text.len())],
    ))
}

fn environment_value(name: &str) -> Result<NodeOutput, NodeFailure> {
    match std::env::var(name) {
        Ok(value) if !value.is_empty() => Ok(text_output(value, Vec::new())),
        _ => Err(NodeFailure::new(format!(
            "environment variable {name} is missing or empty"
        ))),
    }
}

/// `gh` arguments for a GitHub PR stage, in the order the CLI expects.
fn github_args(definition: &GithubPrDefinition, body: &str) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    match definition.action {
        crate::model::GithubPrAction::Create => {
            args.extend([
                "pr".into(),
                "create".into(),
                "--title".into(),
                definition.title.clone(),
            ]);
            args.extend(["--body".into(), body.to_owned()]);
        }
        crate::model::GithubPrAction::Comment => {
            args.extend([
                "pr".into(),
                "comment".into(),
                definition.reference.clone(),
                "--body".into(),
                body.to_owned(),
            ]);
        }
        crate::model::GithubPrAction::View => {
            args.push("pr".into());
            args.push("view".into());
            if !definition.reference.trim().is_empty() {
                args.push(definition.reference.clone());
            }
            args.extend([
                "--json".into(),
                "number,title,state,url,headRefName,baseRefName".into(),
            ]);
        }
    }
    if !definition.repo.trim().is_empty() {
        args.extend(["--repo".into(), definition.repo.clone()]);
    }
    if definition.action == crate::model::GithubPrAction::Create {
        if !definition.base.trim().is_empty() {
            args.extend(["--base".into(), definition.base.clone()]);
        }
        if !definition.head.trim().is_empty() {
            args.extend(["--head".into(), definition.head.clone()]);
        }
        if definition.draft {
            args.push("--draft".into());
        }
    }
    args
}

async fn github_pr(
    definition: &GithubPrDefinition,
    received: &[ReceivedValue],
    run_working_dir: &Path,
) -> Result<NodeOutput, NodeFailure> {
    let label = NodeKind::GithubPr(definition.clone()).default_title();
    let input = received_text(received, &label)?;
    let body = if definition.action == crate::model::GithubPrAction::View || input.is_empty() {
        definition.body.clone()
    } else {
        input
    };
    if definition.action == crate::model::GithubPrAction::Comment && body.trim().is_empty() {
        return Err(NodeFailure::new("github pr comment requires a body"));
    }
    let working_dir = definition
        .working_dir
        .as_deref()
        .map(|dir| resolve_path(dir, run_working_dir))
        .unwrap_or_else(|| run_working_dir.to_path_buf());
    match tool::run_process(
        &definition.gh_path,
        &github_args(definition, &body),
        &working_dir,
        definition.timeout_secs,
        Vec::new(),
    )
    .await
    {
        Ok(output) => Ok(process_output(output)),
        Err(message) => Err(NodeFailure::new(message)),
    }
}

/// Jira Atlassian Document Format wrapper for a plain-text body.
fn adf(body: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "doc",
        "version": 1,
        "content": [{
            "type": "paragraph",
            "content": [{ "type": "text", "text": body }]
        }]
    })
}

async fn jira_issue(
    definition: &JiraIssueDefinition,
    received: &[ReceivedValue],
) -> Result<NodeOutput, NodeFailure> {
    let label = NodeKind::JiraIssue(definition.clone()).default_title();
    let token = std::env::var(&definition.token_env).map_err(|_| {
        NodeFailure::new(format!(
            "environment variable {} is missing or empty",
            definition.token_env
        ))
    })?;
    if token.is_empty() {
        return Err(NodeFailure::new(format!(
            "environment variable {} is missing or empty",
            definition.token_env
        )));
    }
    let base = definition.base_url.trim_end_matches('/');
    let input = received_text(received, &label)?;
    let client = http_client(definition.timeout_secs)?;
    let (method, url, payload) = match definition.action {
        crate::model::JiraAction::Create => {
            let mut fields = serde_json::json!({
                "project": { "key": definition.project },
                "summary": definition.summary,
                "issuetype": { "name": definition.issue_type },
            });
            let description = if input.is_empty() {
                definition.description.clone()
            } else {
                input
            };
            if !description.is_empty() {
                fields["description"] = adf(&description);
            }
            (
                Method::POST,
                format!("{base}/rest/api/3/issue"),
                Some(serde_json::json!({ "fields": fields })),
            )
        }
        crate::model::JiraAction::Get => (
            Method::GET,
            format!("{base}/rest/api/3/issue/{}", definition.issue_key),
            None,
        ),
        crate::model::JiraAction::Comment => {
            let body = if input.is_empty() {
                definition.description.clone()
            } else {
                input
            };
            if body.trim().is_empty() {
                return Err(NodeFailure::new("jira comment requires a body"));
            }
            (
                Method::POST,
                format!("{base}/rest/api/3/issue/{}/comment", definition.issue_key),
                Some(serde_json::json!({ "body": adf(&body) })),
            )
        }
    };
    let mut request = client
        .request(method, &url)
        .header(reqwest::header::ACCEPT, "application/json")
        .basic_auth(&definition.email, Some(&token));
    if let Some(payload) = payload {
        request = request
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .json(&payload);
    }
    match send_and_read(request).await {
        Ok((status, response)) => Ok(stage_output(
            response,
            status.is_success(),
            vec![format!("HTTP {status}")],
        )),
        Err(failure) => Err(failure),
    }
}

/// The stage's own working directory, when it configures one; `None` means the
/// run's working directory.
pub fn configured_working_dir(kind: &NodeKind) -> Option<&Path> {
    match kind {
        NodeKind::CodeStage(definition) => definition.working_dir.as_deref(),
        NodeKind::GithubPr(definition) => definition.working_dir.as_deref(),
        _ => None,
    }
}

/// Static checks for the pipeline kinds; existing kinds validate elsewhere and
/// return `Ok(())`.
pub fn validate_kind(kind: &NodeKind) -> Result<(), String> {
    validate_timeout_and_limits(kind)?;
    match kind {
        NodeKind::CodeStage(definition) => {
            if definition.program.trim().is_empty() {
                return Err("code stage program must not be empty".into());
            }
            Ok(())
        }
        NodeKind::FileRead { path, .. } | NodeKind::FileWrite { path } => {
            if path.as_os_str().is_empty() {
                return Err("file path must not be empty".into());
            }
            Ok(())
        }
        NodeKind::FileCheck {
            path, predicate, ..
        } => {
            if path.as_os_str().is_empty() {
                return Err("file path must not be empty".into());
            }
            if let FilePredicate::Matches(pattern) = predicate {
                Regex::new(pattern)
                    .map_err(|error| format!("invalid regular expression: {error}"))?;
            }
            Ok(())
        }
        NodeKind::HttpRequest(definition) => {
            validate_http_url(&definition.url)?;
            for header in &definition.headers {
                HeaderName::from_bytes(header.name.as_bytes())
                    .map_err(|error| format!("invalid header name: {error}"))?;
                HeaderValue::from_str(&header.value)
                    .map_err(|error| format!("invalid header value: {error}"))?;
            }
            Ok(())
        }
        NodeKind::JsonExtract { pointer } => {
            if !pointer.is_empty() && !pointer.starts_with('/') {
                return Err("JSON pointer must be empty or start with /".into());
            }
            Ok(())
        }
        NodeKind::Env { name } => {
            if name.trim().is_empty() {
                return Err("environment variable name must not be empty".into());
            }
            Ok(())
        }
        NodeKind::GithubPr(definition) => validate_github(definition),
        NodeKind::JiraIssue(definition) => validate_jira(definition),
        NodeKind::HumanGate { parameters, .. } => validate_gate_parameters(parameters),
        _ => Ok(()),
    }
}

fn validate_timeout_and_limits(kind: &NodeKind) -> Result<(), String> {
    let timeout = match kind {
        NodeKind::CodeStage(definition) => Some(definition.timeout_secs),
        NodeKind::HttpRequest(definition) => Some(definition.timeout_secs),
        NodeKind::GithubPr(definition) => Some(definition.timeout_secs),
        NodeKind::JiraIssue(definition) => Some(definition.timeout_secs),
        _ => None,
    };
    if let Some(timeout) = timeout
        && (timeout == 0 || timeout > 300)
    {
        return Err("stage timeout must be between 1 and 300 seconds".into());
    }
    let max_bytes = match kind {
        NodeKind::FileRead { max_bytes, .. } | NodeKind::FileCheck { max_bytes, .. } => {
            Some(*max_bytes)
        }
        _ => None,
    };
    if let Some(max_bytes) = max_bytes
        && max_bytes == 0
    {
        return Err("file size limit must be greater than zero".into());
    }
    Ok(())
}

fn validate_http_url(url: &str) -> Result<(), String> {
    let parsed = Url::parse(url).map_err(|error| format!("invalid request URL: {error}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("request URL must use http or https".into());
    }
    Ok(())
}

fn validate_github(definition: &GithubPrDefinition) -> Result<(), String> {
    if definition.gh_path.trim().is_empty() {
        return Err("GitHub CLI path must not be empty".into());
    }
    match definition.action {
        crate::model::GithubPrAction::Create => {
            if definition.title.trim().is_empty() {
                return Err("GitHub pull request title must not be empty".into());
            }
        }
        crate::model::GithubPrAction::Comment => {
            if definition.reference.trim().is_empty() {
                return Err("GitHub pull request reference must not be empty".into());
            }
        }
        crate::model::GithubPrAction::View => {}
    }
    Ok(())
}

fn validate_jira(definition: &JiraIssueDefinition) -> Result<(), String> {
    if definition.base_url.trim().is_empty() {
        return Err("Jira base URL must not be empty".into());
    }
    validate_http_url(&definition.base_url)?;
    if definition.email.trim().is_empty() {
        return Err("Jira account email must not be empty".into());
    }
    if definition.token_env.trim().is_empty() {
        return Err("Jira token environment variable must not be empty".into());
    }
    match definition.action {
        crate::model::JiraAction::Create => {
            if definition.project.trim().is_empty() {
                return Err("Jira project key must not be empty".into());
            }
            if definition.issue_type.trim().is_empty() {
                return Err("Jira issue type must not be empty".into());
            }
            if definition.summary.trim().is_empty() {
                return Err("Jira issue summary must not be empty".into());
            }
        }
        crate::model::JiraAction::Get | crate::model::JiraAction::Comment => {
            if definition.issue_key.trim().is_empty() {
                return Err("Jira issue key must not be empty".into());
            }
        }
    }
    Ok(())
}

fn validate_gate_parameters(parameters: &[HumanGateParameter]) -> Result<(), String> {
    let name_pattern = Regex::new(r"^[A-Za-z0-9_-]{1,64}$").expect("gate parameter name pattern");
    let mut names = std::collections::BTreeSet::new();
    for parameter in parameters {
        if !name_pattern.is_match(&parameter.name) {
            return Err(format!(
                "gate parameter name must match ^[A-Za-z0-9_-]{{1,64}}$: {}",
                parameter.name
            ));
        }
        if !names.insert(parameter.name.clone()) {
            return Err(format!(
                "gate parameter names must be unique: {}",
                parameter.name
            ));
        }
        if parameter.prompt.trim().is_empty() {
            return Err(format!(
                "gate parameter prompt must not be empty: {}",
                parameter.name
            ));
        }
    }
    Ok(())
}
