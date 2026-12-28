use std::{collections::BTreeSet, path::PathBuf};

use forseti::model::{
    CodeStageDefinition, ContainerDefinition, DecisionDefinition, DecisionOption, DecisionRule,
    Edge, HttpMethod, HttpRequestDefinition, NodeId, NodeKind, Point, PortId, Predicate, Rect,
    Section, SectionId, WORKFLOW_FORMAT_VERSION, WebhookTriggerDefinition, Workflow,
};

fn two_stages() -> (Workflow, NodeId, NodeId) {
    let mut workflow = Workflow::default();
    let a = workflow.add_node(
        NodeKind::CodeStage(CodeStageDefinition {
            program: "/bin/cat".into(),
            ..CodeStageDefinition::default()
        }),
        Point { x: 50.0, y: 50.0 },
        None,
    );
    let b = workflow.add_node(
        NodeKind::CodeStage(CodeStageDefinition {
            program: "/bin/cat".into(),
            ..CodeStageDefinition::default()
        }),
        Point { x: 350.0, y: 50.0 },
        None,
    );
    (workflow, a, b)
}

#[test]
fn connect_and_validate_reject_duplicate_missing_incompatible_and_cyclic_edges() {
    let (mut workflow, a, b) = two_stages();
    workflow.connect(a, PortId::Out, b, PortId::In).unwrap();
    assert!(
        workflow
            .connect(a, PortId::Out, b, PortId::In)
            .unwrap_err()
            .to_string()
            .contains("already exists")
    );

    let valid_edge = workflow.edges[0];
    workflow.edges.push(valid_edge);
    assert!(
        workflow
            .validate()
            .unwrap_err()
            .to_string()
            .contains("duplicate edge")
    );
    workflow.edges.pop();

    assert!(
        workflow
            .connect(NodeId(9999), PortId::Out, b, PortId::In)
            .is_err()
    );
    assert!(
        workflow
            .connect(a, PortId::Out, NodeId(9999), PortId::In)
            .is_err()
    );
    workflow.edges.push(Edge {
        from: a,
        from_port: PortId::Out,
        to: NodeId(9999),
        to_port: PortId::In,
    });
    assert!(
        workflow
            .validate()
            .unwrap_err()
            .to_string()
            .contains("unknown target")
    );
    workflow.edges.pop();

    assert!(
        workflow
            .connect(a, PortId::Branch(0), b, PortId::In)
            .is_err()
    );
    workflow.edges.push(Edge {
        from: a,
        from_port: PortId::Branch(0),
        to: b,
        to_port: PortId::In,
    });
    assert!(
        workflow
            .validate()
            .unwrap_err()
            .to_string()
            .contains("output port")
    );
    workflow.edges.pop();

    let chat = workflow.add_node(
        NodeKind::Chat {
            text: "text".into(),
        },
        Point { x: -200.0, y: 0.0 },
        None,
    );
    let logic = workflow.add_node(
        NodeKind::Logic {
            operation: forseti::model::LogicOperation::And,
        },
        Point { x: 600.0, y: 0.0 },
        None,
    );
    assert!(
        workflow
            .connect(chat, PortId::Out, logic, PortId::In)
            .unwrap_err()
            .to_string()
            .contains("incompatible types")
    );
    workflow.edges.push(Edge {
        from: chat,
        from_port: PortId::Out,
        to: logic,
        to_port: PortId::In,
    });
    assert!(
        workflow
            .validate()
            .unwrap_err()
            .to_string()
            .contains("incompatible types")
    );
    workflow.edges.pop();

    assert!(
        workflow
            .connect(b, PortId::Out, a, PortId::In)
            .unwrap_err()
            .to_string()
            .contains("cycle")
    );
    assert!(workflow.connect(a, PortId::Out, a, PortId::In).is_err());
    assert_eq!(workflow.format_version, WORKFLOW_FORMAT_VERSION);
}

#[test]
fn section_dependency_cycles_fall_back_to_topological_order() {
    let mut workflow = Workflow::default();
    for (section_id, x) in [(1_u64, 0.0), (2_u64, 400.0)] {
        workflow.sections.insert(
            SectionId(section_id),
            Section {
                id: SectionId(section_id),
                name: format!("section-{section_id}"),
                rect: Rect {
                    x,
                    y: 0.0,
                    width: 300.0,
                    height: 300.0,
                },
            },
        );
    }
    workflow.next_section_id = 3;
    let positions = [(50.0, 50.0), (50.0, 200.0), (450.0, 50.0), (450.0, 200.0)];
    let nodes: Vec<NodeId> = positions
        .iter()
        .map(|(x, y)| {
            workflow.add_node(
                NodeKind::CodeStage(CodeStageDefinition {
                    program: "/bin/cat".into(),
                    ..CodeStageDefinition::default()
                }),
                Point { x: *x, y: *y },
                None,
            )
        })
        .collect();
    workflow
        .connect(nodes[0], PortId::Out, nodes[2], PortId::In)
        .unwrap();
    workflow
        .connect(nodes[3], PortId::Out, nodes[1], PortId::In)
        .unwrap();
    workflow
        .validate()
        .expect("acyclic nodes with cyclic section units");
    let order = workflow.section_aware_order().expect("fallback order");
    assert_eq!(order.len(), 4);
    let position = |id: NodeId| order.iter().position(|candidate| *candidate == id).unwrap();
    assert!(position(nodes[0]) < position(nodes[2]));
    assert!(position(nodes[3]) < position(nodes[1]));
}

