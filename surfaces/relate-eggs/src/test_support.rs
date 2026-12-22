//! Test-only session and handler-dispatch fixtures shared by egg unit tests.

use crate::{Caps, Ctx, Handler, Refusal};

/// UTF-8 plain (no truecolor) terminal capabilities for handler tests.
pub(crate) const PLAIN: Caps = Caps {
    utf8: true,
    truecolor: false,
};

/// Open an in-memory database and connection for handler tests.
pub(crate) fn session() -> (relate::Database, relate::Connection) {
    let db = relate::Database::open(":memory:").expect("open in-memory db");
    let conn = db.connect().expect("connect");
    (db, conn)
}

/// Invoke `handler` against an open session, returning its result and UTF-8 output.
pub(crate) fn drive(
    handler: Handler,
    db: &relate::Database,
    conn: &mut relate::Connection,
    caps: Caps,
    raw_args: &str,
    columns: usize,
) -> (Result<(), Refusal>, String) {
    let mut out = Vec::new();
    let args = crate::split_args(raw_args);
    let result = handler(
        &mut Ctx {
            db,
            conn,
            out: &mut out,
            caps,
            raw_args,
            columns,
            rows: 24,
        },
        &args,
    );
    (result, String::from_utf8(out).expect("utf8"))
}

/// Assert that `handler` refuses `raw_args` with `Refusal::Usage(usage)`.
#[cfg(feature = "games")]
pub(crate) fn assert_usage_refusal(handler: Handler, raw_args: &str, usage: &'static str) {
    let (db, mut conn) = session();
    let (result, _) = drive(handler, &db, &mut conn, PLAIN, raw_args, 80);
    assert_eq!(result, Err(Refusal::Usage(usage)));
}
