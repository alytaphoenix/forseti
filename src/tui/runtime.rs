use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures::StreamExt;
use iced::Task;
use iced_runtime::{Action, clipboard};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use crate::app;

#[derive(Debug)]
pub enum DriverCommand {
    Spawn(Task<app::Message>),
    Shutdown,
}

#[derive(Debug)]
pub enum TuiEvent {
    Message(app::Message),
    Clipboard(String),
    TaskFailed(String),
    Quit,
}

/// Formats OSC 52 clipboard sequence, wrapping in tmux passthrough when inside tmux.
pub fn osc52_sequence(contents: &str, tmux: bool) -> Vec<u8> {
    let encoded = STANDARD.encode(contents.as_bytes());
    let osc = format!("\x1b]52;c;{encoded}\x07");
    if tmux {
        let escaped = osc.replace('\x1b', "\x1b\x1b");
        format!("\x1bPtmux;{escaped}\x1b\\").into_bytes()
    } else {
        osc.into_bytes()
    }
}

pub fn osc52_for_environment(contents: &str) -> Vec<u8> {
    osc52_sequence(contents, std::env::var_os("TMUX").is_some())
}

pub struct DriverHandle {
    commands: mpsc::UnboundedSender<DriverCommand>,
    events: mpsc::UnboundedReceiver<TuiEvent>,
    pub join: Option<std::thread::JoinHandle<()>>,
}

impl DriverHandle {
    pub fn send(&self, command: DriverCommand) -> Result<(), ()> {
        self.commands.send(command).map_err(|_| ())
    }

    pub fn spawn(&self, task: Task<app::Message>) {
        self.spawn_task(task);
    }

    pub fn spawn_task(&self, task: Task<app::Message>) {
        let _ = self.send(DriverCommand::Spawn(task));
    }

    pub fn try_recv(&mut self) -> Result<TuiEvent, mpsc::error::TryRecvError> {
        self.events.try_recv()
    }

    pub fn shutdown(&mut self) {
        let _ = self.send(DriverCommand::Shutdown);
    }
}

/// Spawns a task stream loop on the current async context.
pub fn spawn_task_stream(
    task: Task<app::Message>,
    events: mpsc::UnboundedSender<TuiEvent>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let Some(mut stream) = iced_runtime::task::into_stream(task) else {
            return;
        };
        while let Some(action) = stream.next().await {
            match action {
                Action::Output(message) => {
                    if events.send(TuiEvent::Message(message)).is_err() {
                        return;
                    }
                }
                Action::Clipboard(clipboard::Action::Write { contents, .. }) => {
                    if events.send(TuiEvent::Clipboard(contents)).is_err() {
                        return;
                    }
                }
                Action::Clipboard(clipboard::Action::Read { channel, .. }) => {
                    let _ = channel.send(None);
                }
                Action::Exit => {
                    let _ = events.send(TuiEvent::Quit);
                }
                Action::Widget(_)
                | Action::LoadFont { .. }
                | Action::Window(_)
                | Action::Image(_)
                | Action::System(_)
                | Action::Reload => {
                    // Terminal focus, fonts, native windows/images/system surfaces are owned by the TUI.
                }
            }
        }
    })
}

/// Creates the Tokio runtime on the caller thread (before terminal init) and
/// moves it to a dedicated owner thread which drives every iced task stream.
pub fn start_driver(runtime: tokio::runtime::Runtime) -> Result<DriverHandle, String> {
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<DriverCommand>();
    let (event_tx, event_rx) = mpsc::unbounded_channel::<TuiEvent>();
    let join = std::thread::Builder::new()
        .name("forseti-tui-driver".into())
        .spawn(move || {
            runtime.block_on(async move {
                let mut set = JoinSet::new();
                loop {
                    tokio::select! {
                        command = cmd_rx.recv() => match command {
                            Some(DriverCommand::Spawn(task)) => {
                                let events_tx = event_tx.clone();
                                set.spawn(async move {
                                    if let Some(mut stream) = iced_runtime::task::into_stream(task) {
                                        while let Some(action) = stream.next().await {
                                            let forward = match action {
                                                Action::Output(message) => Some(TuiEvent::Message(message)),
                                                Action::Clipboard(clipboard::Action::Write { contents, .. }) => {
                                                    Some(TuiEvent::Clipboard(contents))
                                                }
                                                Action::Clipboard(clipboard::Action::Read { channel, .. }) => {
                                                    let _ = channel.send(None);
                                                    None
                                                }
                                                Action::Exit => Some(TuiEvent::Quit),
                                                Action::Widget(_)
                                                | Action::LoadFont { .. }
                                                | Action::Window(_)
                                                | Action::Image(_)
                                                | Action::System(_)
                                                | Action::Reload => None,
                                            };
                                            if let Some(event) = forward {
                                                if events_tx.send(event).is_err() {
                                                    break;
                                                }
                                            }
                                        }
                                    }
                                });
                            }
                            Some(DriverCommand::Shutdown) | None => {
                                set.abort_all();
                                while let Some(result) = set.join_next().await {
                                    let _ = result;
                                }
                                break;
                            }
                        },
                        Some(result) = set.join_next(), if !set.is_empty() => {
                            if let Err(error) = result {
                                if !error.is_cancelled() {
                                    let _ = event_tx.send(TuiEvent::TaskFailed(format!("background task failed: {error}")));
                                }
                            }
                        }
                    }
                }
            });
            runtime.shutdown_timeout(Duration::from_secs(2));
        })
        .map_err(|error| format!("could not start task driver thread: {error}"))?;
    Ok(DriverHandle {
        commands: cmd_tx,
        events: event_rx,
        join: Some(join),
    })
}
