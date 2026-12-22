//! Java's character-class state machine and ASCII case folding: nesting
//! depth, in-class `\Q…\E` quoting, range-operator and leading-caret
//! tracking, and under `(?i)` without `(?u)` spelling folded member
//! letters and ranges (`[a-c]` is `[a-cA-C]`) while skipping `(?x)`
//! free-spacing trivia and `\Q…\E` delimiters around `-`.

use super::flags::Flags;
use super::literal::{ascii_other_case, escaped_char, fold_spelling, push_hex, SpanContext};
use super::sets::{free_spacing_prefix, RANGE_SLOT_VT};
use super::JavaRefusal;

/// Byte length (`Some(2)`) when `rest` starts with one of the two
/// doubled character-class set operators (`&&` intersection, `~~`
/// symmetric difference).
pub(super) fn doubled_operator(rest: &str) -> Option<usize> {
    (rest.starts_with("&&") || rest.starts_with("~~")).then_some(2)
}

/// How an escape or folded class element inside a character class
/// affects range tracking.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ClassAtom {
    /// One character that can start or end a class range.
    Member,
    /// A character set (`\w`, `\d`, `\s`, `\h`, `\v`, `\p{…}`) or
    /// completed range that cannot start a range.
    Set,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ClassState {
    AfterOpen,
    AfterOpenTrivia,
    Start,
    AfterMember,
    PendingRange,
}

impl ClassState {
    fn after_member(self) -> Self {
        match self {
            ClassState::PendingRange => ClassState::Start,
            ClassState::AfterOpen
            | ClassState::AfterOpenTrivia
            | ClassState::Start
            | ClassState::AfterMember => ClassState::AfterMember,
        }
    }

    fn after_dash(self) -> Self {
        match self {
            // `-` right after a member opens a range.
            ClassState::AfterMember => ClassState::PendingRange,
            // `-` at the start of a class (`[-a]`, `[^-a]`) or right
            // after a completed range (`[a-z-0]`) is a literal member.
            ClassState::AfterOpen | ClassState::AfterOpenTrivia | ClassState::Start => {
                ClassState::AfterMember
            }
            // A second `-` after a range operator (`[a--b]`) ends the range.
            ClassState::PendingRange => ClassState::Start,
        }
    }

