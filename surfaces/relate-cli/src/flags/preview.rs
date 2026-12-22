//! `--preview` flag accumulator shared by the CLI query session and `serve` (ADR-0719, ADR-0931).

use crate::help::HelpScope;

use super::{take_value, FlagMatch};

#[derive(Default)]
pub(crate) struct PreviewFlag {
    raw: Vec<String>,
}

impl PreviewFlag {
    pub(crate) fn push(&mut self, value: &str) {
        self.raw.push(value.to_string());
    }

    pub(super) fn apply(
        &mut self,
        arg: &str,
        args: &[String],
        i: &mut usize,
        scope: HelpScope,
    ) -> FlagMatch {
        if arg != "--preview" {
            return FlagMatch::Unknown;
        }
        let value = take_value(args, i, arg, scope, crate::parse_error::PREVIEW_HINT);
        self.push(value);
        FlagMatch::Applied
    }

    pub(crate) fn finish(self) -> relate::ParsedPreview {
        relate::PreviewFeatures::parse_named_all("--preview", self.raw.iter().map(String::as_str))
    }
}
