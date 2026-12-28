//! Deterministic CI/CD-style pipeline stages.
//!
//! Every stage here runs with the Forseti process's own permissions, exactly like
//! the existing `Scope`/`Media` input nodes: it is not brokered by policy and is
//! never exposed to an agent as a tool. Stages with `STAGE_OUTPUTS` emit their
//! primary payload on `Out`, the check result on `Decision`, and the same payload
//! on exactly one of `True`/`False` so downstream nodes form exclusive paths.

use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read},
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
pub const MAX_STAGE_FILE_BYTES: u64 = 16 * 1024 * 1024;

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
        NodeKind::Container(definition) => {
            container_stage(definition, &received, &label, run_working_dir).await
        }
        NodeKind::FileRead { path, max_bytes } => file_read(path, *max_bytes, run_working_dir),
        NodeKind::FileCheck {
            path,
            max_bytes,
            predicate,
        } => file_check(path, *max_bytes, predicate, run_working_dir),
        NodeKind::HttpRequest(definition) => http_request(definition, &received, &label).await,
        NodeKind::RestOutput(definition) => rest_output(definition, &received, &label).await,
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

async fn container_stage(
    definition: &crate::model::ContainerDefinition,
    received: &[ReceivedValue],
    label: &str,
    run_working_dir: &Path,
) -> Result<NodeOutput, NodeFailure> {
    let stdin = received_text(received, label)?.into_bytes();
    crate::container::execute(definition, stdin, run_working_dir)
        .await
        .map(process_output)
        .map_err(NodeFailure::new)
}

pub(crate) fn read_capped_io(path: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
    let max_bytes = max_bytes.min(MAX_STAGE_FILE_BYTES);
    let metadata = std::fs::metadata(path)?;
    if !metadata.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is not a regular file", path.display()),
        ));
    }
    if metadata.len() > max_bytes {
        return Err(oversize_file_error(path, max_bytes, metadata.len()));
    }
    let file = File::open(path)?;
    let mut bytes = Vec::with_capacity(max_bytes.min(8192) as usize);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(oversize_file_error(path, max_bytes, bytes.len() as u64));
    }
    Ok(bytes)
}

fn oversize_file_error(path: &Path, max_bytes: u64, size: u64) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "{} is {size} bytes, over the {max_bytes} byte limit",
            path.display()
        ),
    )
}

fn file_read_error(path: &Path, error: &io::Error) -> String {
    if error.kind() == io::ErrorKind::InvalidData {
        error.to_string()
    } else {
        format!("could not read {}: {error}", path.display())
    }
}

fn read_capped(path: &Path, max_bytes: u64) -> Result<Vec<u8>, String> {
    read_capped_io(path, max_bytes).map_err(|error| file_read_error(path, &error))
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
    let contents = match read_capped_io(&resolved, max_bytes) {
        Ok(bytes) => Some(String::from_utf8_lossy(&bytes).into_owned()),
        Err(error) if presence_only && error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(NodeFailure::new(file_read_error(&resolved, &error)));
        }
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
pub(crate) async fn read_response_capped(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let mut body: Vec<u8> = Vec::new();
    loop {
        let chunk = response
            .chunk()
            .await
            .map_err(|error| format!("http request failed: {error}"))?;
        let Some(chunk) = chunk else {
            break;
        };
        if body.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("http response exceeded {max_bytes} bytes"));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

pub(crate) fn redact_secrets(text: &str, secrets: &[&str]) -> String {
    let mut redacted = text.to_owned();
    for secret in secrets.iter().filter(|secret| !secret.is_empty()) {
        if redacted.contains(secret) {
            redacted = redacted.replace(secret, "[REDACTED]");
        }
    }
    redacted
}

async fn send_and_read(
    request: reqwest::RequestBuilder,
) -> Result<(StatusCode, String), NodeFailure> {
    let response = request
        .send()
        .await
        .map_err(|error| NodeFailure::new(format!("http request failed: {error}")))?;
    let status = response.status();
    let body = read_response_capped(response, MAX_HTTP_BODY_BYTES)
        .await
        .map_err(NodeFailure::new)?;
    Ok((status, String::from_utf8_lossy(&body).into_owned()))
}

fn http_client(timeout_secs: u64) -> Result<reqwest::Client, NodeFailure> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| NodeFailure::new(format!("could not create HTTP client: {error}")))
}

fn http_request_builder(
    definition: &HttpRequestDefinition,
    received: &[ReceivedValue],
    label: &str,
) -> Result<reqwest::RequestBuilder, NodeFailure> {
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
    Ok(request)
}

