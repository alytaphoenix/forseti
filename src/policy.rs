use crate::model::{DefaultEffect, RuleEffect, WorkflowPolicy};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyDecision {
    pub effect: RuleEffect,
    pub matched_rule_ids: Vec<String>,
}

pub fn evaluate(
    policy: &WorkflowPolicy,
    agent_id: &str,
    tool_name: &str,
    arguments: &serde_json::Value,
    reserved_calls: u64,
) -> Result<PolicyDecision, String> {
    if !arguments.is_object() {
        return Err("tool arguments must be a JSON object".into());
    }
    if policy
        .max_calls_per_run
        .is_some_and(|limit| reserved_calls >= u64::from(limit))
    {
        return Ok(PolicyDecision {
            effect: RuleEffect::Deny,
            matched_rule_ids: vec!["run tool-call limit reached".into()],
        });
    }
    let mut matched = Vec::new();
    let mut effect: Option<RuleEffect> = None;
    for rule in &policy.rules {
        if !rule.agent_ids.is_empty() && !rule.agent_ids.iter().any(|id| id == agent_id) {
            continue;
        }
        if !rule.tool_names.is_empty() && !rule.tool_names.iter().any(|name| name == tool_name) {
            continue;
        }
        let validator = jsonschema::validator_for(&rule.argument_schema)
            .map_err(|error| format!("invalid policy rule {} schema: {error}", rule.id))?;
        if !validator.is_valid(arguments) {
            continue;
        }
        matched.push(rule.id.clone());
        effect = Some(effect.map_or(rule.effect, |current| stronger(current, rule.effect)));
    }
    Ok(PolicyDecision {
        effect: effect.unwrap_or(match policy.default_effect {
            DefaultEffect::Allow => RuleEffect::Allow,
            DefaultEffect::Deny => RuleEffect::Deny,
        }),
        matched_rule_ids: matched,
    })
}

fn stronger(left: RuleEffect, right: RuleEffect) -> RuleEffect {
    match (left, right) {
        (RuleEffect::Deny, _) | (_, RuleEffect::Deny) => RuleEffect::Deny,
        (RuleEffect::RequireApproval, _) | (_, RuleEffect::RequireApproval) => {
            RuleEffect::RequireApproval
        }
        _ => RuleEffect::Allow,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{PolicyRule, WorkflowPolicy};
    use serde_json::json;

    fn rule(id: &str, effect: RuleEffect) -> PolicyRule {
        PolicyRule {
            id: id.into(),
            agent_ids: Vec::new(),
            tool_names: Vec::new(),
            argument_schema: json!({"type":"object"}),
            effect,
        }
    }

    #[test]
    fn deny_overrides_approval_and_allow() {
        let policy = WorkflowPolicy {
            default_effect: DefaultEffect::Allow,
            rules: vec![
                rule("approve", RuleEffect::RequireApproval),
                rule("deny", RuleEffect::Deny),
                rule("allow", RuleEffect::Allow),
            ],
            ..WorkflowPolicy::default()
        };
        let decision = evaluate(&policy, "a", "t", &json!({}), 0).expect("evaluate");
        assert_eq!(decision.effect, RuleEffect::Deny);
        assert_eq!(decision.matched_rule_ids, ["approve", "deny", "allow"]);
    }

    #[test]
    fn schema_and_selectors_control_matching() {
        let policy = WorkflowPolicy {
            default_effect: DefaultEffect::Deny,
            rules: vec![PolicyRule {
                id: "write".into(),
                agent_ids: vec!["writer".into()],
                tool_names: vec!["shell".into()],
                argument_schema: json!({
                    "type":"object",
                    "properties":{"path":{"type":"string"}},
                    "required":["path"]
                }),
                effect: RuleEffect::Allow,
            }],
            ..WorkflowPolicy::default()
        };
        assert_eq!(
            evaluate(&policy, "writer", "shell", &json!({"path":"x"}), 0)
                .expect("valid")
                .effect,
            RuleEffect::Allow
        );
        assert_eq!(
            evaluate(&policy, "writer", "shell", &json!({}), 0)
                .expect("valid")
                .effect,
            RuleEffect::Deny
        );
        assert_eq!(
            evaluate(&policy, "other", "shell", &json!({"path":"x"}), 0)
                .expect("valid")
                .effect,
            RuleEffect::Deny
        );
    }

    #[test]
    fn schema_matched_deny_overrides_default_allow() {
        let policy = WorkflowPolicy {
            default_effect: DefaultEffect::Allow,
            rules: vec![PolicyRule {
                id: "deny-secret".into(),
                agent_ids: Vec::new(),
                tool_names: vec!["shell".into()],
                argument_schema: json!({
                    "type":"object",
                    "properties":{"path":{"const":"secret"}},
                    "required":["path"]
                }),
                effect: RuleEffect::Deny,
            }],
            ..WorkflowPolicy::default()
        };
        assert_eq!(
            evaluate(&policy, "a", "shell", &json!({"path":"secret"}), 0)
                .expect("deny")
                .effect,
            RuleEffect::Deny
        );
        assert_eq!(
            evaluate(&policy, "a", "shell", &json!({"path":"public"}), 0)
                .expect("allow")
                .effect,
            RuleEffect::Allow
        );
    }

    #[test]
    fn call_limit_is_denied_before_rules() {
        let policy = WorkflowPolicy {
            default_effect: DefaultEffect::Allow,
            max_calls_per_run: Some(1),
            ..WorkflowPolicy::default()
        };
        assert_eq!(
            evaluate(&policy, "a", "t", &json!({}), 1)
                .expect("limit")
                .effect,
            RuleEffect::Deny
        );
    }
}
