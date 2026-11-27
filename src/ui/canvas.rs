use std::{cell::Cell, collections::BTreeMap};

use iced::{
    Color, Point, Rectangle, Size, Vector,
    border::Radius,
    keyboard::{self, Key},
    mouse,
    widget::canvas::{self, Event, Geometry, Path, Program, Stroke, Text},
};

use crate::{
    app::{Forseti, Message},
    model::{DataType, Edge, NodeId, PortId, Viewport},
    run::NodeStatus,
    ui::style,
};

pub const NODE_WIDTH: f32 = 224.0;
pub const NODE_HEIGHT: f32 = 128.0;
const HEADER_HEIGHT: f32 = 36.0;
const ACCENT_HEIGHT: f32 = 4.0;
const NODE_RADIUS: f32 = 12.0;
const PORT_RADIUS: f32 = 6.0;
const PORT_START: f32 = 64.0;
const PORT_GAP: f32 = 22.0;

#[derive(Debug, Clone, Copy)]
enum Drag {
    Node {
        id: NodeId,
        offset: Vector,
    },
    Pan {
        last_screen: Point,
        start_viewport: Viewport,
    },
}

pub struct CanvasState {
    cache: canvas::Cache,
    revision: Cell<u64>,
    drag: Option<Drag>,
    pending: Option<(NodeId, PortId)>,
    cursor: Point,
    hover: Option<(NodeId, PortId)>,
}

impl Default for CanvasState {
    fn default() -> Self {
        Self {
            cache: canvas::Cache::default(),
            revision: Cell::new(u64::MAX),
            drag: None,
            pending: None,
            cursor: Point::ORIGIN,
            hover: None,
        }
    }
}

pub struct CanvasProgram<'a> {
    app: &'a Forseti,
}

impl<'a> CanvasProgram<'a> {
    pub fn new(app: &'a Forseti) -> Self {
        Self { app }
    }

    fn world(&self, screen: Point) -> Point {
        let viewport = &self.app.workflow.viewport;
        Point::new(
            (screen.x - viewport.x) / viewport.zoom,
            (screen.y - viewport.y) / viewport.zoom,
        )
    }

    fn node_at(&self, world: Point) -> Option<NodeId> {
        self.app
            .workflow
            .nodes
            .values()
            .rev()
            .find(|node| {
                world.x >= node.position.x
                    && world.x <= node.position.x + NODE_WIDTH
                    && world.y >= node.position.y
                    && world.y <= node.position.y + NODE_HEIGHT
            })
            .map(|node| node.id)
    }

    fn port_at(&self, world: Point, outputs: bool) -> Option<(NodeId, PortId)> {
        for node in self.app.workflow.nodes.values().rev() {
            let ports = if outputs {
                node.kind.outputs()
            } else {
                node.kind.inputs()
            };
            for (index, port) in ports.iter().enumerate() {
                let position = port_position(node, port.id, !outputs, index);
                if position.distance(world) <= PORT_RADIUS + 5.0 {
                    return Some((node.id, port.id));
                }
            }
        }
        None
    }

    fn edge_at(&self, world: Point) -> Option<Edge> {
        self.app.workflow.edges.iter().copied().find(|edge| {
            let Some((from, from_index, to, to_index)) = self.edge_positions(edge) else {
                return false;
            };
            distance_to_bezier(
                from,
                control_points(from, to).0,
                control_points(from, to).1,
                to,
                world,
            ) < 7.0
                && from_index < usize::MAX
                && to_index < usize::MAX
        })
    }

    fn edge_positions(&self, edge: &Edge) -> Option<(Point, usize, Point, usize)> {
        let from = self.app.workflow.nodes.get(&edge.from)?;
        let to = self.app.workflow.nodes.get(&edge.to)?;
        let from_index = from
            .kind
            .outputs()
            .iter()
            .position(|port| port.id == edge.from_port)?;
        let to_index = to
            .kind
            .inputs()
            .iter()
            .position(|port| port.id == edge.to_port)?;
        Some((
            port_position(from, edge.from_port, false, from_index),
            from_index,
            port_position(to, edge.to_port, true, to_index),
            to_index,
        ))
    }
}

