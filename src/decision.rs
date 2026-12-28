use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use serde::Deserialize;
use serde_json::{Value as JsonValue, json};

use crate::{
    model::{
        DecisionDefinition, DecisionMode, DecisionProvider, MAX_DECISION_OPTIONS, NodeKind, PortId,
        Predicate, Value as GraphValue,
    },
    run::{NodeFailure, NodeOutput, ReceivedValue},
};

pub const DECISION_QUESTION_ID: &str = "course_of_action";

struct Selection {
    choice: String,
    source: &'static str,
    reason: String,
    probabilities: Option<BTreeMap<String, f64>>,
    confidence: Option<f64>,
    boolean: Option<bool>,
}

pub async fn execute(
    definition: &DecisionDefinition,
    received: Vec<ReceivedValue>,
) -> Result<NodeOutput, NodeFailure> {
    let (context, state_inputs) = decision_context(&received);
    let selection = match definition.mode {
        DecisionMode::Rules => rules_selection(definition, &received),
        DecisionMode::Model => match definition.model.provider {
            DecisionProvider::SystemOne => system_one_selection(definition, state_inputs).await?,
            DecisionProvider::Chat => chat_selection(definition, &context).await?,
        },
        DecisionMode::Logic => logic_selection(definition, &received)?,
    };
    emit_selection(definition, received, selection)
}

fn decision_context(received: &[ReceivedValue]) -> (String, Vec<JsonValue>) {
    let mut context = Vec::with_capacity(received.len());
    let mut state_inputs = Vec::with_capacity(received.len());
    for item in received {
        let text = match item.value.as_ref() {
            GraphValue::Text(text) => text.clone(),
            GraphValue::Boolean(value) => value.to_string(),
            GraphValue::File(value) => value.path.display().to_string(),
            GraphValue::Image(value) => value.path.display().to_string(),
        };
        let source = item.source_title.clone();
        context.push(format!("[{source}]\n{text}"));
        state_inputs.push(json!({"source": source, "text": text}));
    }
    (context.join("\n"), state_inputs)
}

fn rules_selection(definition: &DecisionDefinition, received: &[ReceivedValue]) -> Selection {
    for (index, rule) in definition.rules.iter().enumerate() {
        let matched = received.iter().any(|value| {
            crate::run::evaluate_predicate(&rule.predicate, value.value.as_ref()).unwrap_or(false)
        });
        if matched {
            return Selection {
                choice: rule.option.clone(),
                source: "rules",
                reason: format!("rule {index} matched"),
                probabilities: None,
                confidence: None,
                boolean: None,
            };
        }
    }
    Selection {
        choice: definition.fallback.clone(),
        source: "rules",
        reason: "no rule matched; using the fallback option".to_owned(),
        probabilities: None,
        confidence: None,
        boolean: None,
    }
}

fn logic_selection(
    definition: &DecisionDefinition,
    received: &[ReceivedValue],
) -> Result<Selection, NodeFailure> {
    let result = crate::run::evaluate_logic_operation(definition.logic_operation, received)?;
    let index = if result { 0 } else { 1 };
    let option = definition
        .options
        .get(index)
        .ok_or_else(|| NodeFailure::new("decision logic mode requires exactly two options"))?;
    Ok(Selection {
        choice: option.id.clone(),
        source: "logic",
        reason: format!(
            "{} evaluated to {result}",
            crate::run::operation_label(definition.logic_operation)
        ),
        probabilities: None,
        confidence: None,
        boolean: Some(result),
    })
}