async fn http_request(
    definition: &HttpRequestDefinition,
    received: &[ReceivedValue],
    label: &str,
) -> Result<NodeOutput, NodeFailure> {
    let secrets = definition
        .headers
        .iter()
        .filter(|header| {
            let name = header.name.to_ascii_lowercase();
            name.contains("authorization")
                || name.contains("api-key")
                || name.contains("apikey")
                || name.contains("token")
                || name.contains("secret")
        })
        .map(|header| header.value.as_str())
        .collect::<Vec<_>>();
    let request = http_request_builder(definition, received, label)?;
    match send_and_read(request).await {
        Ok((status, payload)) => Ok(stage_output(
            redact_secrets(&payload, &secrets),
            status.is_success(),
            vec![format!("HTTP {status}")],
        )),
        Err(mut failure) => {
            failure.message = redact_secrets(&failure.message, &secrets);
            Err(failure)
        }
    }
}

pub(crate) async fn rest_output(
    definition: &HttpRequestDefinition,
    received: &[ReceivedValue],
    label: &str,
) -> Result<NodeOutput, NodeFailure> {
    let request = http_request_builder(definition, received, label)?;
    let response = request
        .send()
        .await
        .map_err(|error| NodeFailure::new(format!("http request failed: {error}")))?;
    let status = response.status();
    Ok(NodeOutput {
        diagnostics: vec![format!("HTTP {status}")],
        ..NodeOutput::empty()
    })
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
    if text.len() as u64 > MAX_STAGE_FILE_BYTES {
        return Err(NodeFailure::new(format!(
            "file write exceeds {MAX_STAGE_FILE_BYTES} bytes"
        )));
    }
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
    let mut issue_url = Url::parse(&format!("{base}/rest/api/3/issue/"))
        .map_err(|error| NodeFailure::new(format!("invalid Jira issue URL: {error}")))?;
    issue_url
        .path_segments_mut()
        .map_err(|_| NodeFailure::new("Jira base URL cannot contain path segments"))?
        .pop_if_empty();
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
        crate::model::JiraAction::Get => {
            issue_url
                .path_segments_mut()
                .map_err(|_| NodeFailure::new("Jira base URL cannot contain path segments"))?
                .push(&definition.issue_key);
            (Method::GET, issue_url.to_string(), None)
        }
        crate::model::JiraAction::Comment => {
            let body = if input.is_empty() {
                definition.description.clone()
            } else {
                input
            };
            if body.trim().is_empty() {
                return Err(NodeFailure::new("jira comment requires a body"));
            }
            {
                let mut segments = issue_url
                    .path_segments_mut()
                    .map_err(|_| NodeFailure::new("Jira base URL cannot contain path segments"))?;
                segments.push(&definition.issue_key).push("comment");
            }
            (
                Method::POST,
                issue_url.to_string(),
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
            redact_secrets(&response, &[token.as_str()]),
            status.is_success(),
            vec![format!("HTTP {status}")],
        )),
        Err(mut failure) => {
            failure.message = redact_secrets(&failure.message, &[token.as_str()]);
            Err(failure)
        }
    }
}

/// The stage's own working directory, when it configures one; `None` means the
/// run's working directory.
pub fn configured_working_dir(kind: &NodeKind) -> Option<&Path> {
    match kind {
        NodeKind::CodeStage(definition) => definition.working_dir.as_deref(),
        NodeKind::Container(definition) => Some(definition.workspace.as_path()),
        NodeKind::GithubPr(definition) => definition.working_dir.as_deref(),
        _ => None,
    }
}

/// Static checks for the pipeline kinds; existing kinds validate elsewhere and
/// return `Ok(())`.
pub fn validate_kind(kind: &NodeKind) -> Result<(), String> {
    match validate_fields(kind).into_iter().next() {
        Some(issue) => Err(issue.message),
        None => Ok(()),
    }
}