    fn at_start(self) -> bool {
        matches!(
            self,
            ClassState::AfterOpen | ClassState::AfterOpenTrivia | ClassState::Start
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
enum ClassContext {
    #[default]
    Outside,
    Inside {
        top: ClassState,
        outer: Vec<ClassState>,
        in_quote: bool,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(super) struct ClassStack {
    ctx: ClassContext,
}

impl ClassStack {
    pub(super) fn context(&self) -> SpanContext {
        match self.ctx {
            ClassContext::Outside => SpanContext::TopLevel,
            ClassContext::Inside { .. } => SpanContext::InClass,
        }
    }

    pub(super) fn in_quote(&self) -> bool {
        matches!(self.ctx, ClassContext::Inside { in_quote: true, .. })
    }

    fn set_in_quote(&mut self, quoted: bool) {
        if let ClassContext::Inside { in_quote, .. } = &mut self.ctx {
            *in_quote = quoted;
        }
    }

    pub(super) fn enter_quote(&mut self) {
        self.set_in_quote(true);
    }

    pub(super) fn leave_quote(&mut self) {
        self.set_in_quote(false);
    }

    pub(super) fn open(&mut self, negated: bool) {
        let initial = if negated {
            ClassState::Start
        } else {
            ClassState::AfterOpen
        };
        match &mut self.ctx {
            ClassContext::Outside => {
                self.ctx = ClassContext::Inside {
                    top: initial,
                    outer: Vec::new(),
                    in_quote: false,
                };
            }
            ClassContext::Inside { top, outer, .. } => {
                outer.push(*top);
                *top = initial;
            }
        }
    }

    pub(super) fn close(&mut self) {
        match &mut self.ctx {
            ClassContext::Outside => {}
            ClassContext::Inside { top, outer, .. } => match outer.pop() {
                Some(prev) => {
                    *top = prev;
                    self.apply_atom(ClassAtom::Set);
                }
                None => self.ctx = ClassContext::Outside,
            },
        }
    }

    fn top(&self) -> Option<ClassState> {
        match self.ctx {
            ClassContext::Outside => None,
            ClassContext::Inside { top, .. } => Some(top),
        }
    }

    pub(super) fn ends_range(&self) -> bool {
        self.top() == Some(ClassState::PendingRange)
    }

    fn at_start(&self) -> bool {
        self.top().is_some_and(ClassState::at_start)
    }

    pub(super) fn escapes_leading_caret(&self) -> bool {
        self.top() == Some(ClassState::AfterOpenTrivia)
    }

    pub(super) fn is_leading_negation(&self) -> bool {
        self.top() == Some(ClassState::AfterOpen)
    }

    fn transition(&mut self, next: impl FnOnce(ClassState) -> ClassState) {
        if let ClassContext::Inside { top, .. } = &mut self.ctx {
            *top = next(*top);
        }
    }

    pub(super) fn note_trivia(&mut self) {
        self.transition(|state| match state {
            ClassState::AfterOpen => ClassState::AfterOpenTrivia,
            other => other,
        });
    }

    pub(super) fn reset(&mut self) {
        self.transition(|_| ClassState::Start);
    }

    pub(super) fn note_member(&mut self) {
        self.transition(ClassState::after_member);
    }

    pub(super) fn note_dash(&mut self) {
        self.transition(ClassState::after_dash);
    }

    pub(super) fn apply_atom(&mut self, atom: ClassAtom) {
        match atom {
            ClassAtom::Member => self.note_member(),
            ClassAtom::Set => self.reset(),
        }
    }

    pub(super) fn fold_member(
        &mut self,
        rest: &str,
        flags: Flags,
    ) -> Result<Option<(String, usize)>, JavaRefusal> {
        let Some((low, low_len, range_only)) = self.leading_member(rest)? else {
            return Ok(None);
        };
        if !self.ends_range() {
            if let Some((high, tail_len, end_in_quote)) =
                range_tail(&rest[low_len..], self.in_quote(), flags)?
            {
                let Some(spelling) = fold_range(low, high) else {
                    return Ok(None);
                };
                self.set_in_quote(end_in_quote);
                self.apply_atom(ClassAtom::Set);
                return Ok(Some((spelling, low_len + tail_len)));
            }
        }
        if range_only {
            return Ok(None);
        }
        if let Some(spelling) = fold_spelling(low, SpanContext::InClass) {
            self.apply_atom(ClassAtom::Member);
            return Ok(Some((spelling, low_len)));
        }
        Ok(None)
    }

    fn leading_member(&self, rest: &str) -> Result<Option<(char, usize, bool)>, JavaRefusal> {
        let in_quote = self.in_quote();
        if !in_quote && self.is_leading_negation() && rest.starts_with('^') {
            return Ok(None);
        }
        if let Some((c, len)) = read_member(rest, in_quote)? {
            return Ok(Some((c, len, false)));
        }
        if !in_quote && !self.ends_range() {
            if self.at_start() && rest.starts_with('-') {
                return Ok(Some(('-', 1, true)));
            }
            if rest.starts_with(r"\v") {
                return Ok(Some((RANGE_SLOT_VT, r"\v".len(), true)));
            }
        }
        Ok(None)
    }
}

/// One class member as the character it names, with its byte length:
/// inside a `\Q…\E` span, every character until `\E` is a literal
/// member; outside, a literal that is not class syntax or an escape
/// naming one character. `None` for anything else — class syntax, a set
/// escape, or `\E` closing a quote — which the walk reads on its own.
fn read_member(rest: &str, in_quote: bool) -> Result<Option<(char, usize)>, JavaRefusal> {
    if in_quote {
        if rest.is_empty() || rest.starts_with(r"\E") {
            return Ok(None);
        }
        let c = rest
            .chars()
            .next()
            .expect("non-empty slice has a leading char");
        return Ok(Some((c, c.len_utf8())));
    }
    let Some(c) = rest.chars().next() else {
        return Ok(None);
    };
    if doubled_operator(rest).is_some() {
        return Ok(None);
    }
    match c {
        '[' | ']' | '-' => Ok(None),
        '\\' => Ok(escaped_char(&rest[1..])?.map(|decoded| (decoded.c, 1 + decoded.used))),
        c => Ok(Some((c, c.len_utf8()))),
    }
}

/// Byte length of leading `(?x)` free-spacing trivia when `flags.comments` is active.
pub(super) fn skip_trivia(rest: &str, flags: Flags) -> usize {
    if flags.comments {
        free_spacing_prefix(rest)
    } else {
        0
    }
}

/// Advances from a range's start member to an unquoted `-`: if inside
/// `\Q…\E`, requires an immediate `\E` to exit the quote (a `-` still
/// inside `\Q…\E` is a literal member, never a range operator); then
/// skips any `(?x)` trivia and empty `\Q\E` spans.
fn skip_to_dash(rest: &str, in_quote: bool, flags: Flags) -> Option<usize> {
    let mut pos = 0;
    if in_quote {
        if !rest.starts_with(r"\E") {
            return None;
        }
        pos += r"\E".len();
    }
    loop {
        let trivia = skip_trivia(&rest[pos..], flags);
        if trivia > 0 {
            pos += trivia;
            continue;
        }
        if rest[pos..].starts_with(r"\Q\E") {
            pos += r"\Q\E".len();
            continue;
        }
        return Some(pos);
    }
}

/// Advances from right after `-` to the range's end member, skipping
/// `(?x)` trivia and empty `\Q\E` spans and entering a non-empty `\Q`
/// if one starts the end member. Returns `(bytes_skipped, end_in_quote)`.
fn skip_to_range_end(rest: &str, flags: Flags) -> (usize, bool) {
    let mut pos = 0;
    loop {
        let trivia = skip_trivia(&rest[pos..], flags);
        if trivia > 0 {
            pos += trivia;
            continue;
        }
        if rest[pos..].starts_with(r"\Q\E") {
            pos += r"\Q\E".len();
            continue;
        }
        if rest[pos..].starts_with(r"\Q") {
            pos += r"\Q".len();
            return (pos, true);
        }
        return (pos, false);
    }
}

/// If `rest` continues a character-class range (`- <member>`, crossing
/// `(?x)` free-spacing trivia and `\Q…\E` quote delimiters around `-`),
/// returns `(end_char, total_bytes_consumed, end_in_quote)`. In a
/// range-end position outside a quote Java reads `\v` as the single
/// character VT (`\x0B`).
fn range_tail(
    rest: &str,
    in_quote: bool,
    flags: Flags,
) -> Result<Option<(char, usize, bool)>, JavaRefusal> {
    let Some(gap1) = skip_to_dash(rest, in_quote, flags) else {
        return Ok(None);
    };
    let Some(after_dash) = rest[gap1..].strip_prefix('-') else {
        return Ok(None);
    };
    let (gap2, end_in_quote) = skip_to_range_end(after_dash, flags);
    let tail = &after_dash[gap2..];
    let (high, high_len) = match read_member(tail, end_in_quote)? {
        Some(end) => end,
        None if !end_in_quote && tail.starts_with(r"\v") => (RANGE_SLOT_VT, r"\v".len()),
        None => return Ok(None),
    };
    Ok(Some((high, gap1 + 1 + gap2 + high_len, end_in_quote)))
}

/// Whether the text after a class member makes it a range's start
/// (`- <member>`, crossing `(?x)` free-spacing trivia and `\Q…\E`
/// delimiters).
pub(super) fn starts_range(rest: &str, flags: Flags) -> Result<bool, JavaRefusal> {
    Ok(range_tail(rest, false, flags)?.is_some())
}

/// A range's members with their ASCII folds, `None` for a range that
/// covers no ASCII letter. A reversed range keeps its order so the
/// engine rejects it, as Java does.
fn fold_range(low: char, high: char) -> Option<String> {
    let mut folded = Vec::new();
    for (first, last) in [('a', 'z'), ('A', 'Z')] {
        let from = low.max(first);
        let to = high.min(last);
        if from <= to {
            let other_from = ascii_other_case(from).expect("clamped within an ASCII letter range");
            let other_to = ascii_other_case(to).expect("clamped within an ASCII letter range");
            folded.push((other_from, other_to));
        }
    }
    if folded.is_empty() && low <= high {
        return None;
    }
    let mut spelled = String::new();
    push_hex(&mut spelled, low);
    spelled.push('-');
    push_hex(&mut spelled, high);
    for (from, to) in folded {
        push_hex(&mut spelled, from);
        spelled.push('-');
        push_hex(&mut spelled, to);
    }
    Some(spelled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kla::{Disabled, Explore, Fair, Machine, Property};

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct ClassModel {
        max_depth: usize,
        remaining_steps: u8,
        stack: ClassStack,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum ClassEvent {
        OpenPlain,
        OpenNegated,
        Close,
        EnterQuote,
        LeaveQuote,
        Trivia,
        Member,
        Dash,
        Reset,
    }

    impl ClassModel {
        fn new(max_depth: usize, steps: u8) -> Self {
            Self {
                max_depth,
                remaining_steps: steps,
                stack: ClassStack::default(),
            }
        }

        fn depth(&self) -> usize {
            match &self.stack.ctx {
                ClassContext::Outside => 0,
                ClassContext::Inside { outer, .. } => 1 + outer.len(),
            }
        }
    }

    impl Machine for ClassModel {
        type Event = ClassEvent;
        type Output = ();

        fn step(
            &mut self,
            event: Self::Event,
            _out: &mut Vec<Self::Output>,
        ) -> Result<(), Disabled> {
            self.remaining_steps = self.remaining_steps.saturating_sub(1);
            match event {
                ClassEvent::OpenPlain => self.stack.open(false),
                ClassEvent::OpenNegated => self.stack.open(true),
                ClassEvent::Close => self.stack.close(),
                ClassEvent::EnterQuote => self.stack.enter_quote(),
                ClassEvent::LeaveQuote => self.stack.leave_quote(),
                ClassEvent::Trivia => self.stack.note_trivia(),
                ClassEvent::Member => self.stack.note_member(),
                ClassEvent::Dash => self.stack.note_dash(),
                ClassEvent::Reset => self.stack.reset(),
            }
            Ok(())
        }

        fn invariant(&self) -> Result<(), &'static str> {
            if self.depth() > self.max_depth {
                return Err("InsideLevelsOutOfBounds");
            }
            Ok(())
        }
    }

    impl Explore for ClassModel {
        fn events(&self, out: &mut Vec<Self::Event>) {
            if self.remaining_steps == 0 {
                if self.stack.in_quote() {
                    out.push(ClassEvent::LeaveQuote);
                } else if self.depth() > 0 {
                    out.push(ClassEvent::Close);
                }
                return;
            }
            match &self.stack.ctx {
                ClassContext::Outside => {
                    out.push(ClassEvent::OpenPlain);
                    out.push(ClassEvent::OpenNegated);
                }
                ClassContext::Inside { in_quote: true, .. } => {
                    out.push(ClassEvent::LeaveQuote);
                    out.push(ClassEvent::Member);
                }
                ClassContext::Inside {
                    in_quote: false, ..
                } => {
                    out.push(ClassEvent::Close);
                    out.push(ClassEvent::EnterQuote);
                    out.push(ClassEvent::Trivia);
                    out.push(ClassEvent::Member);
                    out.push(ClassEvent::Dash);
                    out.push(ClassEvent::Reset);
                    if self.depth() < self.max_depth {
                        out.push(ClassEvent::OpenPlain);
                        out.push(ClassEvent::OpenNegated);
                    }
                }
            }
        }

        fn quiet(&self) -> Result<(), &'static str> {
            if self.remaining_steps == 0 && matches!(self.stack.ctx, ClassContext::Outside) {
                Ok(())
            } else {
                Err("UnexpectedDeadlock")
            }
        }
    }

    impl Fair for ClassModel {
        type Class = ClassEvent;

        fn fairness(&self, event: &Self::Event) -> Option<Self::Class> {
            Some(*event)
        }

        fn strong(_class: &Self::Class) -> bool {
            false
        }
    }

    #[test]
    fn kla_class_context_safety_reachability_and_liveness() {
        let props = [Property::eventually(
            "EventuallyReturnsOutside",
            |m: &ClassModel| m.remaining_steps == 0 && matches!(m.stack.ctx, ClassContext::Outside),
        )];

        let init = ClassModel::new(2, 4);
        let stats = kla::checker(init.clone()).exact().check().unwrap();
        assert!(stats.distinct > 20);
        kla::checker(init.clone()).exact().live(&props).unwrap();

        assert!(
            kla::checker(init.clone())
                .exact()
                .find(|m, _| matches!(
                    &m.stack.ctx,
                    ClassContext::Inside {
                        outer,
                        in_quote: true,
                        ..
                    } if outer.len() == 1
                ))
                .unwrap()
                .is_some(),
            "must reach nested Inside with in_quote"
        );
        assert!(
            kla::checker(init)
                .exact()
                .find(|m, _| m.stack.ends_range())
                .unwrap()
                .is_some(),
            "must reach PendingRange"
        );
    }

    #[test]
    fn quote_and_close_while_outside_are_no_ops() {
        let mut stack = ClassStack::default();
        stack.enter_quote();
        assert!(!stack.in_quote());
        assert_eq!(stack.context(), SpanContext::TopLevel);
        stack.close();
        assert_eq!(stack.context(), SpanContext::TopLevel);
    }
}
