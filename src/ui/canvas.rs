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
    model::{DataType, Edge, NodeId, PortId, Rect, Section, SectionId, SectionStatus, Viewport},
    run::NodeStatus,
    ui::style,
};

pub const NODE_WIDTH: f32 = crate::model::NODE_WIDTH;
pub const NODE_HEIGHT: f32 = crate::model::NODE_HEIGHT;
const HEADER_HEIGHT: f32 = 36.0;
const ACCENT_HEIGHT: f32 = 4.0;
const NODE_RADIUS: f32 = 12.0;
const PORT_RADIUS: f32 = 6.0;
const PORT_START: f32 = 64.0;
const PORT_GAP: f32 = 22.0;
const PORT_DENSE_GAP: f32 = 14.0;
/// Smallest frame a section can be resized to: two blocks side by side with room
/// for their ports.
const SECTION_MIN_WIDTH: f32 = 240.0;
const SECTION_MIN_HEIGHT: f32 = 180.0;
/// Corner grip that resizes a section frame.
const SECTION_HANDLE: f32 = 12.0;
/// Band above a frame's top-left corner that holds its name; clicking it selects
/// the frame just like the frame body.
const SECTION_LABEL_WIDTH: f32 = 220.0;
const SECTION_LABEL_HEIGHT: f32 = 22.0;

#[derive(Debug, Clone, Copy)]
enum Drag {
    Node {
        id: NodeId,
        offset: Vector,
    },
    Section {
        id: SectionId,
        offset: Vector,
    },
    SectionResize {
        id: SectionId,
        /// Distance from the grab to the frame's bottom-right corner, so the grip
        /// stays under the cursor.
        anchor: Vector,
    },
    Pan {
        last_screen: Point,
        start_viewport: Viewport,
    },
}

