use std::rc::Rc;

use relate_core::{Error, Result};

use crate::overlay::ExecGraph;
use crate::row::Row;

use super::super::aggregate::Aggregation;
use super::super::footprint::Footprint;
use super::super::match_chain::LandingKind;
use super::super::post_merge::Landed;
use super::super::profile_tick::ParkedFacts;
use super::super::project::{ProjectionInput, RowSource};
use super::super::stream::RowStream;
use super::super::RowFeed;
use super::handoff::{drain_across_boundary, ClauseFootprint};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(in crate::exec) enum Carrier<S, R, L, A> {
    Stream(S),
    SinkProjected(R),
    SinkLanded(L),
    Folded(A),
}

pub(in crate::exec) type ClauseCarrier<'a> =
    Carrier<RowStream<'a>, Vec<Row>, Landed, Box<Aggregation<'a>>>;

pub(super) enum StreamingProjection {
    TerminalReturn,
    MappingWith { downstream_limit: bool },
    BreakingWith,
}

pub(super) enum StreamOrProject<S, C> {
    Stream { stream: S, source: RowSource },
    Project(C),
}

impl<S, R, L, A> Carrier<S, R, L, A> {
    pub(super) fn into_stream(self) -> Result<S> {
        match self {
            Self::Stream(stream) => Ok(stream),
            Self::SinkProjected(_) | Self::SinkLanded(_) | Self::Folded(_) => Err(Error::internal(
                "an unconsumed projection carrier reached a non-projection clause",
            )),
        }
    }

    pub(super) fn into_streaming_or_project(
        self,
        mode: StreamingProjection,
        is_held: impl FnOnce(&S) -> bool,
        hold: impl FnOnce(R) -> S,
    ) -> StreamOrProject<S, Self> {
        let allow_held = match mode {
            StreamingProjection::BreakingWith => return StreamOrProject::Project(self),
            StreamingProjection::TerminalReturn => true,
            StreamingProjection::MappingWith { downstream_limit } => downstream_limit,
        };
        match self {
            Self::Stream(stream) if allow_held || !is_held(&stream) => StreamOrProject::Stream {
                stream,
                source: RowSource::Bindings,
            },
            Self::SinkProjected(rows) if allow_held => StreamOrProject::Stream {
                stream: hold(rows),
                source: RowSource::SinkProjected,
            },
            other => StreamOrProject::Project(other),
        }
    }
}

impl<'a> ClauseCarrier<'a> {
    pub(in crate::exec) fn empty() -> Self {
        Self::Stream(RowStream::empty())
    }

    pub(in crate::exec) fn held(rows: Vec<Row>) -> Self {
        Self::Stream(RowStream::held(rows))
    }

    pub(in crate::exec) fn from_rows(rows: Vec<Row>, source: RowSource) -> Self {
        match source {
            RowSource::Bindings => Self::Stream(RowStream::held(rows)),
            RowSource::SinkProjected => Self::SinkProjected(rows),
            RowSource::SinkLanded(tail) => Self::SinkLanded(tail.into_landed(rows)),
        }
    }

    pub(in crate::exec) fn from_landing(kind: LandingKind<'a>) -> Self {
        match kind {
            LandingKind::Folded(aggregation) => Self::Folded(aggregation),
            LandingKind::Rows { rows, source } => Self::from_rows(rows, source),
        }
    }

    pub(in crate::exec) fn probe(&self) -> &[Row] {
        match self {
            Self::Stream(stream) => stream.probe(),
            Self::SinkProjected(rows) => rows,
            Self::SinkLanded(landed) => &landed.rows,
            Self::Folded(_) => &[],
        }
    }

    pub(super) fn stop(self) -> Result<()> {
        match self {
            Self::Stream(mut stream) => stream.stop(),
            Self::SinkProjected(_) | Self::SinkLanded(_) | Self::Folded(_) => Ok(()),
        }
    }

    pub(super) fn drain_across_boundary(self, clause: &ClauseFootprint<'_>) -> Result<Self> {
        match self {
            Self::Stream(stream) => Ok(Self::Stream(drain_across_boundary(stream, clause)?)),
            other @ (Self::SinkProjected(_) | Self::SinkLanded(_) | Self::Folded(_)) => Ok(other),
        }
    }

    pub(super) fn note_pending<'f>(
        &mut self,
        footprint: impl FnOnce() -> &'f Footprint,
        graph: &'a ExecGraph<'a>,
    ) {
        if let Self::Stream(stream) = self {
            stream.note_pending(footprint, graph);
        }
    }

    pub(super) fn into_projection_input(
        self,
    ) -> (Option<Rc<ParkedFacts<'a>>>, ProjectionInput<'a>) {
        match self {
            Self::Stream(stream) => {
                let facts = stream.facts();
                (facts, ProjectionInput::Feed(RowFeed::Held(stream)))
            }
            Self::SinkProjected(rows) => (None, ProjectionInput::SinkProjected(rows)),
            Self::SinkLanded(landed) => (None, ProjectionInput::SinkLanded(landed)),
            Self::Folded(aggregation) => {
                (None, ProjectionInput::Feed(RowFeed::Folded(aggregation)))
            }
        }
    }
}

#[cfg(test)]
#[path = "carrier_tests.rs"]
mod tests;
