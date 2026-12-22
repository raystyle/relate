//! The located-error surface: attaching a span to an [`Error`] and resolving
//! it to a `(line, column, offset)` position against the statement text
//! (ADR-0800, ADR-0824).

use super::Error;

impl Error {
    /// Attaches `span` to this error (ADR-0800). An already-located error
    /// keeps its original, innermost span: the first position raised wins.
    ///
    /// ```
    /// use relate_core::Error;
    /// use relate_model::Span;
    ///
    /// let e = Error::semantic("bad").at(Span::new(7, 8));
    /// assert_eq!(e.to_string(), Error::semantic("bad").to_string());
    /// assert_eq!(e.span(), Some(Span::new(7, 8)));
    /// assert_eq!(e.unlocated(), &Error::semantic("bad"));
    /// ```
    pub fn at(self, span: relate_model::Span) -> Self {
        match self {
            located @ Error::Located { .. } => located,
            error => Error::Located {
                error: Box::new(error),
                span,
                position: None,
            },
        }
    }

    /// Attaches `span` to this error when present, leaving it unlocated on
    /// `None` (ADR-0800).
    ///
    /// ```
    /// use relate_core::Error;
    /// use relate_model::Span;
    ///
    /// let span = Span::new(7, 8);
    /// assert_eq!(Error::semantic("bad").at_option(Some(span)).span(), Some(span));
    /// assert_eq!(Error::semantic("bad").at_option(None).span(), None);
    /// ```
    pub fn at_option(self, span: Option<relate_model::Span>) -> Self {
        match span {
            Some(span) => self.at(span),
            None => self,
        }
    }

    /// The span this error was raised at, if any: the innermost one, the
    /// same level [`Error::unlocated`] stops at, so the two accessors always
    /// describe the same error. [`Error::at`] never nests, so a built
    /// `Located` holds one span.
    pub fn span(&self) -> Option<relate_model::Span> {
        match self {
            // `at` never nests, so this is the innermost span.
            Error::Located { span, .. } => Some(*span),
            _ => None,
        }
    }

    /// This error without its span: the inner error of a [`Error::Located`],
    /// else the error itself. Classification reads this.
    pub fn unlocated(&self) -> &Error {
        match self {
            Error::Located { error, .. } => error.unlocated(),
            other => other,
        }
    }

    /// The resolved position of a located error (ADR-0824), once
    /// [`Error::resolve_position`] has run and the span fit the statement.
    pub fn position(&self) -> Option<&relate_model::Position> {
        match self {
            Error::Located { position, .. } => position.as_ref(),
            _ => None,
        }
    }

    /// Fills the position of a located error from the `statement` it was
    /// raised in (ADR-0824). Idempotent; a no-op on an unlocated error; leaves
    /// `None` when the span does not fit the text, never a fabricated
    /// position.
    ///
    /// ```
    /// use relate_core::{Error, Span};
    ///
    /// let e = Error::semantic("bad").at(Span::new(7, 8)).resolve_position("RETURN 1");
    /// let p = e.position().unwrap();
    /// assert_eq!((p.line, p.column, p.offset), (1, 8, 7));
    /// ```
    pub fn resolve_position(mut self, statement: &str) -> Self {
        self.resolve_position_in_place(statement);
        self
    }

    /// [`Self::resolve_position`] on a borrowed error, for a caller that
    /// reaches the error through a `&mut` (a staged outcome's error slot).
    ///
    /// Idempotent: an error whose position is already resolved is left as
    /// it is, an unlocated error is untouched, and a span that does not
    /// fit `statement` leaves the position `None`.
    pub fn resolve_position_in_place(&mut self, statement: &str) {
        if let Error::Located {
            span,
            position: position @ None,
            ..
        } = self
        {
            *position = span.position(statement);
        }
    }
}
