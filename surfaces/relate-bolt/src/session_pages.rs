//! The PULL/DISCARD page-writing and batch-stepping machinery (ADR-0309,
//! ADR-0110): shared by both `session_consume` and `session_stream` so neither
//! sibling depends on the other.

use std::io::Write;
use std::time::Duration;

use relate::Value;

use crate::fields::{ConsumeRequest, NotificationConfig};
use crate::packstream::{chunk_message, encode, encode_error, Pack};
use crate::stream::Demand;
use crate::summary;
use crate::value_codec::{MdbPackError, ValueCodec};

/// PULL streams the rows it takes; DISCARD drops them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Consume {
    Pull,
    Discard,
}

/// What one iteration of serving an active stream batch does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum BatchStep {
    /// Serve `take` rows; rows still remain in the current batch (`has_more`).
    ServePartial { take: usize },
    /// Serve the remaining `take` rows of the current batch, then send `demand`
    /// to the worker, carrying the residual row cap forward.
    ServeAndDemand {
        take: usize,
        demand: Demand,
        cap_left: Option<usize>,
    },
}

pub(crate) fn plan_batch_step(
    batch_len: usize,
    cursor: usize,
    cap: Option<usize>,
    mode: Consume,
) -> BatchStep {
    let remaining = batch_len - cursor;
    let take = ConsumeRequest::clamp(cap, remaining);
    if cursor + take < batch_len {
        BatchStep::ServePartial { take }
    } else {
        let cap_left = cap.map(|n| n - take);
        let demand = match (mode, cap_left) {
            (Consume::Discard, None) => Demand::Skip,
            _ => Demand::Resume,
        };
        BatchStep::ServeAndDemand {
            take,
            demand,
            cap_left,
        }
    }
}

/// Parameters shared by buffered and streamed PULL/DISCARD execution.
pub(super) struct StreamStep<'a> {
    pub(super) request: &'a ConsumeRequest,
    pub(super) mode: Consume,
    pub(super) streamed: &'a mut Duration,
    pub(super) notifications: &'a NotificationConfig,
}

/// One buffered PULL/DISCARD step's outcome (ADR-0309, ADR-0110).
pub(super) enum Page {
    Ending(summary::Metadata),
    HasMore,
    DepthExceeded,
}

fn write_record<W: Write>(
    stream: &mut W,
    row: &[Value],
    codec: ValueCodec,
) -> Result<(), RecordError> {
    let fields = match row
        .iter()
        .map(|v| Pack::from_mdb(v, codec))
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(fields) => fields,
        Err(MdbPackError::DepthExceeded) => return Err(RecordError::DepthExceeded),
        Err(e) => return Err(RecordError::Fatal(encode_error(e.to_string()))),
    };
    let record = Pack::Struct {
        tag: 0x71,
        fields: vec![Pack::List(fields)],
    };
    let framed = chunk_message(
        &encode(&record)
            .map_err(encode_error)
            .map_err(RecordError::Fatal)?,
    );
    stream.write_all(&framed).map_err(RecordError::Fatal)
}

pub(super) enum RecordError {
    DepthExceeded,
    Fatal(std::io::Error),
}

pub(super) fn write_page<W: Write>(
    stream: &mut W,
    rows: &[Vec<Value>],
    codec: ValueCodec,
) -> Result<(), RecordError> {
    for row in rows {
        write_record(stream, row, codec)?;
    }
    Ok(())
}

pub(super) fn write_rows<W: Write>(
    stream: &mut W,
    mode: Consume,
    rows: &[Vec<Value>],
    codec: ValueCodec,
) -> Result<(), RecordError> {
    match mode {
        Consume::Pull => write_page(stream, rows, codec),
        Consume::Discard => Ok(()),
    }
}