#[test]
fn removing_and_renaming_every_decision_branch_rewires_validly() {
    let mut base = Workflow::default();
    let mut definition = DecisionDefinition {
        options: ["alpha", "beta", "gamma", "delta"]
            .into_iter()
            .map(|id| DecisionOption {
                id: id.to_owned(),
                description: String::new(),
            })
            .collect(),
        ..DecisionDefinition::default()
    };
    definition.rules = definition
        .options
        .iter()
        .enumerate()
        .map(|(index, option)| DecisionRule {
            predicate: Predicate::Equals(format!("rule{index}")),
            option: option.id.clone(),
        })
        .collect();
    definition.fallback = "delta".into();
    let decision = base.add_node(NodeKind::Decision(definition), Point::default(), None);
    for index in 0..4_u8 {
        let target = base.add_node(
            NodeKind::TextOutput,
            Point {
                x: 300.0,
                y: f32::from(index) * 100.0,
            },
            None,
        );
        base.connect(decision, PortId::Branch(index), target, PortId::In)
            .unwrap();
    }
    let response_target = base.add_node(NodeKind::TextOutput, Point { x: 500.0, y: 0.0 }, None);
    base.connect(decision, PortId::Response, response_target, PortId::In)
        .unwrap();

    for remove_index in 0..4_usize {
        let mut workflow = base.clone();
        assert!(workflow.remove_decision_option(decision, remove_index));
        let NodeKind::Decision(current) = &workflow.nodes[&decision].kind else {
            unreachable!()
        };
        assert_eq!(current.options.len(), 3);
        assert!(current.rules.iter().all(|rule| {
            current
                .options
                .iter()
                .any(|option| option.id == rule.option)
        }));
        assert!(
            current
                .options
                .iter()
                .any(|option| option.id == current.fallback)
        );
        let branch_ports: BTreeSet<u8> = workflow
            .edges
            .iter()
            .filter_map(|edge| match edge.from_port {
                PortId::Branch(port) if edge.from == decision => Some(port),
                _ => None,
            })
            .collect();
        let expected: BTreeSet<u8> = (0..3).map(|index| index as u8).collect();
        assert_eq!(branch_ports, expected, "remove index {remove_index}");
        assert!(workflow.validate().is_ok());
    }

    for rename_index in 0..4_usize {
        let mut workflow = base.clone();
        let new_name = format!("renamed{rename_index}");
        assert!(workflow.rename_decision_option(decision, rename_index, new_name.clone()));
        let NodeKind::Decision(current) = &workflow.nodes[&decision].kind else {
            unreachable!()
        };
        assert_eq!(current.options[rename_index].id, new_name);
        assert!(current.rules.iter().any(|rule| rule.option == new_name));
        if rename_index == 3 {
            assert_eq!(current.fallback, new_name);
        }
        assert!(workflow.validate().is_ok());
    }
}

#[test]
fn decision_logic_webhook_container_rest_rmp_and_json_round_trip() {
    let mut workflow = Workflow::default();
    let mut decision = DecisionDefinition::default();
    decision.mode = forseti::model::DecisionMode::Logic;
    decision.logic_operation = forseti::model::LogicOperation::Xor;
    let decision_id = workflow.add_node(NodeKind::Decision(decision), Point::default(), None);
    let hook = workflow.add_node(
        NodeKind::WebhookTrigger(WebhookTriggerDefinition {
            path: "/hooks/legacy".into(),
            token_env: "LEGACY_WEBHOOK_TOKEN".into(),
        }),
        Point { x: -200.0, y: 0.0 },
        None,
    );
    let container = workflow.add_node(
        NodeKind::Container(ContainerDefinition {
            image: "alpine:3.20".into(),
            command: "cat".into(),
            workspace: PathBuf::from("/tmp"),
            timeout_secs: 30,
            ..ContainerDefinition::default()
        }),
        Point { x: 400.0, y: 0.0 },
        None,
    );
    let rest = workflow.add_node(
        NodeKind::RestOutput(HttpRequestDefinition {
            url: "http://localhost:8080/hook".into(),
            method: HttpMethod::Post,
            headers: Vec::new(),
            body: "payload".into(),
            timeout_secs: 15,
        }),
        Point { x: 600.0, y: 0.0 },
        None,
    );
    let branch_target = workflow.add_node(NodeKind::TextOutput, Point { x: 600.0, y: 200.0 }, None);
    workflow
        .connect(hook, PortId::Out, rest, PortId::In)
        .expect("hook to rest");
    workflow
        .connect(decision_id, PortId::Branch(0), branch_target, PortId::In)
        .expect("logic branch");
    workflow
        .connect(decision_id, PortId::Branch(1), branch_target, PortId::In)
        .expect("second logic branch");
    workflow
        .connect(decision_id, PortId::Response, branch_target, PortId::In)
        .expect("logic response");
    assert!(
        workflow
            .edges
            .iter()
            .any(|edge| edge.from == decision_id && edge.from_port == PortId::Branch(0))
    );
    assert_ne!(container, decision_id);
    workflow.validate().expect("valid graph");

    let json = serde_json::to_vec_pretty(&workflow).expect("json encode");
    let from_json: Workflow = serde_json::from_slice(&json).expect("json decode");
    assert_eq!(from_json, workflow);
    from_json.validate().expect("decoded json valid");

    let mut packed = Vec::new();
    let mut serializer = rmp_serde::Serializer::new(&mut packed).with_struct_map();
    serde::Serialize::serialize(&workflow, &mut serializer).expect("rmp encode");
    let from_rmp: Workflow = rmp_serde::from_slice(&packed).expect("rmp decode");
    assert_eq!(from_rmp, workflow);
    from_rmp.validate().expect("decoded rmp valid");
}