async fn system_one_selection(
    definition: &DecisionDefinition,
    state_inputs: Vec<JsonValue>,
) -> Result<Selection, NodeFailure> {
    let model = &definition.model;
    let criteria = definition
        .options
        .iter()
        .map(|option| {
            let description = if option.description.trim().is_empty() {
                JsonValue::Null
            } else {
                JsonValue::String(option.description.clone())
            };
            (option.id.clone(), description)
        })
        .collect::<serde_json::Map<String, JsonValue>>();
    let mut questions = serde_json::Map::new();
    questions.insert(
        DECISION_QUESTION_ID.to_owned(),
        json!({
            "type": "choice",
            "instructions": model.instructions,
            "criteria": criteria,
        }),
    );
    let body = json!({
        "model": model.model,
        "state": {"inputs": state_inputs},
        "questions": questions,
    });
    let bytes = post_model(model, body).await?;
    let response: WireResponse = serde_json::from_slice(&bytes)
        .map_err(|error| NodeFailure::new(format!("decision model request failed: {error}")))?;
    if response.answers.len() != 1 || !response.answers.contains_key(DECISION_QUESTION_ID) {
        return Err(NodeFailure::new(
            "decision model answered unexpected questions",
        ));
    }
    let (_, answer) = response
        .answers
        .into_iter()
        .next()
        .expect("answer key checked above");
    let (value, confidence) = answer.into_parts();
    let WireValue::Choice {
        choice,
        probabilities,
    } = value
    else {
        return Err(NodeFailure::new(
            "decision model answered unexpected questions",
        ));
    };
    if !definition.options.iter().any(|option| option.id == choice) {
        return Err(NodeFailure::new(format!(
            "decision model chose \"{choice}\", which is not one of: {}",
            option_ids(definition)
        )));
    }
    Ok(Selection {
        choice,
        source: "system_one",
        reason: "system one selection".to_owned(),
        probabilities,
        confidence,
        boolean: None,
    })
}

async fn chat_selection(
    definition: &DecisionDefinition,
    context: &str,
) -> Result<Selection, NodeFailure> {
    let model = &definition.model;
    let option_lines = definition
        .options
        .iter()
        .map(|option| {
            if option.description.trim().is_empty() {
                format!("- {}", option.id)
            } else {
                format!("- {}: {}", option.id, option.description)
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let instructions = format!(
        "{}\nChoose exactly one option id and reply with that id and nothing else.\nOptions:\n{option_lines}",
        model.instructions
    );
    let body = json!({
        "model": model.model,
        "temperature": 0,
        "messages": [
            {"role": "system", "content": instructions},
            {"role": "user", "content": context},
        ],
    });
    let bytes = post_model(model, body).await?;
    let response: ChatResponse = serde_json::from_slice(&bytes)
        .map_err(|error| NodeFailure::new(format!("decision model request failed: {error}")))?;
    let reply = response
        .choices
        .first()
        .map(|choice| choice.message.content.trim())
        .unwrap_or("");
    if reply.is_empty() {
        return Err(NodeFailure::new("decision model returned an empty reply"));
    }
    let Some(option) = definition
        .options
        .iter()
        .find(|option| option.id.eq_ignore_ascii_case(reply))
    else {
        return Err(NodeFailure::new(format!(
            "decision model replied \"{reply}\", which is not one of: {}",
            option_ids(definition)
        )));
    };
    Ok(Selection {
        choice: option.id.clone(),
        source: "chat",
        reason: reply.chars().take(200).collect(),
        probabilities: None,
        confidence: None,
        boolean: None,
    })
}

async fn post_model(
    model: &crate::model::DecisionModel,
    body: JsonValue,
) -> Result<Vec<u8>, NodeFailure> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(model.timeout_secs))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| NodeFailure::new(format!("decision model request failed: {error}")))?;
    let api_key_env = model.api_key_env.trim();
    let api_key = if api_key_env.is_empty() {
        None
    } else {
        Some(std::env::var(api_key_env).map_err(|_| {
            NodeFailure::new(format!("environment variable {api_key_env} is not set"))
        })?)
    };
    let mut request = client.post(model.endpoint.clone()).json(&body);
    if let Some(key) = api_key.as_deref() {
        request = request.bearer_auth(key);
    }
    let response = request.send().await.map_err(|error| {
        let message =
            crate::stage::redact_secrets(&error.to_string(), &[api_key.as_deref().unwrap_or("")]);
        NodeFailure::new(format!("decision model request failed: {message}"))
    })?;
    let status = response.status();
    let body = crate::stage::read_response_capped(response, crate::stage::MAX_HTTP_BODY_BYTES)
        .await
        .map_err(|error| NodeFailure::new(format!("decision model request failed: {error}")))?;
    if !status.is_success() {
        let excerpt = response_excerpt(&body, api_key.as_deref());
        return Err(NodeFailure::new(format!(
            "decision model returned HTTP {status}: {excerpt}"
        )));
    }
    Ok(body)
}