impl Program<Message> for CanvasProgram<'_> {
    type State = CanvasState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        _bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        match event {
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                state.cursor = *position;
                let world = self.world(*position);
                if let Some(drag) = state.drag {
                    match drag {
                        Drag::Node { id, offset } => {
                            let position = crate::model::Point {
                                x: world.x - offset.x,
                                y: world.y - offset.y,
                            };
                            return Some(
                                canvas::Action::publish(Message::CanvasMoveNode(id, position))
                                    .and_capture(),
                            );
                        }
                        Drag::Pan {
                            last_screen,
                            start_viewport,
                        } => {
                            let delta = *position - last_screen;
                            let viewport = Viewport {
                                x: start_viewport.x + delta.x,
                                y: start_viewport.y + delta.y,
                                zoom: start_viewport.zoom,
                            };
                            return Some(
                                canvas::Action::publish(Message::CanvasSetViewport(viewport))
                                    .and_capture(),
                            );
                        }
                    }
                }
                let hover = self
                    .port_at(world, true)
                    .or_else(|| self.port_at(world, false));
                if hover != state.hover {
                    state.hover = hover;
                    state.cache.clear();
                }
                if state.pending.is_some() {
                    state.cache.clear();
                }
                Some(canvas::Action::request_redraw())
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let Some(position) = cursor.position() else {
                    return None;
                };
                let world = self.world(position);
                if let Some(port) = self.port_at(world, true) {
                    state.pending = Some(port);
                    state.cache.clear();
                    return Some(canvas::Action::request_redraw().and_capture());
                }
                if let Some(id) = self.node_at(world) {
                    let node = self.app.workflow.nodes.get(&id)?;
                    let in_header = world.y <= node.position.y + HEADER_HEIGHT;
                    if in_header {
                        state.drag = Some(Drag::Node {
                            id,
                            offset: Vector::new(
                                world.x - node.position.x,
                                world.y - node.position.y,
                            ),
                        });
                    }
                    return Some(
                        canvas::Action::publish(Message::CanvasSelectNode(id)).and_capture(),
                    );
                }
                if let Some(edge) = self.edge_at(world) {
                    return Some(
                        canvas::Action::publish(Message::CanvasSelectEdge(edge)).and_capture(),
                    );
                }
                state.drag = Some(Drag::Pan {
                    last_screen: position,
                    start_viewport: self.app.workflow.viewport,
                });
                Some(canvas::Action::publish(Message::CanvasClearSelection).and_capture())
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let Some(position) = cursor.position() else {
                    return None;
                };
                if let Some((from, from_port)) = state.pending.take() {
                    state.cache.clear();
                    let world = self.world(position);
                    if let Some((to, to_port)) = self.port_at(world, false) {
                        return Some(
                            canvas::Action::publish(Message::CanvasConnect {
                                from,
                                from_port,
                                to,
                                to_port,
                            })
                            .and_capture(),
                        );
                    }
                    return Some(canvas::Action::request_redraw().and_capture());
                }
                state.drag = None;
                Some(canvas::Action::request_redraw())
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                let Some(position) = cursor.position() else {
                    return None;
                };
                let lines = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => *y,
                    mouse::ScrollDelta::Pixels { y, .. } => *y / 50.0,
                };
                if lines.abs() < f32::EPSILON {
                    return None;
                }
                let old = &self.app.workflow.viewport;
                let zoom = (old.zoom * (1.0 + lines * 0.12)).clamp(0.25, 2.5);
                let world = self.world(position);
                let viewport = Viewport {
                    x: position.x - world.x * zoom,
                    y: position.y - world.y * zoom,
                    zoom,
                };
                Some(canvas::Action::publish(Message::CanvasSetViewport(viewport)).and_capture())
            }
            Event::Keyboard(keyboard::Event::KeyPressed { key, .. }) => match key {
                Key::Named(keyboard::key::Named::Escape) => {
                    state.pending = None;
                    state.drag = None;
                    state.cache.clear();
                    Some(canvas::Action::publish(Message::CanvasEscape).and_capture())
                }
                Key::Named(keyboard::key::Named::Delete | keyboard::key::Named::Backspace) => {
                    Some(canvas::Action::publish(Message::CanvasDeleteSelected).and_capture())
                }
                _ => None,
            },
            Event::Mouse(mouse::Event::CursorLeft) => {
                if state.hover.take().is_some() {
                    state.cache.clear();
                }
                Some(canvas::Action::request_redraw())
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        if state.revision.get() != self.app.canvas_revision {
            state.cache.clear();
            state.revision.set(self.app.canvas_revision);
        }
        let geometry = state.cache.draw(renderer, bounds.size(), |frame| {
            draw_grid(frame, bounds, &self.app.workflow.viewport);
            frame.translate(Vector::new(
                self.app.workflow.viewport.x,
                self.app.workflow.viewport.y,
            ));
            frame.scale(self.app.workflow.viewport.zoom);

            for edge in &self.app.workflow.edges {
                let Some((from, from_index, to, to_index)) = self.edge_positions(edge) else {
                    continue;
                };
                let _ = (from_index, to_index);
                let (c1, c2) = control_points(from, to);
                let mut path = Path::new(|builder| {
                    builder.move_to(from);
                    builder.bezier_curve_to(c1, c2, to);
                });
                let (color, width) = if self.app.selected_edge == Some(*edge) {
                    (style::PINK, 3.0)
                } else {
                    (style::NEUTRAL, 2.0)
                };
                frame.stroke(
                    &mut path,
                    Stroke::default().with_color(color).with_width(width),
                );
            }

            if let Some((from, from_port)) = state.pending {
                if let Some(node) = self.app.workflow.nodes.get(&from) {
                    if let Some(index) = node
                        .kind
                        .outputs()
                        .iter()
                        .position(|port| port.id == from_port)
                    {
                        let start = port_position(node, from_port, false, index);
                        let end = state.cursor;
                        let end_world = Point::new(
                            (end.x - self.app.workflow.viewport.x)
                                / self.app.workflow.viewport.zoom,
                            (end.y - self.app.workflow.viewport.y)
                                / self.app.workflow.viewport.zoom,
                        );
                        let (c1, c2) = control_points(start, end_world);
                        let mut path = Path::new(|builder| {
                            builder.move_to(start);
                            builder.bezier_curve_to(c1, c2, end_world);
                        });
                        frame.stroke(
                            &mut path,
                            Stroke::default().with_color(style::PRIMARY).with_width(2.5),
                        );
                    }
                }
            }

            for node in self.app.workflow.nodes.values() {
                let selected = self.app.selected_node == Some(node.id);
                let node_origin = Point::new(node.position.x, node.position.y);
                let body = Path::rounded_rectangle(
                    node_origin,
                    Size::new(NODE_WIDTH, NODE_HEIGHT),
                    NODE_RADIUS.into(),
                );
                frame.fill(&body, style::PANEL_RAISED);
                // Kind accent rim: the header area is filled with the accent and
                // then inset by the rim height, so the strip follows the corners.
                frame.fill(
                    &Path::rounded_rectangle(
                        node_origin,
                        Size::new(NODE_WIDTH, HEADER_HEIGHT),
                        top_radius(NODE_RADIUS),
                    ),
                    style::kind_color(node.kind.template_category()),
                );
                frame.fill(
                    &Path::rounded_rectangle(
                        Point::new(node.position.x, node.position.y + ACCENT_HEIGHT),
                        Size::new(NODE_WIDTH, HEADER_HEIGHT - ACCENT_HEIGHT),
                        top_radius(NODE_RADIUS - ACCENT_HEIGHT),
                    ),
                    style::PANEL_HOVER,
                );
                let (outline, outline_width) = if selected {
                    (style::PINK, 2.0)
                } else {
                    (style::BORDER, 1.0)
                };
                frame.stroke(
                    &body,
                    Stroke::default()
                        .with_color(outline)
                        .with_width(outline_width),
                );
                frame.fill_text(Text {
                    content: node.title.clone(),
                    position: Point::new(node.position.x + 14.0, node.position.y + 10.0),
                    color: style::TEXT,
                    size: 15.0.into(),
                    font: style::semibold(),
                    max_width: NODE_WIDTH - 28.0,
                    ..Text::default()
                });
                frame.fill_text(Text {
                    content: node.kind.kind_label().to_owned(),
                    position: Point::new(
                        node.position.x + 14.0,
                        node.position.y + HEADER_HEIGHT + 10.0,
                    ),
                    color: style::TEXT_MUTED,
                    size: 11.0.into(),
                    max_width: NODE_WIDTH - 28.0,
                    ..Text::default()
                });

                for (index, port) in node.kind.inputs().iter().enumerate() {
                    let position = port_position(node, port.id, true, index);
                    draw_port(
                        frame,
                        position,
                        port.data_type,
                        state.hover == Some((node.id, port.id)),
                    );
                }
                for (index, port) in node.kind.outputs().iter().enumerate() {
                    let position = port_position(node, port.id, false, index);
                    draw_port(
                        frame,
                        position,
                        port.data_type,
                        state.hover == Some((node.id, port.id)),
                    );
                }

                if let Some(run) = self.app.node_run(node.id) {
                    let color = style::node_status_color(run.status);
                    frame.fill(
                        &Path::circle(
                            Point::new(
                                node.position.x + 15.0,
                                node.position.y + NODE_HEIGHT - 17.5,
                            ),
                            2.0,
                        ),
                        color,
                    );
                    frame.fill_text(Text {
                        content: status_label(run.status).to_owned(),
                        position: Point::new(
                            node.position.x + 24.0,
                            node.position.y + NODE_HEIGHT - 24.0,
                        ),
                        color,
                        size: 11.0.into(),
                        max_width: NODE_WIDTH - 40.0,
                        ..Text::default()
                    });
                }
            }
        });
        vec![geometry]
    }

    fn mouse_interaction(
        &self,
        state: &Self::State,
        _bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if state.drag.is_some() || state.pending.is_some() {
            return mouse::Interaction::Grabbing;
        }
        cursor
            .position()
            .map_or(mouse::Interaction::default(), |position| {
                let world = self.world(position);
                if self.port_at(world, true).is_some() || self.port_at(world, false).is_some() {
                    mouse::Interaction::Crosshair
                } else if self.node_at(world).is_some() {
                    mouse::Interaction::Pointer
                } else {
                    mouse::Interaction::Grab
                }
            })
    }
}