pub fn validate_fields(kind: &NodeKind) -> Vec<crate::run::ValidationIssue> {
    use crate::run::ValidationIssue;
    let mut issues = Vec::new();
    let mut push = |field: &str, message: String| {
        issues.push(ValidationIssue::new(field, message));
    };
    if let Err(error) = validate_timeout_and_limits(kind) {
        let field = match kind {
            NodeKind::FileRead { .. } | NodeKind::FileCheck { .. } => "max_bytes",
            _ => "timeout",
        };
        push(field, error);
    }
    match kind {
        NodeKind::CodeStage(definition) => {
            if definition.program.trim().is_empty() {
                push("program", "code stage program must not be empty".into());
            }
        }
        NodeKind::Container(definition) => {
            if definition.image.trim().is_empty() {
                push(
                    "container_image",
                    "container image must not be empty".into(),
                );
            } else if definition.image.trim().starts_with('-') {
                push(
                    "container_image",
                    "container image must not start with '-'".into(),
                );
            }
            if definition.command.trim().is_empty() {
                push(
                    "container_command",
                    "container command must not be empty".into(),
                );
            }
            if definition.workspace.as_os_str().is_empty() {
                push(
                    "container_workspace",
                    "container workspace must not be empty".into(),
                );
            }
        }
        NodeKind::FileRead { path, .. } | NodeKind::FileWrite { path } => {
            if path.as_os_str().is_empty() {
                push("path", "file path must not be empty".into());
            }
        }
        NodeKind::FileCheck {
            path, predicate, ..
        } => {
            if path.as_os_str().is_empty() {
                push("path", "file path must not be empty".into());
            }
            if let FilePredicate::Matches(pattern) = predicate
                && let Err(error) = Regex::new(pattern)
            {
                push("pattern", format!("invalid regular expression: {error}"));
            }
        }
        NodeKind::HttpRequest(definition) | NodeKind::RestOutput(definition) => {
            if let Err(error) = validate_http_url(&definition.url) {
                push("url", error);
            }
            for header in &definition.headers {
                if let Err(error) = HeaderName::from_bytes(header.name.as_bytes()) {
                    push("headers", format!("invalid header name: {error}"));
                }
                if let Err(error) = HeaderValue::from_str(&header.value) {
                    push("headers", format!("invalid header value: {error}"));
                }
            }
        }
        NodeKind::JsonExtract { pointer } => {
            if !pointer.is_empty() && !pointer.starts_with('/') {
                push(
                    "pointer",
                    "JSON pointer must be empty or start with /".into(),
                );
            }
        }
        NodeKind::Env { name } => {
            if name.trim().is_empty() {
                push(
                    "env_name",
                    "environment variable name must not be empty".into(),
                );
            }
        }
        NodeKind::GithubPr(definition) => {
            if let Err(error) = validate_github(definition) {
                push("github", error);
            }
        }
        NodeKind::JiraIssue(definition) => {
            if let Err(error) = validate_jira(definition) {
                push("jira", error);
            }
        }
        NodeKind::HumanGate { parameters, .. } => {
            if let Err(error) = validate_gate_parameters(parameters) {
                push("parameters", error);
            }
        }
        _ => {}
    }
    issues
}