fn response_excerpt(body: &[u8], api_key: Option<&str>) -> String {
    let mut excerpt = String::from_utf8_lossy(body).into_owned();
    if let Some(key) = api_key.filter(|key| !key.is_empty()) {
        excerpt = excerpt.replace(key, "[REDACTED]");
    }
    if excerpt.len() > 4096 {
        let mut end = 4096;
        while !excerpt.is_char_boundary(end) {
            end -= 1;
        }
        excerpt.truncate(end);
    }
    excerpt
}

fn option_ids(definition: &DecisionDefinition) -> String {
    definition
        .options
        .iter()
        .map(|option| option.id.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn emit_selection(
    definition: &DecisionDefinition,
    received: Vec<ReceivedValue>,
    selection: Selection,
) -> Result<NodeOutput, NodeFailure> {
    let index = definition
        .options
        .iter()
        .position(|option| option.id == selection.choice)
        .ok_or_else(|| {
            NodeFailure::new(format!(
                "decision option \"{}\" is not configured",
                selection.choice
            ))
        })?;
    let mut emitted = BTreeMap::new();
    emitted.insert(
        PortId::Branch(index as u8),
        received
            .iter()
            .map(|value| value.value.clone())
            .collect::<Vec<_>>(),
    );
    if let Some(result) = selection.boolean {
        emitted.insert(
            PortId::Decision,
            vec![Arc::new(GraphValue::Boolean(result))],
        );
    }
    let mut response = BTreeMap::new();
    response.insert(
        "choice".to_owned(),
        JsonValue::String(selection.choice.clone()),
    );
    response.insert(
        "source".to_owned(),
        JsonValue::String(selection.source.to_owned()),
    );
    response.insert(
        "reason".to_owned(),
        JsonValue::String(selection.reason.clone()),
    );
    if let Some(probabilities) = selection.probabilities {
        response.insert("probabilities".to_owned(), json!(probabilities));
    }
    if let Some(confidence) = selection.confidence {
        response.insert("confidence".to_owned(), json!(confidence));
    }
    emitted.insert(
        PortId::Response,
        vec![Arc::new(GraphValue::Text(
            serde_json::to_string(&response).expect("decision response is serializable"),
        ))],
    );
    let selected_models = match definition.mode {
        DecisionMode::Rules | DecisionMode::Logic => Vec::new(),
        DecisionMode::Model => vec![definition.model.model.clone()],
    };
    Ok(NodeOutput {
        emitted,
        diagnostics: vec![format!(
            "decision: {} ({})",
            selection.choice, selection.source
        )],
        selected_models,
        ..NodeOutput::empty()
    })
}

pub fn validate_kind(kind: &NodeKind) -> Result<(), String> {
    match validate_fields(kind).into_iter().next() {
        Some(issue) => Err(issue.message),
        None => Ok(()),
    }
}

pub fn validate_fields(kind: &NodeKind) -> Vec<crate::run::ValidationIssue> {
    use crate::run::ValidationIssue;
    let mut issues = Vec::new();
    let mut push = |field: String, message: String| {
        issues.push(ValidationIssue::new(field, message));
    };
    let NodeKind::Decision(definition) = kind else {
        return issues;
    };
    if definition.mode == DecisionMode::Logic && definition.options.len() != 2 {
        push(
            "decision_options".to_owned(),
            "decision logic mode requires exactly two options".to_owned(),
        );
    }
    if !(2..=MAX_DECISION_OPTIONS).contains(&definition.options.len()) {
        push(
            "decision_options".to_owned(),
            format!("decision requires between 2 and {MAX_DECISION_OPTIONS} options"),
        );
    }
    let id_pattern =
        regex::Regex::new(r"^[A-Za-z0-9_-]{1,32}$").expect("decision option id regex is valid");
    let mut ids = BTreeSet::new();
    for (index, option) in definition.options.iter().enumerate() {
        if !id_pattern.is_match(&option.id) {
            push(
                format!("decision_option_{index}_id"),
                format!(
                    "decision option id must match ^[A-Za-z0-9_-]{{1,32}}$: {}",
                    option.id
                ),
            );
        } else if !ids.insert(option.id.to_lowercase()) {
            push(
                format!("decision_option_{index}_id"),
                format!("decision option ids must be unique: {}", option.id),
            );
        }
    }
    match definition.mode {
        DecisionMode::Rules => {
            for rule in &definition.rules {
                if !definition
                    .options
                    .iter()
                    .any(|option| option.id == rule.option)
                {
                    push(
                        "decision_rules".to_owned(),
                        format!("decision rule names an unknown option: {}", rule.option),
                    );
                }
            }
            if !definition
                .options
                .iter()
                .any(|option| option.id == definition.fallback)
            {
                push(
                    "decision_fallback".to_owned(),
                    format!(
                        "decision fallback names an unknown option: {}",
                        definition.fallback
                    ),
                );
            }
            for rule in &definition.rules {
                if let Predicate::Matches(pattern) = &rule.predicate
                    && let Err(error) = regex::Regex::new(pattern)
                {
                    push(
                        "decision_rules".to_owned(),
                        format!("invalid decision rule regex: {error}"),
                    );
                }
            }
        }
        DecisionMode::Model => {
            if let Err(error) = crate::stage::validate_http_url(&definition.model.endpoint) {
                push("decision_endpoint".to_owned(), error);
            }
            if definition.model.model.trim().is_empty() {
                push(
                    "decision_model".to_owned(),
                    "decision model name must not be empty".to_owned(),
                );
            }
            if !(1..=300).contains(&definition.model.timeout_secs) {
                push(
                    "timeout".to_owned(),
                    "decision timeout must be between 1 and 300 seconds".to_owned(),
                );
            }
            let key_env = definition.model.api_key_env.trim();
            if !key_env.is_empty() && key_env.chars().any(char::is_whitespace) {
                push(
                    "decision_api_key_env".to_owned(),
                    "API key environment variable name must not contain whitespace".to_owned(),
                );
            }
        }
        DecisionMode::Logic => {}
    }
    issues
}

#[derive(Deserialize)]
struct WireResponse {
    answers: BTreeMap<String, WireAnswer>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum WireAnswer {
    Nested {
        value: WireValue,
        #[serde(default)]
        confidence: Option<f64>,
    },
    Flat {
        #[serde(flatten)]
        value: WireValue,
        #[serde(default)]
        confidence: Option<f64>,
    },
}

impl WireAnswer {
    fn into_parts(self) -> (WireValue, Option<f64>) {
        match self {
            Self::Nested { value, confidence } | Self::Flat { value, confidence } => {
                (value, confidence)
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WireValue {
    Choice {
        choice: String,
        #[serde(default)]
        probabilities: Option<BTreeMap<String, f64>>,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct ChatResponse {
    #[serde(default)]
    choices: Vec<ChatChoice>,
}

#[derive(Deserialize)]
struct ChatChoice {
    message: ChatMessage,
}

#[derive(Deserialize)]
struct ChatMessage {
    #[serde(default)]
    content: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn definition_with_options(ids: &[&str]) -> DecisionDefinition {
        DecisionDefinition {
            options: ids
                .iter()
                .map(|id| crate::model::DecisionOption {
                    id: (*id).to_owned(),
                    description: String::new(),
                })
                .collect(),
            ..DecisionDefinition::default()
        }
    }

    fn model_definition() -> DecisionDefinition {
        let mut definition = definition_with_options(&["approve", "revise"]);
        definition.mode = DecisionMode::Model;
        definition.model.endpoint = "http://localhost:1234/decision".into();
        definition.model.model = "local-decider".into();
        definition
    }

    fn validation_error(definition: DecisionDefinition) -> String {
        validate_kind(&NodeKind::Decision(definition)).expect_err("invalid decision")
    }

    #[test]
    fn decision_validation_rejects_bad_option_lists_and_model_config() {
        assert_eq!(
            validation_error(definition_with_options(&["approve"])),
            "decision requires between 2 and 6 options"
        );
        assert_eq!(
            validation_error(definition_with_options(&[
                "a", "b", "c", "d", "e", "f", "g"
            ])),
            "decision requires between 2 and 6 options"
        );
        assert_eq!(
            validation_error(definition_with_options(&["approve", "bad id"])),
            "decision option id must match ^[A-Za-z0-9_-]{1,32}$: bad id"
        );
        assert_eq!(
            validation_error(definition_with_options(&["approve", "APPROVE"])),
            "decision option ids must be unique: APPROVE"
        );

        let mut unknown_rule = DecisionDefinition::default();
        unknown_rule.rules.push(crate::model::DecisionRule {
            predicate: Predicate::Contains("x".into()),
            option: "missing".into(),
        });
        assert_eq!(
            validation_error(unknown_rule),
            "decision rule names an unknown option: missing"
        );
        let mut unknown_fallback = DecisionDefinition::default();
        unknown_fallback.fallback = "missing".into();
        assert_eq!(
            validation_error(unknown_fallback),
            "decision fallback names an unknown option: missing"
        );
        let mut invalid_regex = DecisionDefinition::default();
        invalid_regex.rules.push(crate::model::DecisionRule {
            predicate: Predicate::Matches("[".into()),
            option: "approve".into(),
        });
        let regex_error = regex::Regex::new("[").expect_err("invalid regex");
        assert_eq!(
            validation_error(invalid_regex),
            format!("invalid decision rule regex: {regex_error}")
        );

        let mut bad_endpoint = model_definition();
        bad_endpoint.model.endpoint = "ftp://example.com/decision".into();
        assert_eq!(
            validation_error(bad_endpoint),
            "request URL must use http or https"
        );
        let mut empty_model = model_definition();
        empty_model.model.model.clear();
        assert_eq!(
            validation_error(empty_model),
            "decision model name must not be empty"
        );
        for timeout in [0, 301] {
            let mut bad_timeout = model_definition();
            bad_timeout.model.timeout_secs = timeout;
            assert_eq!(
                validation_error(bad_timeout),
                "decision timeout must be between 1 and 300 seconds"
            );
        }
        let mut logic = DecisionDefinition::default();
        logic.mode = DecisionMode::Logic;
        logic.options.push(crate::model::DecisionOption {
            id: "third".into(),
            description: String::new(),
        });
        assert_eq!(
            validation_error(logic),
            "decision logic mode requires exactly two options"
        );
        let mut logic = DecisionDefinition::default();
        logic.mode = DecisionMode::Logic;
        logic.model.endpoint = "not a URL".into();
        logic.model.model.clear();
        logic.model.timeout_secs = 0;
        validate_kind(&NodeKind::Decision(logic)).expect("logic ignores model configuration");
        validate_kind(&NodeKind::Decision(DecisionDefinition::default()))
            .expect("default decision validates");
    }

    fn boolean_received(values: &[bool]) -> Vec<ReceivedValue> {
        values
            .iter()
            .map(|value| ReceivedValue {
                value: Arc::new(GraphValue::Boolean(*value)),
                source_title: "test".to_owned(),
            })
            .collect()
    }

    #[test]
    fn decision_logic_operations_use_positional_true_and_false_branches() {
        for (operation, values, expected) in [
            (crate::model::LogicOperation::And, vec![true, true], true),
            (crate::model::LogicOperation::And, vec![true, false], false),
            (crate::model::LogicOperation::Or, vec![false, false], false),
            (crate::model::LogicOperation::Or, vec![false, true], true),
            (crate::model::LogicOperation::Xor, vec![true, true], false),
            (crate::model::LogicOperation::Xor, vec![true, false], true),
            (crate::model::LogicOperation::Not, vec![false], true),
            (crate::model::LogicOperation::Not, vec![true], false),
        ] {
            let mut definition = DecisionDefinition::default();
            definition.mode = DecisionMode::Logic;
            definition.logic_operation = operation;
            let selection =
                logic_selection(&definition, &boolean_received(&values)).expect("logic selection");
            assert_eq!(selection.boolean, Some(expected));
            assert_eq!(
                selection.choice,
                if expected { "approve" } else { "revise" }
            );
        }
    }

    #[test]
    fn response_excerpt_redacts_before_truncating() {
        let key = "secret-token";
        let body = format!("{}{}", "x".repeat(4090), key);
        let excerpt = response_excerpt(body.as_bytes(), Some(key));
        assert!(!excerpt.contains("secret"), "{excerpt}");
        assert!(excerpt.contains("[REDAC"), "{excerpt}");
        assert!(excerpt.len() <= 4096);
    }

    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    use std::time::Duration as StdDuration;

    struct ModelServer {
        base: String,
        paths: Arc<Mutex<Vec<String>>>,
        stop: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl ModelServer {
        fn start() -> Self {
            use std::io::{Read as _, Write as _};
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let base_thread = base.clone();
            let paths = Arc::new(Mutex::new(Vec::new()));
            let paths_thread = paths.clone();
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
                            let header_end = request
                                .windows(4)
                                .position(|w| w == b"\r\n\r\n")
                                .unwrap_or(request.len())
                                + 4;
                            let content_length = String::from_utf8_lossy(&request[..header_end])
                                .lines()
                                .find_map(|line| {
                                    let (name, value) = line.split_once(':')?;
                                    name.eq_ignore_ascii_case("content-length")
                                        .then(|| value.trim().parse::<usize>().ok())
                                        .flatten()
                                })
                                .unwrap_or(0);
                            while request.len() < header_end + content_length {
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
                            let (head, body): (String, Vec<u8>) = match path.as_str() {
                                "/redirect" => (
                                    format!(
                                        "HTTP/1.1 302 Found\r\nLocation: {base_thread}/second\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                    ),
                                    Vec::new(),
                                ),
                                "/large" => {
                                    let body = vec![b'a'; crate::stage::MAX_HTTP_BODY_BYTES + 32];
                                    (
                                        format!(
                                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                            body.len()
                                        ),
                                        body,
                                    )
                                }
                                _ => {
                                    let body =
                                        b"invalid bearer tok_decision_secret_987654321".to_vec();
                                    (
                                        format!(
                                            "HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                            body.len()
                                        ),
                                        body,
                                    )
                                }
                            };
                            let mut response = head.into_bytes();
                            response.extend_from_slice(&body);
                            let write_result = stream.write_all(&response);
                            let _ = stream.flush();
                            let _ = stream.shutdown(std::net::Shutdown::Write);
                            if let Err(error) = write_result {
                                panic!("server response write failed: {error}");
                            }
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(StdDuration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                base,
                paths,
                stop,
                thread: Some(thread),
            }
        }
    }

    impl Drop for ModelServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    #[tokio::test]
    async fn decision_model_blocks_redirects_caps_success_and_redacts_secrets() {
        let server = ModelServer::start();
        let mut model = model_definition().model;
        model.timeout_secs = 5;
        model.api_key_env = "FORSETI_TEST_DECISION_KEY".into();
        unsafe { std::env::set_var("FORSETI_TEST_DECISION_KEY", "tok_decision_secret_987654321") };

        model.endpoint = format!("{}/redirect", server.base);
        let redirect = post_model(&model, json!({}))
            .await
            .expect_err("redirect error");
        assert!(
            redirect.message.contains("HTTP 302"),
            "{}",
            redirect.message
        );

        model.endpoint = format!("{}/large", server.base);
        let large = post_model(&model, json!({}))
            .await
            .expect_err("oversize error");
        assert!(
            large.message.contains("exceeded 1048576 bytes"),
            "{}",
            large.message
        );

        model.endpoint = format!("{}/secret", server.base);
        let secret = post_model(&model, json!({}))
            .await
            .expect_err("secret error");
        assert!(
            !secret.message.contains("tok_decision_secret_987654321"),
            "{}",
            secret.message
        );
        assert!(secret.message.contains("[REDACTED]"), "{}", secret.message);

        std::thread::sleep(StdDuration::from_millis(50));
        let paths = server.paths.lock().unwrap().clone();
        assert_eq!(paths, vec!["/redirect", "/large", "/secret"]);
        unsafe { std::env::remove_var("FORSETI_TEST_DECISION_KEY") };
    }
}