fn draw_grid(frame: &mut canvas::Frame, bounds: Rectangle, viewport: &Viewport) {
    frame.fill_rectangle(Point::ORIGIN, bounds.size(), style::CANVAS_BG);

    // The grid is laid out in screen space so the frame transform stays clean for
    // the nodes and connectors that follow.
    let mut step = 32.0 * viewport.zoom;
    if step <= 0.0 || !step.is_finite() {
        return;
    }
    while step < 12.0 {
        step *= 2.0;
    }
    let radius = (1.2 * viewport.zoom).max(0.5);
    let color = Color::from_rgba8(148, 163, 184, 0.12);
    let mut x = viewport.x.rem_euclid(step);
    while x < bounds.width {
        let mut y = viewport.y.rem_euclid(step);
        while y < bounds.height {
            frame.fill(&Path::circle(Point::new(x, y), radius), color);
            y += step;
        }
        x += step;
    }
}

fn top_radius(radius: f32) -> Radius {
    Radius {
        top_left: radius,
        top_right: radius,
        bottom_right: 0.0,
        bottom_left: 0.0,
    }
}

fn draw_port(frame: &mut canvas::Frame, position: Point, data_type: DataType, hover: bool) {
    let color = style::data_type_color(data_type);
    let radius = if hover {
        PORT_RADIUS + 2.0
    } else {
        PORT_RADIUS
    };
    let path = Path::circle(position, radius);
    frame.fill(&path, color);
    frame.stroke(
        &path,
        Stroke::default()
            .with_color(style::CANVAS_BG)
            .with_width(1.5),
    );
}