fn validate_timeout_and_limits(kind: &NodeKind) -> Result<(), String> {
    let timeout = match kind {
        NodeKind::CodeStage(definition) => Some(definition.timeout_secs),
        NodeKind::Container(definition) => Some(definition.timeout_secs),
        NodeKind::HttpRequest(definition) => Some(definition.timeout_secs),
        NodeKind::RestOutput(definition) => Some(definition.timeout_secs),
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
    if let Some(max_bytes) = max_bytes
        && max_bytes > MAX_STAGE_FILE_BYTES
    {
        return Err(format!(
            "file size limit must not exceed {MAX_STAGE_FILE_BYTES} bytes"
        ));
    }
    Ok(())
}

pub(crate) fn validate_http_url(url: &str) -> Result<(), String> {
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
    if definition.reference.trim_start().starts_with('-') {
        return Err("GitHub pull request reference must not start with '-'".into());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_read_rejects_oversize_and_missing_files() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let path = root.path().join("large.txt");
        std::fs::write(&path, b"12345").expect("large file");
        let error = read_capped_io(&path, 4).expect_err("oversize error");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("over the 4 byte limit"));

        let missing = root.path().join("missing.txt");
        let error = read_capped_io(&missing, 4).expect_err("missing error");
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn not_exists_does_not_hide_directory_errors() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let result = file_check(root.path(), 1024, &FilePredicate::NotExists, root.path());
        assert!(result.is_err());
        assert!(
            result
                .err()
                .expect("directory failure")
                .message
                .contains("regular file")
        );

        let missing = root.path().join("missing.txt");
        let output = file_check(&missing, 1024, &FilePredicate::NotExists, root.path())
            .expect("missing path is absent");
        assert!(matches!(
            output.emitted[&PortId::Decision][0].as_ref(),
            GraphValue::Boolean(true)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn non_regular_input_is_rejected_before_reading() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let fifo = root.path().join("input.fifo");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo");
        assert!(status.success());
        let error = read_capped_io(&fifo, 1024).expect_err("FIFO error");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("regular file"));
    }

    #[test]
    fn configured_limit_and_file_write_ceiling_fail_closed() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let kind = NodeKind::FileRead {
            path: root.path().join("input.txt"),
            max_bytes: MAX_STAGE_FILE_BYTES + 1,
        };
        assert!(
            validate_kind(&kind)
                .expect_err("excessive limit")
                .contains("must not exceed")
        );

        let destination = root.path().join("destination.txt");
        let received = vec![ReceivedValue {
            value: Arc::new(GraphValue::Text(
                "x".repeat(MAX_STAGE_FILE_BYTES as usize + 1),
            )),
            source_title: "test".into(),
        }];
        let error = file_write(&destination, &received, "File Write", root.path())
            .expect_err("oversize write");
        assert_eq!(error.message, "file write exceeds 16777216 bytes");
        assert!(!destination.exists());
    }

    use std::sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    use std::time::Duration as StdDuration;

    struct Loopback {
        base: String,
        paths: Arc<Mutex<Vec<String>>>,
        second_hits: Arc<AtomicUsize>,
        stop: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Loopback {
        fn start() -> Self {
            use std::io::{Read as _, Write as _};
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let base_thread = base.clone();
            let paths = Arc::new(Mutex::new(Vec::new()));
            let paths_thread = paths.clone();
            let second_hits = Arc::new(AtomicUsize::new(0));
            let second_thread = second_hits.clone();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_thread = stop.clone();
            let thread = std::thread::spawn(move || {
                while !stop_thread.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            stream.set_nonblocking(false).unwrap();
                            stream
                                .set_read_timeout(Some(StdDuration::from_secs(2)))
                                .unwrap();
                            let mut request = Vec::new();
                            let mut chunk = [0_u8; 2048];
                            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                                let Ok(n) = stream.read(&mut chunk) else {
                                    break;
                                };
                                if n == 0 {
                                    break;
                                }
                                request.extend_from_slice(&chunk[..n]);
                            }
                            let text = String::from_utf8_lossy(&request);
                            let path = text
                                .lines()
                                .next()
                                .and_then(|line| line.split_whitespace().nth(1))
                                .unwrap_or("")
                                .to_owned();
                            paths_thread.lock().unwrap().push(path.clone());
                            let response = if path == "/redirect" {
                                format!(
                                    "HTTP/1.1 302 Found\r\nLocation: {base_thread}/second\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                )
                            } else {
                                if path == "/second" {
                                    second_thread.fetch_add(1, Ordering::SeqCst);
                                }
                                let body = b"ok";
                                format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                    body.len(),
                                    String::from_utf8_lossy(body)
                                )
                            };
                            let _ = stream.write_all(response.as_bytes());
                        }
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            std::thread::sleep(StdDuration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                base,
                paths,
                second_hits,
                stop,
                thread: Some(thread),
            }
        }
    }

    impl Drop for Loopback {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    #[tokio::test]
    async fn http_request_does_not_follow_redirects() {
        let server = Loopback::start();
        let definition = HttpRequestDefinition {
            url: format!("{}/redirect", server.base),
            method: crate::model::HttpMethod::Get,
            headers: Vec::new(),
            body: String::new(),
            timeout_secs: 5,
        };
        let output = http_request(&definition, &[], "HTTP Request")
            .await
            .expect("redirect response");
        assert!(output.diagnostics.iter().any(|line| line.contains("302")));
        std::thread::sleep(StdDuration::from_millis(100));
        assert_eq!(server.second_hits.load(Ordering::SeqCst), 0);
        assert_eq!(server.paths.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn jira_issue_key_is_encoded_as_one_path_segment() {
        let server = Loopback::start();
        unsafe { std::env::set_var("FORSETI_TEST_JIRA_TOKEN", "jira-secret-token-987") };
        let definition = JiraIssueDefinition {
            action: crate::model::JiraAction::Get,
            base_url: server.base.clone(),
            email: "ops@example.test".into(),
            token_env: "FORSETI_TEST_JIRA_TOKEN".into(),
            issue_key: "PROJ-1?x#y/z".into(),
            timeout_secs: 5,
            ..JiraIssueDefinition::default()
        };
        jira_issue(&definition, &[]).await.expect("jira request");
        let paths = server.paths.lock().unwrap();
        let path = &paths[0];
        assert!(
            path.starts_with("/rest/api/3/issue/PROJ-1%3Fx%23y%2Fz"),
            "{path}"
        );
        assert!(
            !path.contains('?'),
            "query delimiter must be encoded: {path}"
        );
        drop(paths);
        unsafe { std::env::remove_var("FORSETI_TEST_JIRA_TOKEN") };
    }

    #[test]
    fn github_option_like_reference_is_rejected() {
        let definition = GithubPrDefinition {
            action: crate::model::GithubPrAction::Comment,
            gh_path: "/usr/bin/gh".into(),
            reference: "--repo=evil".into(),
            body: "comment".into(),
            ..GithubPrDefinition::default()
        };
        assert_eq!(
            validate_github(&definition).expect_err("option reference"),
            "GitHub pull request reference must not start with '-'"
        );
    }
}
