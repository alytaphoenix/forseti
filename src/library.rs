use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::files;
use crate::model::{NodeBlueprint, NodeKind};

pub const LIBRARY_FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TemplateId(pub String);

impl TemplateId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeTemplate {
    pub id: TemplateId,
    pub name: String,
    pub description: String,
    pub blueprint: NodeBlueprint,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryFile {
    pub format_version: u32,
    pub next_template_id: u64,
    pub custom_templates: BTreeMap<TemplateId, NodeTemplate>,
    pub favorite_template_ids: Vec<TemplateId>,
}

impl Default for LibraryFile {
    fn default() -> Self {
        Self {
            format_version: LIBRARY_FORMAT_VERSION,
            next_template_id: 1,
            custom_templates: BTreeMap::new(),
            favorite_template_ids: default_favorite_ids(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    #[error("{0}")]
    Invalid(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone)]
pub struct TemplateCatalog {
    builtins: Vec<NodeTemplate>,
    file: LibraryFile,
}

impl TemplateCatalog {
    pub fn new(file: LibraryFile) -> Self {
        let mut file = file;
        migrate_favorite_ids(&mut file);
        Self {
            builtins: builtin_templates(),
            file,
        }
    }

    pub fn read_only() -> Self {
        Self::new(LibraryFile {
            favorite_template_ids: default_favorite_ids(),
            ..LibraryFile::default()
        })
    }

    pub fn file(&self) -> &LibraryFile {
        &self.file
    }

    pub fn all(&self) -> impl Iterator<Item = &NodeTemplate> {
        self.builtins
            .iter()
            .chain(self.file.custom_templates.values())
    }

    pub fn get(&self, id: &TemplateId) -> Option<&NodeTemplate> {
        self.all().find(|template| template.id == *id)
    }

    pub fn favorite_ids(&self) -> &[TemplateId] {
        &self.file.favorite_template_ids
    }

    pub fn favorites(&self) -> Vec<NodeTemplate> {
        self.file
            .favorite_template_ids
            .iter()
            .filter_map(|id| self.get(id))
            .cloned()
            .collect()
    }

    pub fn create(
        &self,
        name: &str,
        description: &str,
        blueprint: NodeBlueprint,
    ) -> Result<(LibraryFile, NodeTemplate), LibraryError> {
        let mut file = self.file.clone();
        let name = validate_new_name(self, name)?;
        let id = allocate_id(&mut file)?;
        validate_blueprint(&blueprint).map_err(LibraryError::Invalid)?;
        let template = NodeTemplate {
            id: id.clone(),
            name,
            description: description.trim().to_owned(),
            blueprint,
        };
        file.custom_templates.insert(id.clone(), template.clone());
        Ok((file, template))
    }

    pub fn duplicate(&self, id: &TemplateId) -> Result<(LibraryFile, NodeTemplate), LibraryError> {
        let source = self
            .get(id)
            .ok_or_else(|| LibraryError::Invalid("template does not exist".into()))?
            .clone();
        let mut file = self.file.clone();
        let name = unique_name(self, &format!("{} Copy", source.name));
        let new_id = allocate_id(&mut file)?;
        let template = NodeTemplate {
            id: new_id.clone(),
            name,
            description: source.description,
            blueprint: source.blueprint,
        };
        file.custom_templates
            .insert(new_id.clone(), template.clone());
        Ok((file, template))
    }

    pub fn delete(&self, id: &TemplateId) -> Result<LibraryFile, LibraryError> {
        if !self.file.custom_templates.contains_key(id) {
            return Err(LibraryError::Invalid(
                "built-in templates cannot be deleted".into(),
            ));
        }
        let mut file = self.file.clone();
        file.custom_templates.remove(id);
        file.favorite_template_ids.retain(|favorite| favorite != id);
        Ok(file)
    }

    pub fn pin(&self, id: &TemplateId) -> Result<LibraryFile, LibraryError> {
        if self.get(id).is_none() {
            return Err(LibraryError::Invalid("template does not exist".into()));
        }
        let mut file = self.file.clone();
        if !file.favorite_template_ids.contains(id) {
            file.favorite_template_ids.push(id.clone());
        }
        Ok(file)
    }

    pub fn unpin(&self, id: &TemplateId) -> Result<LibraryFile, LibraryError> {
        let mut file = self.file.clone();
        file.favorite_template_ids.retain(|favorite| favorite != id);
        Ok(file)
    }
}

pub fn library_path() -> PathBuf {
    directories::ProjectDirs::from("com", "Forseti", "Forseti")
        .map(|dirs| dirs.config_dir().join("library.json"))
        .unwrap_or_else(|| PathBuf::from("library.json"))
}

pub fn load_library(path: &Path) -> Result<LibraryFile, LibraryError> {
    if !path.exists() {
        return Ok(LibraryFile::default());
    }
    let file: LibraryFile = serde_json::from_slice(&std::fs::read(path)?)?;
    validate_library_file(&file)?;
    Ok(file)
}

pub fn save_library(path: &Path, file: &LibraryFile) -> Result<(), LibraryError> {
    validate_library_file(file)?;
    files::write_atomic(path, serde_json::to_vec_pretty(file)?.as_slice())?;
    Ok(())
}

fn validate_library_file(file: &LibraryFile) -> Result<(), LibraryError> {
    if file.format_version != LIBRARY_FORMAT_VERSION {
        return Err(LibraryError::Invalid(format!(
            "unsupported library format version {}",
            file.format_version
        )));
    }
    if file.next_template_id == 0 || file.next_template_id == u64::MAX {
        return Err(LibraryError::Invalid(
            "library next_template_id is invalid".into(),
        ));
    }
    let mut names: BTreeSet<String> = builtin_templates()
        .into_iter()
        .map(|template| normalize_name(&template.name))
        .collect();
    for (key, template) in &file.custom_templates {
        if key != &template.id {
            return Err(LibraryError::Invalid(format!(
                "library map key {} does not match template id",
                key.as_str()
            )));
        }
        if !template.id.as_str().starts_with("user:") {
            return Err(LibraryError::Invalid(
                "custom template IDs must use the user: prefix".into(),
            ));
        }
        let numeric = template.id.as_str()["user:".len()..]
            .parse::<u64>()
            .map_err(|_| {
                LibraryError::Invalid(format!(
                    "invalid custom template id {}",
                    template.id.as_str()
                ))
            })?;
        if template.id.as_str() != format!("user:{numeric}") {
            return Err(LibraryError::Invalid(
                "custom template id is not canonical".into(),
            ));
        }
        if numeric >= file.next_template_id {
            return Err(LibraryError::Invalid(
                "custom template id is not below next_template_id".into(),
            ));
        }
        if template.name.trim().is_empty() {
            return Err(LibraryError::Invalid(
                "template names must not be blank".into(),
            ));
        }
        if !names.insert(normalize_name(&template.name)) {
            return Err(LibraryError::Invalid(format!(
                "duplicate template name {}",
                template.name
            )));
        }
        validate_blueprint(&template.blueprint).map_err(LibraryError::Invalid)?;
    }
    let mut favorites = BTreeSet::new();
    for id in &file.favorite_template_ids {
        if !favorites.insert(id.clone()) {
            return Err(LibraryError::Invalid(
                "duplicate favorite template id".into(),
            ));
        }
    }
    Ok(())
}

fn validate_blueprint(blueprint: &NodeBlueprint) -> Result<(), String> {
    match &blueprint.kind {
        NodeKind::Scope {
            max_file_bytes,
            max_total_bytes,
            ..
        } if *max_file_bytes == 0 || *max_total_bytes == 0 => {
            Err("scope byte limits must be greater than zero".into())
        }
        NodeKind::Tool(tool) => {
            if !regex::Regex::new(r"^[A-Za-z0-9_-]{1,64}$")
                .expect("tool name regex")
                .is_match(&tool.name)
            {
                return Err(
                    "tool name must contain only letters, numbers, underscore, or hyphen".into(),
                );
            }
            if tool.timeout_secs == 0 || tool.timeout_secs > 300 {
                return Err("tool timeout must be between 1 and 300 seconds".into());
            }
            if !tool.parameters.is_object() {
                return Err("tool parameter schema must be a JSON object".into());
            }
            Ok(())
        }
        NodeKind::WorkflowTool(tool) => {
            if !regex::Regex::new(r"^[A-Za-z0-9_-]{1,64}$")
                .expect("workflow tool name regex")
                .is_match(&tool.name)
            {
                return Err(
                    "tool name must contain only letters, numbers, underscore, or hyphen".into(),
                );
            }
            Ok(())
        }
        NodeKind::Conditional {
            predicate: crate::model::Predicate::Matches(pattern),
        } => {
            regex::Regex::new(pattern)
                .map_err(|error| format!("invalid conditional regex: {error}"))?;
            Ok(())
        }
        NodeKind::Decision(_) => crate::decision::validate_kind(&blueprint.kind),
        NodeKind::WebhookTrigger(_) => crate::webhook::validate_kind(&blueprint.kind),
        NodeKind::Contract(_) => crate::contract::validate_kind(&blueprint.kind),
        kind => crate::stage::validate_kind(kind),
    }
}

fn validate_new_name(catalog: &TemplateCatalog, name: &str) -> Result<String, LibraryError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(LibraryError::Invalid(
            "template name must not be blank".into(),
        ));
    }
    let normalized = normalize_name(name);
    if catalog
        .all()
        .any(|template| normalize_name(&template.name) == normalized)
    {
        return Err(LibraryError::Invalid(format!(
            "a template named {name} already exists"
        )));
    }
    Ok(name.to_owned())
}

fn unique_name(catalog: &TemplateCatalog, base: &str) -> String {
    let existing: BTreeSet<String> = catalog
        .all()
        .map(|template| normalize_name(&template.name))
        .collect();
    let normalized_base = normalize_name(base);
    if !existing.contains(&normalized_base) {
        return base.to_owned();
    }
    (2_u64..)
        .find_map(|suffix| {
            let candidate = format!("{base} {suffix}");
            (!existing.contains(&normalize_name(&candidate))).then_some(candidate)
        })
        .expect("u64 template-name suffix exhausted")
}

fn normalize_name(name: &str) -> String {
    name.trim().to_lowercase()
}

fn allocate_id(file: &mut LibraryFile) -> Result<TemplateId, LibraryError> {
    let id = TemplateId::new(format!("user:{}", file.next_template_id));
    if file.custom_templates.contains_key(&id) {
        return Err(LibraryError::Invalid(
            "the next template id collides with an existing template".into(),
        ));
    }
    if file.next_template_id == u64::MAX {
        return Err(LibraryError::Invalid(
            "library template-id space is exhausted".into(),
        ));
    }
    file.next_template_id += 1;
    Ok(id)
}

fn default_favorite_ids() -> Vec<TemplateId> {
    [
        "builtin:chat",
        "builtin:start",
        "builtin:agent-auto",
        "builtin:tool-command",
        "builtin:output-text",
        "builtin:end",
    ]
    .into_iter()
    .map(TemplateId::new)
    .collect()
}

/// Libraries saved before Start and End pinned the boundary blocks by their old
/// template ids.
const LEGACY_BOUNDARY_TEMPLATES: [(&str, &str); 2] = [
    ("builtin:agent-input", "builtin:start"),
    ("builtin:agent-output", "builtin:end"),
];

fn migrate_favorite_ids(file: &mut LibraryFile) {
    let mut seen = BTreeSet::new();
    file.favorite_template_ids = file
        .favorite_template_ids
        .iter()
        .map(|id| {
            LEGACY_BOUNDARY_TEMPLATES
                .into_iter()
                .find(|(legacy, _)| *legacy == id.as_str())
                .map_or_else(|| id.clone(), |(_, current)| TemplateId::new(current))
        })
        .filter(|id| seen.insert(id.clone()))
        .collect();
}

pub fn builtin_templates() -> Vec<NodeTemplate> {
    let entries: [(&str, &str, &str, NodeKind); 41] = [
        (
            "builtin:git",
            "Git",
            "Commit or push changes with durable review and recovery state.",
            NodeKind::Git(crate::model::GitDefinition::default()),
        ),
        (
            "builtin:contract",
            "Contract",
            "Compose ordered instructions, skill files, and dynamic input for an agent.",
            NodeKind::Contract(crate::model::ContractDefinition::default()),
        ),
        (
            "builtin:chat",
            "Chat",
            "Send typed text into a workflow.",
            NodeKind::Chat {
                text: String::new(),
            },
        ),
        (
            "builtin:image",
            "Image",
            "Load a PNG, JPEG, GIF, or WebP image.",
            NodeKind::Image {
                path: PathBuf::new(),
            },
        ),
        (
            "builtin:scope",
            "Scope",
            "Collect repository-aware UTF-8 scope into one text value.",
            NodeKind::Scope {
                root: PathBuf::new(),
                max_file_bytes: 262_144,
                max_total_bytes: 2_097_152,
            },
        ),
        (
            "builtin:media",
            "Media",
            "Read any file as a media value.",
            NodeKind::Media {
                path: PathBuf::new(),
            },
        ),
        (
            "builtin:agent-auto",
            "Switchyard Auto Agent",
            "Route between efficient and capable OpenAI-compatible models.",
            NodeKind::Agent(crate::model::AgentDefinition::default()),
        ),
        (
            "builtin:agent-external",
            "External MCP Agent",
            "Run a deferred external agent through the Forseti MCP broker.",
            NodeKind::Agent(crate::model::AgentDefinition {
                agent_id: "researcher".into(),
                mode: crate::model::AgentMode::External,
                ..crate::model::AgentDefinition::default()
            }),
        ),
        (
            "builtin:agent-orchestrator",
            "Orchestrator",
            "Coordinate disconnected external workers through Forseti MCP; connect a data input and data output before validation passes.",
            NodeKind::Agent(crate::model::AgentDefinition {
                agent_id: "orchestrator".into(),
                mode: crate::model::AgentMode::Orchestrator,
                system_prompt: "You are the Forseti coordinator. First call forseti_orchestrator_workers. Delegate work with forseti_delegate, wait and collect results with forseti_collect_tasks, then call forseti_complete with the final answer. Do not delegate to yourself.".into(),
                ..crate::model::AgentDefinition::default()
            }),
        ),
        (
            "builtin:agent-group",
            "Agent Group",
            "Run declared external agents sequentially or concurrently.",
            NodeKind::AgentGroup(crate::model::AgentGroupDefinition {
                members: vec![crate::model::AgentMember {
                    agent_id: "researcher".into(),
                    instructions: "Complete the assigned work.".into(),
                }],
                ..crate::model::AgentGroupDefinition::default()
            }),
        ),
        (
            "builtin:tool-command",
            "Command Tool",
            "Expose a local command to one or more agents.",
            NodeKind::Tool(crate::model::CommandTool::default()),
        ),
        (
            "builtin:logic-and",
            "Logic And",
            "Require every received Boolean decision.",
            NodeKind::Logic {
                operation: crate::model::LogicOperation::And,
            },
        ),
        (
            "builtin:logic-or",
            "Logic Or",
            "Require at least one received Boolean decision.",
            NodeKind::Logic {
                operation: crate::model::LogicOperation::Or,
            },
        ),
        (
            "builtin:logic-xor",
            "Logic Xor",
            "Succeed for an odd number of true decisions.",
            NodeKind::Logic {
                operation: crate::model::LogicOperation::Xor,
            },
        ),
        (
            "builtin:logic-not",
            "Logic Not",
            "Invert exactly one Boolean decision.",
            NodeKind::Logic {
                operation: crate::model::LogicOperation::Not,
            },
        ),
        (
            "builtin:conditional-contains",
            "Conditional Contains",
            "Route text that contains a case-sensitive phrase.",
            NodeKind::Conditional {
                predicate: crate::model::Predicate::Contains(String::new()),
            },
        ),
        (
            "builtin:conditional-equals",
            "Conditional Equals",
            "Route text that exactly equals a phrase.",
            NodeKind::Conditional {
                predicate: crate::model::Predicate::Equals(String::new()),
            },
        ),
        (
            "builtin:conditional-matches",
            "Conditional Matches",
            "Route text matching a regular expression.",
            NodeKind::Conditional {
                predicate: crate::model::Predicate::Matches(String::new()),
            },
        ),
        (
            "builtin:conditional-is-empty",
            "Conditional Is Empty",
            "Route empty text.",
            NodeKind::Conditional {
                predicate: crate::model::Predicate::IsEmpty,
            },
        ),
        (
            "builtin:conditional-is-true",
            "Conditional Is True",
            "Route true Boolean decisions.",
            NodeKind::Conditional {
                predicate: crate::model::Predicate::IsTrue,
            },
        ),
        (
            "builtin:human-gate",
            "Human Gate",
            "Pause for explicit approval or rejection.",
            NodeKind::HumanGate {
                instructions: String::new(),
                parameters: Vec::new(),
            },
        ),
        (
            "builtin:decision",
            "Decision",
            "Pick the next branch from ordered rules or a decision model.",
            NodeKind::Decision(crate::model::DecisionDefinition::default()),
        ),
        (
            "builtin:webhook-trigger",
            "Webhook Trigger",
            "Receive an authenticated localhost POST and start a durable run.",
            NodeKind::WebhookTrigger(crate::model::WebhookTriggerDefinition::default()),
        ),
        (
            "builtin:output-text",
            "Text Output",
            "Display text or boolean results.",
            NodeKind::TextOutput,
        ),
        (
            "builtin:rest-output",
            "REST Output",
            "Fire an HTTP request and record its status without emitting a response body.",
            NodeKind::RestOutput(crate::model::HttpRequestDefinition::default()),
        ),
        (
            "builtin:output-code",
            "Code Output",
            "Display text as highlighted code.",
            NodeKind::CodeOutput {
                language: "rust".into(),
            },
        ),
        (
            "builtin:output-image",
            "Image Output",
            "Display and save received images.",
            NodeKind::ImageOutput,
        ),
        (
            "builtin:output-media",
            "Media Output",
            "Display and save received files.",
            NodeKind::MediaOutput,
        ),
        (
            "builtin:start",
            "Start",
            "Choose the external agent or the chat, and declare the values it hands over.",
            NodeKind::Start(crate::model::StartDefinition::default()),
        ),
        (
            "builtin:end",
            "End",
            "Return the finished text to the agent or the chat that started the run.",
            NodeKind::End(crate::model::EndDefinition::default()),
        ),
        (
            "builtin:workflow-tool",
            "Workflow Tool",
            "Expose a saved callable workflow to an agent.",
            NodeKind::WorkflowTool(crate::model::WorkflowToolDefinition::default()),
        ),
        (
            "builtin:code-stage",
            "Code Stage",
            "Run a program with received text on stdin; exit status routes the path.",
            NodeKind::CodeStage(crate::model::CodeStageDefinition::default()),
        ),
        (
            "builtin:container",
            "Container",
            "Run an isolated command in a Lima container with only an explicit workspace mounted.",
            NodeKind::Container(crate::model::ContainerDefinition::default()),
        ),
        (
            "builtin:file-read",
            "File Read",
            "Read a UTF-8 file into text.",
            NodeKind::FileRead {
                path: PathBuf::new(),
                max_bytes: crate::model::DEFAULT_STAGE_MAX_BYTES,
            },
        ),
        (
            "builtin:file-check",
            "File Check",
            "Test a file and route on the result.",
            NodeKind::FileCheck {
                path: PathBuf::new(),
                max_bytes: crate::model::DEFAULT_STAGE_MAX_BYTES,
                predicate: crate::model::FilePredicate::default(),
            },
        ),
        (
            "builtin:http-request",
            "HTTP Request",
            "Call an HTTP endpoint; the status code routes the path.",
            NodeKind::HttpRequest(crate::model::HttpRequestDefinition::default()),
        ),
        (
            "builtin:json-extract",
            "JSON Extract",
            "Read one value out of received JSON with an RFC 6901 pointer.",
            NodeKind::JsonExtract {
                pointer: String::new(),
            },
        ),
        (
            "builtin:file-write",
            "File Write",
            "Write received text to a file atomically.",
            NodeKind::FileWrite {
                path: PathBuf::new(),
            },
        ),
        (
            "builtin:env",
            "Environment Variable",
            "Read an environment variable into text.",
            NodeKind::Env {
                name: String::new(),
            },
        ),
        (
            "builtin:github-pr",
            "GitHub PR",
            "Create, comment on, or view a pull request with the gh CLI.",
            NodeKind::GithubPr(crate::model::GithubPrDefinition::default()),
        ),
        (
            "builtin:jira-issue",
            "Jira Issue",
            "Create, read, or comment on a Jira issue.",
            NodeKind::JiraIssue(crate::model::JiraIssueDefinition::default()),
        ),
    ];
    entries
        .into_iter()
        .map(|(id, name, description, kind)| NodeTemplate {
            id: TemplateId::new(id),
            name: name.into(),
            description: description.into(),
            blueprint: NodeBlueprint::new(kind),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AgentDefinition, CommandTool, WorkflowToolDefinition};
    use tempfile::TempDir;

    #[test]
    fn pipeline_stages_are_builtins_in_the_pipeline_category() {
        let expected = [
            ("builtin:code-stage", "Code Stage", "Pipeline"),
            ("builtin:file-read", "File Read", "Input"),
            ("builtin:file-check", "File Check", "Pipeline"),
            ("builtin:http-request", "HTTP Request", "Pipeline"),
            ("builtin:json-extract", "JSON Extract", "Pipeline"),
            ("builtin:file-write", "File Write", "Pipeline"),
            ("builtin:env", "Environment Variable", "Input"),
            ("builtin:github-pr", "GitHub PR", "Pipeline"),
            ("builtin:jira-issue", "Jira Issue", "Pipeline"),
        ];
        let catalog = builtin_templates();
        for (id, name, category) in expected {
            let template = catalog
                .iter()
                .find(|template| template.id.as_str() == id)
                .unwrap_or_else(|| panic!("{id} is missing from the builtin catalog"));
            assert_eq!(template.name, name);
            assert_eq!(template.blueprint.kind.template_category(), category);
            assert!(!template.description.is_empty());
        }
    }

    #[test]
    fn contract_builtin_is_in_the_agent_category() {
        let catalog = builtin_templates();
        let template = catalog
            .iter()
            .find(|template| template.id.as_str() == "builtin:contract")
            .expect("Contract builtin");
        assert_eq!(template.blueprint.kind.template_category(), "Agent");
        assert!(!template.description.is_empty());
    }

    #[test]
    fn decision_builtin_is_in_the_control_category() {
        let catalog = builtin_templates();
        let template = catalog
            .iter()
            .find(|template| template.id.as_str() == "builtin:decision")
            .expect("Decision builtin");
        assert_eq!(template.name, "Decision");
        assert_eq!(template.blueprint.kind.template_category(), "Control");
        assert!(!template.description.is_empty());
    }

    #[test]
    fn trigger_container_and_rest_output_builtins_have_distinct_categories() {
        let catalog = builtin_templates();
        for (id, category) in [
            ("builtin:webhook-trigger", "Triggers"),
            ("builtin:container", "Pipeline"),
            ("builtin:rest-output", "Output"),
        ] {
            let template = catalog
                .iter()
                .find(|template| template.id.as_str() == id)
                .unwrap_or_else(|| panic!("{id} is missing from the builtin catalog"));
            assert_eq!(template.blueprint.kind.template_category(), category);
        }
    }

    #[test]
    fn custom_agent_and_tool_round_trip_with_ordered_favorites() {
        let root = TempDir::new().expect("tempdir");
        let path = root.path().join("library.json");
        let mut initial = LibraryFile::default();
        initial.favorite_template_ids.clear();
        let catalog = TemplateCatalog::new(initial);
        let (file, agent) = catalog
            .create(
                "Agent preset",
                "capable",
                NodeBlueprint::new(NodeKind::Agent(AgentDefinition {
                    base_url: "http://localhost".into(),
                    api_key_env: "TEST_KEY".into(),
                    efficient_model: "small".into(),
                    capable_model: "large".into(),
                    system_prompt: "think".into(),
                    ..AgentDefinition::default()
                })),
            )
            .expect("create agent");
        let catalog = TemplateCatalog::new(file);
        let (file, tool) = catalog
            .create(
                "Tool preset",
                "echo",
                NodeBlueprint::new(NodeKind::Tool(CommandTool {
                    name: "echo".into(),
                    description: "Echo".into(),
                    parameters: serde_json::json!({"type":"object"}),
                    program: "/bin/cat".into(),
                    args: vec!["one".into()],
                    working_dir: Some("/tmp".into()),
                    timeout_secs: 12,
                })),
            )
            .expect("create tool");
        let catalog = TemplateCatalog::new(file);
        let file = catalog.pin(&agent.id).expect("pin agent");
        let file = TemplateCatalog::new(file).pin(&tool.id).expect("pin tool");
        save_library(&path, &file).expect("save");
        let loaded = load_library(&path).expect("load");
        assert_eq!(loaded, file);
        assert_eq!(TemplateCatalog::new(loaded).favorites(), vec![agent, tool]);
    }

    #[test]
    fn custom_decision_and_webhook_templates_round_trip() {
        let root = TempDir::new().expect("tempdir");
        let path = root.path().join("library.json");
        let catalog = TemplateCatalog::new(LibraryFile::default());
        let mut decision = crate::model::DecisionDefinition::default();
        decision.options[0].id = "ship".into();
        decision.options[1].id = "hold".into();
        decision.fallback = "hold".into();
        let (file, decision_template) = catalog
            .create(
                "Release decision",
                "custom options",
                NodeBlueprint::new(NodeKind::Decision(decision)),
            )
            .expect("create decision");
        let catalog = TemplateCatalog::new(file);
        let (file, webhook_template) = catalog
            .create(
                "Webhook preset",
                "custom hook",
                NodeBlueprint::new(NodeKind::WebhookTrigger(
                    crate::model::WebhookTriggerDefinition {
                        path: "/hooks/release".into(),
                        token_env: "RELEASE_WEBHOOK_TOKEN".into(),
                    },
                )),
            )
            .expect("create webhook");
        save_library(&path, &file).expect("save library");
        let loaded = load_library(&path).expect("load library");
        assert_eq!(loaded, file);
        let catalog = TemplateCatalog::new(loaded);
        assert_eq!(catalog.get(&decision_template.id), Some(&decision_template));
        assert_eq!(catalog.get(&webhook_template.id), Some(&webhook_template));
    }

    #[test]
    fn builtins_are_regenerated_and_deleting_custom_entry_removes_favorite() {
        let root = TempDir::new().expect("tempdir");
        let path = root.path().join("library.json");
        let catalog = TemplateCatalog::new(LibraryFile::default());
        let (file, custom) = catalog
            .create("Custom", "", NodeBlueprint::new(NodeKind::TextOutput))
            .expect("create");
        let catalog = TemplateCatalog::new(file);
        let file = catalog.pin(&custom.id).expect("pin");
        save_library(&path, &file).expect("save");
        let text = std::fs::read_to_string(&path).expect("read");
        let json: serde_json::Value = serde_json::from_str(&text).expect("json");
        assert!(
            json["custom_templates"]
                .as_object()
                .expect("custom map")
                .keys()
                .all(|id| !id.starts_with("builtin:"))
        );

        let catalog = TemplateCatalog::new(load_library(&path).expect("load"));
        let file = catalog.delete(&custom.id).expect("delete");
        assert!(!file.favorite_template_ids.contains(&custom.id));
        assert!(!file.custom_templates.contains_key(&custom.id));
    }

    #[test]
    fn orchestrator_builtin_has_stable_id_and_prompt() {
        let builtins = builtin_templates();
        let template = builtins
            .iter()
            .find(|template| template.id.as_str() == "builtin:agent-orchestrator")
            .expect("orchestrator builtin");
        assert_eq!(template.name, "Orchestrator");
        let NodeKind::Agent(agent) = &template.blueprint.kind else {
            panic!("expected an agent template");
        };
        assert_eq!(agent.agent_id, "orchestrator");
        assert_eq!(agent.mode, crate::model::AgentMode::Orchestrator);
        assert_eq!(agent.start, crate::model::StartPolicy::Immediate);
        assert_eq!(
            agent.system_prompt,
            "You are the Forseti coordinator. First call forseti_orchestrator_workers. Delegate work with forseti_delegate, wait and collect results with forseti_collect_tasks, then call forseti_complete with the final answer. Do not delegate to yourself."
        );
        assert!(!template.description.is_empty());
        let catalog = TemplateCatalog::new(LibraryFile::default());
        assert!(
            !catalog
                .favorite_ids()
                .iter()
                .any(|id| id.as_str() == "builtin:agent-orchestrator")
        );
    }

    #[test]
    fn start_end_builtins_and_favorites() {
        let builtins = builtin_templates();
        for (id, name) in [
            ("builtin:start", "Start"),
            ("builtin:end", "End"),
            ("builtin:workflow-tool", "Workflow Tool"),
        ] {
            assert!(
                builtins
                    .iter()
                    .any(|template| template.id.as_str() == id && template.name == name),
                "missing builtin {id}"
            );
        }
        let catalog = TemplateCatalog::new(LibraryFile::default());
        assert_eq!(
            catalog
                .favorites()
                .iter()
                .map(|template| template.id.as_str())
                .collect::<Vec<_>>(),
            vec![
                "builtin:chat",
                "builtin:start",
                "builtin:agent-auto",
                "builtin:tool-command",
                "builtin:output-text",
                "builtin:end",
            ]
        );
        let legacy = LibraryFile {
            favorite_template_ids: [
                "builtin:agent-input",
                "builtin:start",
                "builtin:agent-auto",
                "builtin:agent-output",
            ]
            .into_iter()
            .map(TemplateId::new)
            .collect(),
            ..LibraryFile::default()
        };
        assert_eq!(
            TemplateCatalog::new(legacy)
                .favorites()
                .iter()
                .map(|template| template.id.as_str())
                .collect::<Vec<_>>(),
            vec!["builtin:start", "builtin:agent-auto", "builtin:end"],
            "old favourite lists keep pointing at the parts that replaced them"
        );
        assert!(
            catalog
                .create(
                    "Nested workflow",
                    "",
                    NodeBlueprint::new(NodeKind::WorkflowTool(WorkflowToolDefinition {
                        name: "not a valid name".into(),
                        ..Default::default()
                    })),
                )
                .is_err()
        );
        assert!(
            catalog
                .create(
                    "Nested workflow",
                    "",
                    NodeBlueprint::new(NodeKind::WorkflowTool(WorkflowToolDefinition {
                        name: "nested_summarize".into(),
                        ..Default::default()
                    })),
                )
                .is_ok()
        );
    }

    #[test]
    fn invalid_duplicates_versions_and_ids_are_rejected() {
        let catalog = TemplateCatalog::new(LibraryFile::default());
        assert!(
            catalog
                .create("  ", "", NodeBlueprint::new(NodeKind::TextOutput))
                .is_err()
        );
        assert!(
            catalog
                .create("Chat", "", NodeBlueprint::new(NodeKind::TextOutput))
                .is_err()
        );
        let file = LibraryFile {
            format_version: 2,
            ..LibraryFile::default()
        };
        assert!(
            validate_library_file(&file)
                .unwrap_err()
                .to_string()
                .contains("format")
        );
        let mut file = LibraryFile::default();
        file.next_template_id = 2;
        file.custom_templates.insert(
            TemplateId::new("user:1"),
            NodeTemplate {
                id: TemplateId::new("user:1"),
                name: "x".into(),
                description: String::new(),
                blueprint: NodeBlueprint::new(NodeKind::TextOutput),
            },
        );
        file.favorite_template_ids = vec![TemplateId::new("user:1"), TemplateId::new("user:1")];
        assert!(
            validate_library_file(&file)
                .unwrap_err()
                .to_string()
                .contains("favorite")
        );
        let mut file = LibraryFile::default();
        file.custom_templates.insert(
            TemplateId::new("user:2"),
            NodeTemplate {
                id: TemplateId::new("user:2"),
                name: "x".into(),
                description: String::new(),
                blueprint: NodeBlueprint::new(NodeKind::TextOutput),
            },
        );
        assert!(
            validate_library_file(&file)
                .unwrap_err()
                .to_string()
                .contains("next_template_id")
        );
    }

    #[test]
    fn unknown_favorite_ids_are_ignored() {
        let mut file = LibraryFile::default();
        file.favorite_template_ids
            .push(TemplateId::new("builtin:removed"));
        validate_library_file(&file).expect("valid");
        let catalog = TemplateCatalog::new(file);
        assert!(
            catalog
                .favorites()
                .iter()
                .all(|template| template.id.as_str() != "builtin:removed")
        );
    }
}
