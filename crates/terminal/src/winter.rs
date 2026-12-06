//! Zed's pty behind Winter's `Connection` trait.
//!
//! Zed keeps its process layer — `open_pty`, the shell and environment
//! construction, `PtyProcessInfo`, WSL and SSH — and Winter owns the emulation.
//! The seam is [`ZedConnection`]: the reader below forwards the pty's raw bytes,
//! the terminal drains them, and input goes back as commands
//! (DESIGN-winter.md, Appendix E).
//!
//! The reader is the alacritty event loop with the parser removed: it polls the
//! pty, drains it on every readable event, writes queued input, and reports the
//! child's exit. Nothing in it knows about a terminal.
#![allow(
    dead_code,
    reason = "the terminal adopts this backend in a follow-up commit"
)]

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::thread::JoinHandle;

use alacritty_terminal::event::{OnResize, WindowSize};
use alacritty_terminal::tty::{self, ChildEvent, EventedPty, EventedReadWrite};
use async_channel::{Receiver, Sender, TryRecvError};
use futures::channel::mpsc::UnboundedSender;
use polling::{Event as PollEvent, Events, PollMode, Poller};

use ::winter::term_connection::Connection;

use crate::{PtyEvent, TerminalBackendEvent};

/// The most the reader takes from the pty in one call.
const READ_BUFFER_SIZE: usize = 64 * 1024;

/// The pty's cell size in pixels, shared with the reader.
///
/// Winter's `Connection::resize` takes cells, not pixels (ADR 082), while a pty
/// needs both. `Terminal::set_size` writes these before it resizes the engine,
/// and the connection reads them back when the resize reaches it.
#[derive(Default)]
pub(crate) struct CellMetrics {
    width: AtomicU16,
    height: AtomicU16,
}

impl CellMetrics {
    pub(crate) fn set(&self, width: u16, height: u16) {
        self.width.store(width, Ordering::Release);
        self.height.store(height, Ordering::Release);
    }

    pub(crate) fn get(&self) -> (u16, u16) {
        (
            self.width.load(Ordering::Acquire),
            self.height.load(Ordering::Acquire),
        )
    }
}

/// Whether the reader saw the child exit.
#[derive(Default)]
pub(crate) struct ExitState {
    ended: AtomicBool,
}

impl ExitState {
    pub(crate) fn ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }

    pub(crate) fn mark_ended(&self) {
        self.ended.store(true, Ordering::Release);
    }
}

/// A command for the reader.
pub(crate) enum PtyCommand {
    Input(Vec<u8>),
    Resize {
        columns: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
    },
    Shutdown,
}

/// The terminal's end of the reader's command channel.
#[derive(Clone)]
pub(crate) struct CommandSender {
    tx: Sender<PtyCommand>,
    poller: Arc<Poller>,
}

impl CommandSender {
    fn send(&self, command: PtyCommand) -> io::Result<()> {
        // A full channel is a reader that stopped reading, which is the same
        // failure as a dropped one: the pty can no longer take input.
        self.tx
            .try_send(command)
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        // The reader spends its life blocked in `Poller::wait`, so nothing would
        // look at the command channel without a wake.
        self.poller.notify()
    }
}

/// A pty's output and input, as Winter drives it.
pub(crate) struct ZedConnection {
    output: Receiver<Vec<u8>>,
    commands: CommandSender,
    exit: Arc<ExitState>,
    metrics: Arc<CellMetrics>,
}

impl ZedConnection {
    /// Starts the reader and returns the connection, the channel that injects
    /// output, and the reader's handle.
    pub(crate) fn spawn(
        pty: tty::Pty,
        metrics: Arc<CellMetrics>,
        events: UnboundedSender<PtyEvent>,
        drain_on_exit: bool,
    ) -> io::Result<(Self, Sender<Vec<u8>>, JoinHandle<()>)> {
        let (output_tx, output) = async_channel::unbounded();
        let (command_tx, commands) = async_channel::unbounded();
        let poller = Arc::new(Poller::new()?);
        let exit = Arc::new(ExitState::default());
        let reader = spawn_reader(
            pty,
            poller.clone(),
            output_tx.clone(),
            commands,
            exit.clone(),
            events,
            drain_on_exit,
        )?;
        let connection = Self {
            output,
            commands: CommandSender {
                tx: command_tx,
                poller,
            },
            exit,
            metrics,
        };
        Ok((connection, output_tx, reader))
    }

    pub(crate) fn new(
        output: Receiver<Vec<u8>>,
        commands: CommandSender,
        exit: Arc<ExitState>,
        metrics: Arc<CellMetrics>,
    ) -> Self {
        Self {
            output,
            commands,
            exit,
            metrics,
        }
    }
}

