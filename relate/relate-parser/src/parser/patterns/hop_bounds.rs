//! The hop bounds of the legacy `*min..max` variable-length form, including
//! the parameter spelling of a bound (`*1..$n`, `*$n`, `*$a..$b`) that the
//! `varlen-param-bounds` preview admits (ADR-0869).

use super::*;
use crate::parser::hop_args::HopArg;

impl<'a> Parser<'a> {
    /// Parses the legacy bracket-syntax variable-length hop bounds
    /// (`*min..max`, including a bare `*`) of a relationship pattern; the
    /// current token must be `Star`. Returns `(min, max)` -- an absent
    /// upper bound is `None`, a bare `*` is `(1, None)`, and a single
    /// number `*n` is the exact hop count `(n, Some(n))`. The third element
    /// is the source span of the lower bound's token, when one is written.
    /// Each bound is an integer literal or, under the `varlen-param-bounds`
    /// opt-in, a parameter. Sets `quantifiers.legacy_bracket` for the clause-level
    /// quantifier-mixing check.
    pub(super) fn parse_legacy_hop_bounds(
        &mut self,
    ) -> ParseResult<(u32, Option<u32>, Option<relate_model::Span>)> {
        debug_assert_eq!(self.peek_type(), TokenType::Star);
        self.side_effects.clause_local.quantifiers.legacy_bracket = true;
        self.next_token();
        let (lower, lower_span) = self.parse_hop_bound("relationship hop lower bound")?;
        if self.peek_type() != TokenType::DotDot {
            // `*` (unbounded) or `*n` (exact hop count).
            let (min, max) = lower.map_or((1, None), |n| (n, Some(n)));
            return Ok((min, max, lower_span));
        }
        self.next_token();
        let (upper, _) = self.parse_hop_bound("relationship hop upper bound")?;
        Ok((lower.unwrap_or(1), upper, lower_span))
    }

    /// One optional bound at the current token: an integer literal, or a
    /// parameter resolved to its integer while parsing, with the token's span.
    fn parse_hop_bound(
        &mut self,
        what: &str,
    ) -> ParseResult<(Option<u32>, Option<relate_model::Span>)> {
        match self.peek_type() {
            TokenType::Integer => {
                let tok = self.next_token();
                let span = self.token_span(&tok);
                Ok((Some(self.parse_u32_bound(&tok, what)?), span))
            }
            // Gate off, the parameter is left where it is: the element's
            // property-map reading of it and its floor refusal are unchanged.
            TokenType::Parameter if self.options.varlen_param_bounds => {
                let tok = self.next_token();
                let span = self.token_span(&tok);
                Ok((Some(self.resolve_hop_parameter(&tok, what)?), span))
            }
            _ => Ok((None, None)),
        }
    }

    /// Resolve a parameter bound from the statement's bound parameters, with
    /// the class the same value gets as a `LIMIT` operand: unbound is
    /// `ParameterMissing`, a non-integer (NULL included) `InvalidArgumentType`,
    /// a negative `NegativeIntegerArgument`, one past the literal range
    /// `IntegerOverflow`.
    fn resolve_hop_parameter(&mut self, tok: &Token<'a>, what: &str) -> ParseResult<u32> {
        let name = tok.literal.as_ref();
        let Some(arg) = self.hop_params.lookup(name) else {
            return Err(self
                .error_at_token(
                    tok,
                    format!(
                        "{what}: parameter ${name} cannot be resolved without bound parameters"
                    ),
                )
                .with_detail("ParameterMissing"));
        };
        let value = match arg {
            HopArg::Int(value) => value,
            HopArg::Unbound => {
                return Err(self
                    .error_at_token(
                        tok,
                        format!("{what}: expected a value for parameter ${name}"),
                    )
                    .with_detail("ParameterMissing"))
            }
            HopArg::Null => {
                return Err(self
                    .error_at_token(
                        tok,
                        format!("{what}: parameter ${name} is NULL, expected an integer"),
                    )
                    .with_detail("InvalidArgumentType"))
            }
            HopArg::NotInteger(ty) => {
                return Err(self
                    .error_at_token(
                        tok,
                        format!("{what}: parameter ${name} is a {ty}, expected an integer"),
                    )
                    .with_detail("InvalidArgumentType"))
            }
        };
        if value < 0 {
            return Err(self
                .error_at_token(
                    tok,
                    format!("{what}: parameter ${name} is negative ({value})"),
                )
                .with_detail("NegativeIntegerArgument"));
        }
        let bound = u32::try_from(value).map_err(|_| {
            self.error_at_token(
                tok,
                format!(
                    "{what} out of range: parameter ${name} ({value}) exceeds the maximum of {}",
                    u32::MAX
                ),
            )
            .with_detail("IntegerOverflow")
        })?;
        self.hop_params.record(name.to_owned(), bound);
        Ok(bound)
    }
}
