//! Zed's pty behind Winter's `Connection` trait.
//!
//! Zed keeps its process layer — `open_pty`, the shell and environment
//! construction, `PtyProcessInfo`, WSL and SSH — and Winter owns the emulation.
//! The seam is [`ZedConnection`]: the reader forwards the pty's raw bytes, the
//! terminal drains them, and input goes back as commands (DESIGN-winter.md,
//! Appendix E).
//!
//! The reader that fills these channels is the next step; until it lands the
//! connection is exercised by its own tests.
#![allow(
    dead_code,
    reason = "the terminal adopts this backend in a follow-up commit"
)]

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};

use async_channel::{Receiver, Sender};

use ::winter::term_connection::Connection;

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
}

impl CommandSender {
    fn send(&self, command: PtyCommand) -> io::Result<()> {
        // A full channel is a reader that stopped reading, which is the same
        // failure as a dropped one: the pty can no longer take input.
        self.tx
            .try_send(command)
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))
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
        let connection = ZedConnection::new(
            output,
            CommandSender { tx: command_tx },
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