/// A cell count as the pty layer names it.
fn cells(count: i32) -> u16 {
    count.clamp(1, i32::from(u16::MAX)) as u16
}

impl Connection for ZedConnection {
    fn drain_into(&mut self, out: &mut Vec<u8>) -> bool {
        while let Ok(chunk) = self.output.try_recv() {
            out.extend_from_slice(&chunk);
        }
        self.exit.ended()
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.commands.send(PtyCommand::Input(bytes.to_vec()))
    }

    fn resize(&mut self, columns: i32, rows: i32) -> io::Result<()> {
        let (cell_width, cell_height) = self.metrics.get();
        self.commands.send(PtyCommand::Resize {
            columns: cells(columns),
            rows: cells(rows),
            cell_width,
            cell_height,
        })
    }

    fn exited(&mut self) -> bool {
        self.exit.ended()
    }

    fn close(&mut self) {
        // The reader may already be gone; a dropped channel means there is
        // nothing left to stop.
        if let Err(error) = self.commands.send(PtyCommand::Shutdown) {
            log::debug!("terminal reader already stopped: {error}");
        }
    }
}

fn spawn_reader(
    mut pty: tty::Pty,
    poll: Arc<Poller>,
    output: Sender<Vec<u8>>,
    commands: Receiver<PtyCommand>,
    exit: Arc<ExitState>,
    events: UnboundedSender<PtyEvent>,
    drain_on_exit: bool,
) -> io::Result<JoinHandle<()>> {
    // SAFETY: the pty is moved into the reader thread, which lives no longer
    // than the poller and deregisters before it returns.
    unsafe {
        pty.register(&poll, PollEvent::readable(0), PollMode::Level)?;
    }

    std::thread::Builder::new()
        .name("zed terminal reader".into())
        .spawn(move || {
            run_reader(
                &mut pty,
                &poll,
                &output,
                &commands,
                &exit,
                &events,
                drain_on_exit,
            );
            if let Err(error) = pty.deregister(&poll) {
                log::debug!("terminal reader could not deregister: {error}");
            }
        })
}

/// The reader body.
///
/// Commands are taken before the pty is read, so typing is not starved by a
/// program that produces output faster than the terminal drains it.
fn run_reader(
    pty: &mut tty::Pty,
    poll: &Arc<Poller>,
    output: &Sender<Vec<u8>>,
    commands: &Receiver<PtyCommand>,
    exit: &ExitState,
    events: &UnboundedSender<PtyEvent>,
    drain_on_exit: bool,
) {
    let mut buffers = Events::with_capacity(NonZeroUsize::new(64).unwrap_or(NonZeroUsize::MIN));
    let mut bytes = vec![0u8; READ_BUFFER_SIZE];
    let mut queue = VecDeque::new();
    let mut wants_write = false;

    loop {
        buffers.clear();
        match poll.wait(&mut buffers, None) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => {
                log::debug!("terminal reader could not poll: {error}");
                return;
            }
        }

        loop {
            match commands.try_recv() {
                Ok(PtyCommand::Input(input)) => queue.push_back(input),
                Ok(PtyCommand::Resize {
                    columns,
                    rows,
                    cell_width,
                    cell_height,
                }) => pty.on_resize(WindowSize {
                    num_lines: rows,
                    num_cols: columns,
                    cell_width,
                    cell_height,
                }),
                Ok(PtyCommand::Shutdown) => return,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Closed) => return,
            }
        }

        // The child is asked before the pty is read: a final read may still be
        // possible when it exits, which is `drain_on_exit`.
        if let Some(ChildEvent::Exited(status)) = pty.next_child_event() {
            if drain_on_exit {
                read_until_eof(pty, &mut bytes, output, events);
            }
            exit.mark_ended();
            let event = match status {
                Some(status) => TerminalBackendEvent::ChildExit(status),
                None => TerminalBackendEvent::Exit,
            };
            send(events, event);
            return;
        }

        read_available(pty, &mut bytes, output, events);
        send(events, TerminalBackendEvent::Wakeup);

        if !queue.is_empty() {
            match write_queue(pty, &mut queue) {
                Ok(wants) => {
                    if wants != wants_write {
                        wants_write = wants;
                        let interest = if wants_write {
                            PollEvent::all(0)
                        } else {
                            PollEvent::readable(0)
                        };
                        if let Err(error) = pty.reregister(poll, interest, PollMode::Level) {
                            log::debug!("terminal reader could not reregister: {error}");
                            return;
                        }
                    }
                }
                Err(error) => {
                    log::debug!("terminal write failed: {error}");
                    return;
                }
            }
        }
    }
}

