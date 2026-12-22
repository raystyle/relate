//! The spawned mount (ADR-0442): the process half of the MCP session —
//! the spawned child, its stderr drain, and the RAII guard that reaps a
//! clean exit inside the commit frame or kills a refused/dropped child.

use std::path::Path;
use std::process::{Child, ChildStdin};

use serde_json::{Map, Value};

use relate::{Connection, Database};

use super::Session;
use crate::extensions::host::{HostError, RunSummary};
use crate::extensions::manifest::CommandManifest;
use crate::extensions::protocol::Caps;
use relate_codec_host::child::{self, ChildError, Drain};

/// RAII child guard: kills and reaps on drop unless disarmed by [`Self::complete`].
struct ChildGuard(Option<(Child, Drain)>);

impl ChildGuard {
    fn new(child: Child, drain: Drain) -> Self {
        Self(Some((child, drain)))
    }

    fn complete(mut self) -> Result<(), HostError> {
        let (mut child, drain) = self.0.take().expect("a ChildGuard completes once");
        child::wait_and_reap(&mut child, drain)?;
        Ok(())
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some((mut child, drain)) = self.0.take() {
            child::kill_and_reap(&mut child);
            drop(drain);
        }
    }
}

/// A spawned MCP child with its session and reaping guard.
pub(crate) struct McpProcess {
    guard: ChildGuard,
    session: Session<ChildStdin>,
}

impl McpProcess {
    pub(crate) fn drive(
        self,
        store: &Database,
        conn: &mut Connection,
    ) -> Result<Option<RunSummary>, HostError> {
        let Self { guard, session } = self;
        session.drive_with_complete(store, conn, |stdin| {
            drop(stdin);
            guard.complete()
        })
    }
}

pub(crate) fn spawn(
    exe: &Path,
    envelope: &Map<String, Value>,
    caps: Caps,
    command: &CommandManifest,
    current_dir: Option<&Path>,
) -> Result<McpProcess, ChildError> {
    let mut piped = child::spawn_piped(exe, current_dir)?;
    let guard = ChildGuard::new(piped.child, piped.stderr_drain);
    child::write_envelope_line(&mut piped.stdin, envelope)?;
    Ok(McpProcess {
        guard,
        session: Session::new(piped.stdout, piped.stdin, caps, command),
    })
}