fn port_position(node: &crate::model::Node, _port: PortId, input: bool, index: usize) -> Point {
    Point::new(
        if input {
            node.position.x
        } else {
            node.position.x + NODE_WIDTH
        },
        node.position.y + PORT_START + index as f32 * PORT_GAP,
    )
}

fn control_points(from: Point, to: Point) -> (Point, Point) {
    let distance = ((to.x - from.x).abs() * 0.5).max(60.0);
    (
        Point::new(from.x + distance, from.y),
        Point::new(to.x - distance, to.y),
    )
}

fn distance_to_bezier(from: Point, c1: Point, c2: Point, to: Point, point: Point) -> f32 {
    let mut minimum = f32::INFINITY;
    for step in 0..=24 {
        let t = step as f32 / 24.0;
        let one = 1.0 - t;
        let x = one.powi(3) * from.x
            + 3.0 * one.powi(2) * t * c1.x
            + 3.0 * one * t.powi(2) * c2.x
            + t.powi(3) * to.x;
        let y = one.powi(3) * from.y
            + 3.0 * one.powi(2) * t * c1.y
            + 3.0 * one * t.powi(2) * c2.y
            + t.powi(3) * to.y;
        minimum = minimum.min(Point::new(x, y).distance(point));
    }
    minimum
}

fn status_label(status: NodeStatus) -> &'static str {
    match status {
        NodeStatus::Pending => "Pending",
        NodeStatus::Running => "Running",
        NodeStatus::Waiting => "Waiting",
        NodeStatus::Succeeded => "Succeeded",
        NodeStatus::Failed => "Failed",
        NodeStatus::Skipped => "Skipped",
    }
}

#[allow(dead_code)]
fn _structured_statuses(_: &BTreeMap<NodeId, crate::run::NodeRun>) {}
