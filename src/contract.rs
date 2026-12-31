use std::path::Path;

use crate::{
    model::{ContractDefinition, ContractSection, NodeKind, Value as GraphValue, Workflow},
    run::{NodeFailure, ReceivedValue, ValidationIssue},
};

pub const MAX_RENDERED_BYTES: usize = 1024 * 1024;

/// Resolve skill paths on the runner's cloned workflow. The saved workflow in
/// the store and the editor continues to contain the original paths.
pub(crate) fn resolve_skills(workflow: &mut Workflow, run_working_dir: &Path) -> Result<(), String> {
    for node in workflow.nodes.values_mut() {
        let NodeKind::Contract(definition) = &mut node.kind else {
            continue;
        };
        let mut total_skill_bytes = 0_usize;
        for section in &mut definition.sections {
            let ContractSection::Skill(path) = section else {
                continue;
            };
            let path = path.clone();
            let text = crate::agent::load_skill(&path, run_working_dir)?;
            total_skill_bytes = total_skill_bytes.saturating_add(text.len());
            if total_skill_bytes > crate::agent::MAX_TOTAL_SKILL_BYTES {
                return Err(format!(
                    "skills exceed {} total bytes",
                    crate::agent::MAX_TOTAL_SKILL_BYTES
                ));
            }
            *section = ContractSection::Static(format!(
                "## Skill: {}\n\n{}",
                path.display(),
                text
            ));
        }
    }
    Ok(())
}

pub fn validate_definition(definition: &ContractDefinition) -> Result<(), String> {
    if definition.sections.is_empty() {
        return Err("Contract requires at least one section".into());
    }
    let mut inputs = 0;
    for section in &definition.sections {
        match section {
            ContractSection::Static(text) if text.trim().is_empty() => {
                return Err("Contract static sections must not be blank".into());
            }
            ContractSection::Input => inputs += 1,
            _ => {}
        }
    }
    if inputs > 1 {
        return Err("Contract allows at most one Input section".into());
    }
    Ok(())
}

pub fn validate_fields(kind: &NodeKind) -> Vec<ValidationIssue> {
    let NodeKind::Contract(definition) = kind else {
        return Vec::new();
    };
    validate_definition(definition)
        .err()
        .map(|message| vec![ValidationIssue::new("contract", message)])
        .unwrap_or_default()
}

pub fn validate_kind(kind: &NodeKind) -> Result<(), String> {
    let NodeKind::Contract(definition) = kind else {
        return Ok(());
    };
    validate_definition(definition)
}

/// Render a resolved Contract in declaration order. Skill sections have already
/// been replaced with Static sections on the cloned runner workflow.
pub fn render(
    definition: &ContractDefinition,
    received: &[ReceivedValue],
) -> Result<String, NodeFailure> {
    validate_definition(definition).map_err(NodeFailure::new)?;
    if let Some(invalid) = received.iter().find(|received| {
        !matches!(received.value.as_ref(), GraphValue::Text(_))
    }) {
        return Err(NodeFailure::new(format!(
            "Contract requires Text input; received {}",
            invalid.value.data_type().label()
        )));
    }

    let mut has_input = false;
    let mut sections = Vec::with_capacity(definition.sections.len());
    for section in &definition.sections {
        match section {
            ContractSection::Static(text) => sections.push(text.clone()),
            ContractSection::Skill(path) => {
                return Err(NodeFailure::new(format!(
                    "Contract skill {} was not resolved",
                    path.display()
                )));
            }
            ContractSection::Input => {
                has_input = true;
                if received.is_empty() {
                    return Err(NodeFailure::new("Contract Input requires received text"));
                }
                let text = received
                    .iter()
                    .map(|received| match received.value.as_ref() {
                        GraphValue::Text(text) => text.clone(),
                        _ => unreachable!("non-Text input rejected above"),
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                sections.push(text);
            }
        }
    }
    if !has_input && !received.is_empty() {
        return Err(NodeFailure::new(
            "Contract received input without an Input section",
        ));
    }
    let rendered = sections.join("\n\n");
    if rendered.trim().is_empty() {
        return Err(NodeFailure::new("Contract rendered content is empty"));
    }
    if rendered.len() > MAX_RENDERED_BYTES {
        return Err(NodeFailure::new(format!(
            "Contract rendered content exceeds {MAX_RENDERED_BYTES} bytes"
        )));
    }
    Ok(rendered)
}

#[cfg(test)]
mod tests {
    use std::{path::PathBuf, sync::Arc};

    use super::*;
    use crate::model::{Node, NodeId, Point, Value};

    fn received(text: &str) -> ReceivedValue {
        ReceivedValue {
            value: Arc::new(Value::Text(text.to_owned())),
            source_title: "Start".into(),
        }
    }

    #[test]
    fn renders_sections_in_order() {
        let dir = tempfile::tempdir().expect("tempdir");
        let skill = dir.path().join("SKILL.md");
        std::fs::write(&skill, "skill contents").expect("skill");
        let definition = ContractDefinition {
            sections: vec![
                ContractSection::Static("A".into()),
                ContractSection::Skill(PathBuf::from("SKILL.md")),
                ContractSection::Input,
                ContractSection::Static("B".into()),
            ],
            ..ContractDefinition::default()
        };
        let mut workflow = Workflow::default();
        workflow.nodes.insert(
            NodeId(1),
            Node {
                id: NodeId(1),
                title: "Contract".into(),
                position: Point::default(),
                kind: NodeKind::Contract(definition.clone()),
            },
        );
        workflow.next_node_id = 2;
        crate::contract::resolve_skills(&mut workflow, dir.path()).expect("resolve skills");
        let NodeKind::Contract(definition) = &workflow.nodes.get(&NodeId(1)).expect("node").kind else {
            unreachable!()
        };
        let rendered = render(definition, &[received("C")]).expect("render");
        assert_eq!(
            rendered,
            format!(
                "A\n\n## Skill: {}\n\nskill contents\n\nC\n\nB",
                PathBuf::from("SKILL.md").display()
            )
        );
    }

    #[test]
    fn rejects_missing_and_non_text_input() {
        let definition = ContractDefinition {
            sections: vec![ContractSection::Input],
            ..ContractDefinition::default()
        };
        assert!(render(&definition, &[]).is_err());
        let boolean = ReceivedValue {
            value: Arc::new(Value::Boolean(true)),
            source_title: "Decision".into(),
        };
        assert!(render(&definition, &[boolean]).is_err());
    }

    #[test]
    fn rejects_blank_and_oversize_rendered_content() {
        let blank = ContractDefinition::default();
        assert!(render(&blank, &[]).is_err());
        let oversized = ContractDefinition {
            sections: vec![ContractSection::Static("x".repeat(MAX_RENDERED_BYTES + 1))],
            ..ContractDefinition::default()
        };
        assert!(render(&oversized, &[]).is_err());
    }
}