/// Which part of a section frame the cursor is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SectionPart {
    Resize,
    Body,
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
        let viewport = &self.app.active_tab().workflow.viewport;
        Point::new(
            (screen.x - viewport.x) / viewport.zoom,
            (screen.y - viewport.y) / viewport.zoom,
        )
    }

    fn node_at(&self, world: Point) -> Option<NodeId> {
        self.app
            .active_tab()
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
        let mut nearest: Option<(f32, NodeId, PortId)> = None;
        for node in self.app.active_tab().workflow.nodes.values().rev() {
            let ports = if outputs {
                node.kind.outputs()
            } else {
                node.kind.inputs()
            };
            for (index, port) in ports.iter().enumerate() {
                let position = port_position(node, port.id, !outputs, index, ports.len());
                let distance = position.distance(world);
                if distance <= PORT_RADIUS + 5.0
                    && nearest.map(|(best, _, _)| distance < best).unwrap_or(true)
                {
                    nearest = Some((distance, node.id, port.id));
                }
            }
        }
        nearest.map(|(_, id, port)| (id, port))
    }

    fn edge_at(&self, world: Point) -> Option<Edge> {
        self.app
            .active_tab()
            .workflow
            .edges
            .iter()
            .copied()
            .find(|edge| {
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
        let from = self.app.active_tab().workflow.nodes.get(&edge.from)?;
        let to = self.app.active_tab().workflow.nodes.get(&edge.to)?;
        let from_ports = from.kind.outputs();
        let to_ports = to.kind.inputs();
        let from_index = from_ports
            .iter()
            .position(|port| port.id == edge.from_port)?;
        let to_index = to_ports.iter().position(|port| port.id == edge.to_port)?;
        Some((
            port_position(from, edge.from_port, false, from_index, from_ports.len()),
            from_index,
            port_position(to, edge.to_port, true, to_index, to_ports.len()),
            to_index,
        ))
    }

    /// Section frames are the last thing a click can land on before empty canvas,
    /// and the frame painted last (highest id) is the one that takes the hit.
    fn section_at(&self, world: Point) -> Option<(&Section, SectionPart)> {
        hit_section(
            self.app.active_tab().workflow.sections.values().rev(),
            world,
        )
    }

    /// Derived section state, only while a run is attached; `None` means the frame
    /// is drawn with the idle palette.
    fn section_status(&self, id: SectionId) -> Option<SectionStatus> {
        self.app
            .active_tab()
            .runner
            .as_ref()
            .map(|runner| runner.section_status(id))
    }
}

impl Program<Message> for CanvasProgram<'_> {
    type State = CanvasState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        if self.app.modal.is_some() {
            if state.drag.is_some() || state.pending.is_some() {
                state.drag = None;
                state.pending = None;
                state.cache.clear();
            }
            return None;
        }
        match event {
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                let position = Point::new(position.x - bounds.x, position.y - bounds.y);
                state.cursor = position;
                let world = self.world(position);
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
                        Drag::Section { id, offset } => {
                            let position = crate::model::Point {
                                x: world.x - offset.x,
                                y: world.y - offset.y,
                            };
                            return Some(
                                canvas::Action::publish(Message::CanvasMoveSection {
                                    id,
                                    position,
                                })
                                .and_capture(),
                            );
                        }
                        Drag::SectionResize { id, anchor } => {
                            let Some(section) = self.app.active_tab().workflow.sections.get(&id)
                            else {
                                return Some(canvas::Action::request_redraw().and_capture());
                            };
                            let rect = resized(section.rect, world, anchor);
                            return Some(
                                canvas::Action::publish(Message::CanvasResizeSection { id, rect })
                                    .and_capture(),
                            );
                        }
                        Drag::Pan {
                            last_screen,
                            start_viewport,
                        } => {
                            let delta = position - last_screen;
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
                let Some(position) = cursor.position_in(bounds) else {
                    return None;
                };
                let world = self.world(position);
                if let Some(port) = self.port_at(world, true) {
                    state.pending = Some(port);
                    state.cache.clear();
                    return Some(canvas::Action::request_redraw().and_capture());
                }
                if let Some(id) = self.node_at(world) {
                    let node = self.app.active_tab().workflow.nodes.get(&id)?;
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
                if let Some((section, part)) = self.section_at(world) {
                    // A frame keeps its grip and selection while a run is attached,
                    // but moving or resizing it is edit-time only.
                    if !self.app.run_active() {
                        let rect = section.rect;
                        state.drag = Some(match part {
                            SectionPart::Body => Drag::Section {
                                id: section.id,
                                offset: Vector::new(world.x - rect.x, world.y - rect.y),
                            },
                            SectionPart::Resize => Drag::SectionResize {
                                id: section.id,
                                anchor: Vector::new(
                                    rect.x + rect.width - world.x,
                                    rect.y + rect.height - world.y,
                                ),
                            },
                        });
                    }
                    state.cache.clear();
                    return Some(
                        canvas::Action::publish(Message::CanvasSelectSection(section.id))
                            .and_capture(),
                    );
                }
                state.drag = Some(Drag::Pan {
                    last_screen: position,
                    start_viewport: self.app.active_tab().workflow.viewport,
                });
                Some(canvas::Action::publish(Message::CanvasClearSelection).and_capture())
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let Some(position) = cursor
                    .position()
                    .map(|point| Point::new(point.x - bounds.x, point.y - bounds.y))
                else {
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
                let Some(position) = cursor.position_in(bounds) else {
                    return None;
                };
                let lines = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => *y,
                    mouse::ScrollDelta::Pixels { y, .. } => *y / 50.0,
                };
                if lines.abs() < f32::EPSILON {
                    return None;
                }
                let old = &self.app.active_tab().workflow.viewport;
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
            draw_grid(frame, bounds, &self.app.active_tab().workflow.viewport);
            frame.translate(Vector::new(
                self.app.active_tab().workflow.viewport.x,
                self.app.active_tab().workflow.viewport.y,
            ));
            frame.scale(self.app.active_tab().workflow.viewport.zoom);

            for section in self.app.active_tab().workflow.sections.values() {
                let selected = self.app.active_tab().selected_section == Some(section.id);
                let (fill, border, border_width) =
                    frame_paint(selected, self.section_status(section.id));
                let origin = Point::new(section.rect.x, section.rect.y);
                let size = Size::new(section.rect.width, section.rect.height);
                let outline = Path::rectangle(origin, size);
                frame.fill(&outline, fill);
                frame.stroke(
                    &outline,
                    Stroke::default()
                        .with_color(border)
                        .with_width(border_width),
                );
                frame.fill(
                    &Path::rectangle(
                        Point::new(
                            section.rect.x + section.rect.width - SECTION_HANDLE,
                            section.rect.y + section.rect.height - SECTION_HANDLE,
                        ),
                        Size::new(SECTION_HANDLE, SECTION_HANDLE),
                    ),
                    border,
                );
                frame.fill_text(Text {
                    content: section.name.clone(),
                    position: Point::new(
                        section.rect.x + 2.0,
                        section.rect.y - SECTION_LABEL_HEIGHT + 3.0,
                    ),
                    color: if selected {
                        style::TEXT
                    } else {
                        style::TEXT_MUTED
                    },
                    size: 13.0.into(),
                    font: style::semibold(),
                    max_width: SECTION_LABEL_WIDTH,
                    ..Text::default()
                });
            }

            for edge in &self.app.active_tab().workflow.edges {
                let Some((from, from_index, to, to_index)) = self.edge_positions(edge) else {
                    continue;
                };
                let _ = (from_index, to_index);
                let (c1, c2) = control_points(from, to);
                let mut path = Path::new(|builder| {
                    builder.move_to(from);
                    builder.bezier_curve_to(c1, c2, to);
                });
                let (color, width) = if self.app.active_tab().selected_edge == Some(*edge) {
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
                if let Some(node) = self.app.active_tab().workflow.nodes.get(&from) {
                    let ports = node.kind.outputs();
                    if let Some(index) = ports.iter().position(|port| port.id == from_port) {
                        let start = port_position(node, from_port, false, index, ports.len());
                        let end = state.cursor;
                        let end_world = Point::new(
                            (end.x - self.app.active_tab().workflow.viewport.x)
                                / self.app.active_tab().workflow.viewport.zoom,
                            (end.y - self.app.active_tab().workflow.viewport.y)
                                / self.app.active_tab().workflow.viewport.zoom,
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

            for node in self.app.active_tab().workflow.nodes.values() {
                let selected = self.app.active_tab().selected_node == Some(node.id);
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

                let input_ports = node.kind.inputs();
                for (index, port) in input_ports.iter().enumerate() {
                    let position = port_position(node, port.id, true, index, input_ports.len());
                    draw_port(
                        frame,
                        position,
                        port.data_type,
                        state.hover == Some((node.id, port.id)),
                    );
                }
                let output_ports = node.kind.outputs();
                for (index, port) in output_ports.iter().enumerate() {
                    let position = port_position(node, port.id, false, index, output_ports.len());
                    draw_port(
                        frame,
                        position,
                        port.data_type,
                        state.hover == Some((node.id, port.id)),
                    );
                    if state.hover == Some((node.id, port.id))
                        && let Some(name) = node.kind.output_port_name(port.id)
                    {
                        frame.fill_text(Text {
                            content: name,
                            position: Point::new(position.x + 12.0, position.y - 8.0),
                            color: style::TEXT,
                            size: 11.0.into(),
                            max_width: 220.0,
                            ..Text::default()
                        });
                    }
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
                } else if let Some((_, part)) = self.section_at(world) {
                    match part {
                        SectionPart::Resize => mouse::Interaction::ResizingDiagonallyDown,
                        SectionPart::Body if self.app.run_active() => mouse::Interaction::Pointer,
                        SectionPart::Body => mouse::Interaction::Move,
                    }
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

/// Hit test over section frames: the caller walks them in reverse paint order so
/// the frame drawn last takes the click. The resize grip wins over the frame body,
/// and the name band above the top-left corner behaves like the body.
fn hit_section<'a>(
    mut sections: impl Iterator<Item = &'a Section>,
    world: Point,
) -> Option<(&'a Section, SectionPart)> {
    sections.find_map(|section| section_part(section.rect, world).map(|part| (section, part)))
}

fn section_part(rect: Rect, world: Point) -> Option<SectionPart> {
    if world.x >= rect.x + rect.width - SECTION_HANDLE
        && world.x <= rect.x + rect.width
        && world.y >= rect.y + rect.height - SECTION_HANDLE
        && world.y <= rect.y + rect.height
    {
        Some(SectionPart::Resize)
    } else if world.x >= rect.x
        && world.x <= rect.x + rect.width
        && world.y >= rect.y
        && world.y <= rect.y + rect.height
    {
        Some(SectionPart::Body)
    } else if world.x >= rect.x
        && world.x <= rect.x + SECTION_LABEL_WIDTH
        && world.y >= rect.y - SECTION_LABEL_HEIGHT
        && world.y < rect.y
    {
        Some(SectionPart::Body)
    } else {
        None
    }
}

/// Dragging the grip tracks the cursor and clamps at the smallest legal frame; the
/// frame's top-left never moves.
fn resized(rect: Rect, cursor: Point, anchor: Vector) -> Rect {
    Rect {
        x: rect.x,
        y: rect.y,
        width: (cursor.x + anchor.x - rect.x).max(SECTION_MIN_WIDTH),
        height: (cursor.y + anchor.y - rect.y).max(SECTION_MIN_HEIGHT),
    }
}

/// Frame paint: a faint fill and a hairline border, tinted by the derived section
/// status while a run is attached. A selected frame deepens every part of itself.
fn frame_paint(selected: bool, status: Option<SectionStatus>) -> (Color, Color, f32) {
    let accent = match status {
        Some(SectionStatus::Running) => Some(style::PRIMARY),
        Some(SectionStatus::Complete) => Some(style::SUCCESS),
        Some(SectionStatus::Failed) => Some(style::ERROR),
        Some(SectionStatus::Skipped) => Some(style::NEUTRAL),
        Some(SectionStatus::Pending) | None => None,
    };
    let base = accent.unwrap_or(if selected {
        style::BORDER_STRONG
    } else {
        style::BORDER
    });
    (
        fade(base, if selected { 0.12 } else { 0.06 }),
        fade(base, if selected { 1.0 } else { 0.6 }),
        if selected { 2.0 } else { 1.0 },
    )
}

/// A palette colour at a given opacity, for surfaces painted over the canvas grid.
fn fade(color: Color, alpha: f32) -> Color {
    Color { a: alpha, ..color }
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

fn port_position(
    node: &crate::model::Node,
    _port: PortId,
    input: bool,
    index: usize,
    count: usize,
) -> Point {
    let gap = if count > 4 { PORT_DENSE_GAP } else { PORT_GAP };
    Point::new(
        if input {
            node.position.x
        } else {
            node.position.x + NODE_WIDTH
        },
        node.position.y + PORT_START + index as f32 * gap,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(id: u64, x: f32, y: f32, width: f32, height: f32) -> Section {
        Section {
            id: SectionId(id),
            name: format!("Section {id}"),
            rect: Rect {
                x,
                y,
                width,
                height,
            },
        }
    }

    fn hit(frames: &[Section], x: f32, y: f32) -> Option<(SectionId, SectionPart)> {
        hit_section(frames.iter().rev(), Point::new(x, y)).map(|(section, part)| (section.id, part))
    }

    #[test]
    fn section_hits_prefer_the_grip_then_the_topmost_frame() {
        // Section 2 overlaps section 1 and paints on top of it.
        let frames = [
            frame(1, 0.0, 0.0, 400.0, 300.0),
            frame(2, 300.0, 200.0, 560.0, 420.0),
        ];
        assert_eq!(
            hit(&frames, 350.0, 250.0),
            Some((SectionId(2), SectionPart::Body))
        );
        assert_eq!(
            hit(&frames, 20.0, 250.0),
            Some((SectionId(1), SectionPart::Body))
        );
        // The grip is the 12 px square at the bottom-right corner: inside it the
        // frame resizes, just outside it the frame only drags.
        assert_eq!(
            hit(&frames, 854.0, 614.0),
            Some((SectionId(2), SectionPart::Resize))
        );
        assert_eq!(
            hit(&frames, 840.0, 604.0),
            Some((SectionId(2), SectionPart::Body))
        );
        // The name band above the top-left corner selects its frame; the band does
        // not reach past its width, and nothing outside it is a section.
        assert_eq!(
            hit(&frames, 10.0, -8.0),
            Some((SectionId(1), SectionPart::Body))
        );
        assert_eq!(hit(&frames, 400.0 + SECTION_LABEL_WIDTH, -8.0), None);
        assert_eq!(hit(&frames, -4.0, 150.0), None);
        assert_eq!(hit(&frames, 150.0, 400.0), None);
    }

    #[test]
    fn section_resize_tracks_the_cursor_and_clamps_at_the_minimum() {
        let rect = Rect {
            x: 100.0,
            y: 50.0,
            width: 560.0,
            height: 420.0,
        };
        let anchor = Vector::new(6.0, 6.0);
        let grown = resized(rect, Point::new(700.0, 520.0), anchor);
        assert_eq!((grown.width, grown.height), (606.0, 476.0));
        let shrunk = resized(rect, Point::new(120.0, 60.0), anchor);
        assert_eq!(
            (shrunk.width, shrunk.height),
            (SECTION_MIN_WIDTH, SECTION_MIN_HEIGHT)
        );
        assert_eq!((shrunk.x, shrunk.y), (rect.x, rect.y));
    }

    #[test]
    fn selected_and_running_frames_paint_differently_from_idle() {
        let idle = frame_paint(false, None);
        let selected = frame_paint(true, None);
        assert!(selected.2 > idle.2);
        assert!(selected.1.a > idle.1.a);
        assert!(selected.0.a > idle.0.a);
        let running = frame_paint(false, Some(SectionStatus::Running));
        assert_eq!(fade(style::PRIMARY, 0.6), running.1);
        let failed = frame_paint(false, Some(SectionStatus::Failed));
        assert_eq!(fade(style::ERROR, 0.6), failed.1);
        assert_ne!(running.1, idle.1);
    }

    #[test]
    fn dense_decision_and_logic_ports_hit_their_exact_variant() {
        let (mut app, _) = crate::app::boot();
        let mut definition = crate::model::DecisionDefinition::default();
        for index in definition.options.len()..crate::model::MAX_DECISION_OPTIONS {
            definition.options.push(crate::model::DecisionOption {
                id: format!("branch{index}"),
                description: String::new(),
            });
        }
        let decision = app.active_tab_mut().workflow.add_node(
            crate::model::NodeKind::Decision(definition),
            crate::model::Point::default(),
            None,
        );
        app.active_tab_mut().selected_node = Some(decision);
        {
            let program = CanvasProgram::new(&app);
            let node = &app.active_tab().workflow.nodes[&decision];
            let ports = node.kind.outputs();
            assert!(ports.len() > 4, "dense port spacing should be active");
            for (index, port) in ports.iter().enumerate() {
                let position = port_position(node, port.id, false, index, ports.len());
                assert_eq!(program.port_at(position, true), Some((decision, port.id)));
            }
        }

        if let Some(node) = app.active_tab_mut().workflow.nodes.get_mut(&decision)
            && let crate::model::NodeKind::Decision(definition) = &mut node.kind
        {
            definition.mode = crate::model::DecisionMode::Logic;
        }
        let program = CanvasProgram::new(&app);
        let node = &app.active_tab().workflow.nodes[&decision];
        for (index, port) in node.kind.outputs().iter().enumerate() {
            let position = port_position(node, port.id, false, index, node.kind.outputs().len());
            assert_eq!(program.port_at(position, true), Some((decision, port.id)));
        }
    }

    #[test]
    fn canvas_presses_ignore_outside_controls_and_use_local_hit_positions() {
        let (mut app, _) = crate::app::boot();
        let node_id = app.active_tab_mut().workflow.add_node(
            crate::model::NodeKind::TextOutput,
            crate::model::Point { x: 120.0, y: 90.0 },
            None,
        );
        app.active_tab_mut().selected_node = None;
        let program = CanvasProgram::new(&app);
        let bounds = Rectangle {
            x: 300.0,
            y: 200.0,
            width: 700.0,
            height: 500.0,
        };
        let mut state = CanvasState::default();
        let outside = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
        assert!(
            program
                .update(
                    &mut state,
                    &outside,
                    bounds,
                    mouse::Cursor::Available(Point::new(40.0, 60.0)),
                )
                .is_none()
        );
        assert!(state.drag.is_none());

        let inside = program.update(
            &mut state,
            &outside,
            bounds,
            mouse::Cursor::Available(Point::new(bounds.x + 150.0, bounds.y + 110.0)),
        );
        let (message, _, _) = inside.expect("node hit").into_inner();
        assert!(matches!(message, Some(Message::CanvasSelectNode(id)) if id == node_id));
    }

    #[test]
    fn modal_blocks_canvas_wheel_and_press_interactions() {
        let (mut app, _) = crate::app::boot();
        app.modal = Some(crate::app::ModalKind::Settings);
        let viewport = app.active_tab().workflow.viewport;
        let program = CanvasProgram::new(&app);
        let bounds = Rectangle {
            x: 280.0,
            y: 140.0,
            width: 700.0,
            height: 500.0,
        };
        let cursor = mouse::Cursor::Available(Point::new(bounds.x + 200.0, bounds.y + 200.0));
        let mut state = CanvasState::default();
        assert!(
            program
                .update(
                    &mut state,
                    &Event::Mouse(mouse::Event::WheelScrolled {
                        delta: mouse::ScrollDelta::Lines { x: 0.0, y: 2.0 },
                    }),
                    bounds,
                    cursor,
                )
                .is_none()
        );
        assert!(
            program
                .update(
                    &mut state,
                    &Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
                    bounds,
                    cursor,
                )
                .is_none()
        );
        assert_eq!(app.active_tab().workflow.viewport, viewport);
        assert!(state.drag.is_none());
    }
}
