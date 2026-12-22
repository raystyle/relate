//! The generator spine's unit tests, a child of `feed.rs` so they keep its
//! private items in scope.

use std::cell::Cell;
use std::collections::BTreeMap;

use super::*;
use crate::graph::Graph;
use crate::overlay::ExecGraph;

/// [`drive_source_into_fold`] honors `FeedSource::open` returning `false`,
/// stops pulling and opening once `fold.page_full()` holds, and abandons the
/// source on exit.
#[test]
fn drive_source_into_fold_respects_skip_page_full_and_abandon() {
    struct DummySource {
        opened: usize,
        remaining: usize,
        abandoned: bool,
    }
    impl FeedSource for DummySource {
        fn open(&mut self, _: ExecCtx<'_>, _: Row) -> Result<bool> {
            self.opened += 1;
            if self.opened == 1 {
                return Ok(false);
            }
            self.remaining = 5;
            Ok(true)
        }
        fn charge_facts(&self) -> Result<(usize, usize)> {
            Ok((self.remaining, 0))
        }
        fn pull(&mut self, _: ExecCtx<'_>) -> Result<Option<Row>> {
            if self.remaining == 0 {
                return Ok(None);
            }
            self.remaining -= 1;
            Ok(Some(Row::new()))
        }
        fn abandon(&mut self) {
            self.remaining = 0;
            self.abandoned = true;
        }
    }

    struct CappedFold {
        cap: usize,
        seen: Cell<usize>,
    }
    impl RowFold for CappedFold {
        fn offer(&self, _: &ExecGraph<'_>, _: Row) -> Result<()> {
            self.seen.set(self.seen.get() + 1);
            Ok(())
        }
        fn page_bound(&self) -> Option<usize> {
            Some(self.cap.saturating_sub(self.seen.get()))
        }
    }

    let graph = Graph::default();
    let view = ExecGraph::read(&graph);
    let params = BTreeMap::new();
    let ctx = ExecCtx::new(&view, &params);
    let mut source = DummySource {
        opened: 0,
        remaining: 0,
        abandoned: false,
    };
    let fold = CappedFold {
        cap: 3,
        seen: Cell::new(0),
    };
    let inputs = vec![Row::new(), Row::new(), Row::new()];
    drive_source_into_fold(ctx, &mut source, inputs, &fold).expect("infallible");
    assert_eq!(fold.seen.get(), 3, "stopped at page_full");
    assert_eq!(source.opened, 2, "skipped row 1, stopped before row 3");
    assert!(source.abandoned, "abandoned half-consumed row 2 on exit");
    assert_eq!(source.remaining, 0);
}

/// [`StreamedFeed::generate`] moves directly to the next input row when
/// `FeedSource::open` returns `Ok(false)`, without calling `pull` on the
/// skipped row.
#[test]
fn streamed_feed_generate_skips_false_open_without_extra_pull() {
    struct SkipTwoThenEmit {
        opens: Rc<Cell<usize>>,
        pulls: Rc<Cell<usize>>,
        remaining: usize,
    }
    impl FeedSource for SkipTwoThenEmit {
        fn open(&mut self, _: ExecCtx<'_>, _: Row) -> Result<bool> {
            let n = self.opens.get() + 1;
            self.opens.set(n);
            if n <= 2 {
                return Ok(false);
            }
            self.remaining = 1;
            Ok(true)
        }
        fn charge_facts(&self) -> Result<(usize, usize)> {
            Ok((self.remaining, 0))
        }
        fn pull(&mut self, _: ExecCtx<'_>) -> Result<Option<Row>> {
            self.pulls.set(self.pulls.get() + 1);
            if self.remaining == 0 {
                return Ok(None);
            }
            self.remaining -= 1;
            Ok(Some(Row::new()))
        }
        fn abandon(&mut self) {
            self.remaining = 0;
        }
    }

    let graph = Graph::default();
    let view = ExecGraph::read(&graph);
    let params = BTreeMap::new();
    let ctx = ExecCtx::new(&view, &params);
    let opens = Rc::new(Cell::new(0));
    let pulls = Rc::new(Cell::new(0));
    let mut feed = StreamedFeed::new(
        ctx,
        vec![Row::new(), Row::new(), Row::new()],
        Box::new(SkipTwoThenEmit {
            opens: std::rc::Rc::<std::cell::Cell<usize>>::clone(&opens),
            pulls: std::rc::Rc::<std::cell::Cell<usize>>::clone(&pulls),
            remaining: 0,
        }),
        None,
    );
    assert!(feed.generate().expect("infallible").is_some());
    assert_eq!(opens.get(), 3, "skipped first two rows, opened third");
    // 1 initial pull on unopened source -> None, then 1 pull after row 3 opened -> Some.
    assert_eq!(pulls.get(), 2, "skipped rows never caused extra pulls");
    assert!(feed.generate().expect("infallible").is_none());
}