/// Reads what the pty has, stopping at the first `WouldBlock`.
fn read_available(
    pty: &mut tty::Pty,
    bytes: &mut [u8],
    output: &Sender<Vec<u8>>,
    events: &UnboundedSender<PtyEvent>,
) {
    loop {
        match pty.reader().read(bytes) {
            Ok(0) => break,
            Ok(count) => deliver(output, events, &bytes[..count]),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            #[cfg(target_os = "linux")]
            Err(error) if error.raw_os_error() == Some(libc::EIO) => break,
            Err(error) => {
                log::debug!("terminal read failed: {error}");
                break;
            }
        }
    }
}

/// Reads to the end of the stream after the child exits.
fn read_until_eof(
    pty: &mut tty::Pty,
    bytes: &mut [u8],
    output: &Sender<Vec<u8>>,
    events: &UnboundedSender<PtyEvent>,
) {
    loop {
        match pty.reader().read(bytes) {
            Ok(0) => break,
            Ok(count) => deliver(output, events, &bytes[..count]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

/// Writes the queued input, returning whether any is still pending.
fn write_queue(pty: &mut tty::Pty, queue: &mut VecDeque<Vec<u8>>) -> io::Result<bool> {
    while let Some(front) = queue.front_mut() {
        let written = match pty.writer().write(front) {
            Ok(0) => return Ok(true),
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(true),
            Err(error) => return Err(error),
        };
        front.drain(..written);
        if front.is_empty() {
            queue.pop_front();
        }
    }
    Ok(false)
}

/// Hands one read to the terminal and to the shadow emulator.
///
/// The engine drains the channel on its own; the `Output` event carries the
/// same bytes to the alacritty term on the UI thread, which stays authoritative
/// while the Winter projection is still being compared against it.
fn deliver(output: &Sender<Vec<u8>>, events: &UnboundedSender<PtyEvent>, bytes: &[u8]) {
    if let Err(error) = output.try_send(bytes.to_vec()) {
        log::debug!("terminal output dropped: {error}");
    }
    send(events, TerminalBackendEvent::Output(bytes.to_vec()));
}

/// Tells the terminal something happened.
fn send(events: &UnboundedSender<PtyEvent>, event: TerminalBackendEvent) {
    if let Err(error) = events.unbounded_send(PtyEvent::Event(event, 0)) {
        log::debug!("terminal event dropped: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connection() -> (
        ZedConnection,
        Sender<Vec<u8>>,
        Receiver<PtyCommand>,
        Arc<ExitState>,
        Arc<CellMetrics>,
    ) {
        let (output_tx, output) = async_channel::unbounded();
        let (command_tx, commands) = async_channel::unbounded();
        let exit = Arc::new(ExitState::default());
        let metrics = Arc::new(CellMetrics::default());
        let poller = Arc::new(Poller::new().expect("a poller"));
        let connection = ZedConnection::new(
            output,
            CommandSender {
                tx: command_tx,
                poller,
            },
            exit.clone(),
            metrics.clone(),
        );
        (connection, output_tx, commands, exit, metrics)
    }

    #[test]
    fn a_drained_connection_appends_in_order_and_reports_the_end() {
        let (mut connection, output, _commands, exit, _metrics) = connection();
        output
            .try_send(b"one".to_vec())
            .expect("room in the channel");
        output
            .try_send(b"two".to_vec())
            .expect("room in the channel");

        let mut bytes = Vec::new();
        assert!(!connection.drain_into(&mut bytes));
        assert_eq!(bytes, b"onetwo".to_vec());

        exit.mark_ended();
        let mut bytes = Vec::new();
        assert!(connection.drain_into(&mut bytes));
        assert!(bytes.is_empty());
    }

    #[test]
    fn a_resize_carries_the_last_cell_metrics() {
        let (mut connection, _output, commands, _exit, metrics) = connection();
        metrics.set(8, 16);

        connection.resize(80, 24).expect("a reader");

        match commands.try_recv().expect("a command") {
            PtyCommand::Resize {
                columns,
                rows,
                cell_width,
                cell_height,
            } => assert_eq!((columns, rows, cell_width, cell_height), (80, 24, 8, 16)),
            _ => panic!("expected a resize"),
        }
    }

    #[test]
    fn written_bytes_reach_the_reader_as_input() {
        let (mut connection, _output, commands, _exit, _metrics) = connection();

        connection.write(b"ls\r").expect("a reader");

        match commands.try_recv().expect("a command") {
            PtyCommand::Input(bytes) => assert_eq!(bytes, b"ls\r".to_vec()),
            _ => panic!("expected input"),
        }
    }

    #[test]
    fn a_close_asks_the_reader_to_stop() {
        let (mut connection, _output, commands, _exit, _metrics) = connection();

        connection.close();

        assert!(matches!(
            commands.try_recv().expect("a command"),
            PtyCommand::Shutdown
        ));
    }
}
