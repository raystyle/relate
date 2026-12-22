//! The result-header naming policy: the authored-column restore for
//! auto-parameterized results — the one unit that re-spells columns the
//! compiled plan named as auto-extraction placeholders, substituting each
//! placeholder with its authored spelling (ADR-0718). The spelling pairs
//! ride the normalization's own channels, so the naming path runs no
//! parse; the trigger conjuncts and the substitution's own safety rules
//! live with the one substitution, `relate_parser::substitute_auto_parameters`.

use relate_planner::LogicalPlan;

use crate::plan_cache::Extracted;

/// Result columns of an auto-parameterized plan name the placeholder
/// (`$__AUTO_INT_0__`). The authored spelling is the substitution's
/// answer (ADR-0718): each placeholder in the column text becomes the
/// source text the normalization extracted it from (`RETURN 1` stays
/// `1`).
///
/// The restore runs only when auto-parameters were extracted
/// (`!extracted.is_empty()`) and the plan actually references an
/// auto-parameter (`plan_references_auto_parameter`), preventing
/// substitution on a user-authored column name that merely looks like a
/// placeholder. Columns that do not carry a placeholder keep their
/// spelling.
pub(super) fn restore_authored_column_names(
    logical: &LogicalPlan,
    columns: &mut [String],
    extracted: &[Extracted],
) {
    let Some(names) = authored_names(logical, columns.iter().map(String::as_str), extracted) else {
        return;
    };
    for (column, authored) in columns.iter_mut().zip(names) {
        if let Some(authored) = authored {
            *column = authored;
        }
    }
}

/// The authored spellings a streamed statement announces in place of the
/// plan's placeholder names (ADR-0663, ADR-0682): the restore above
/// applied to the planned output names, one entry per planned column
/// (`Some` where the spelling changed). `None` when no column is
/// renamed — the streamed `Columns` event and the result header then
/// spell the same names.
pub(super) fn authored_renames(
    logical: &LogicalPlan,
    extracted: &[Extracted],
) -> Option<Vec<Option<String>>> {
    let planned = relate_planner::plan_output_names_expect(logical);
    authored_names(logical, planned.iter().map(String::as_str), extracted)
        .filter(|renames| renames.iter().any(Option::is_some))
}

/// The one authored-names policy both naming paths call: per name,
/// `Some(authored)` where substituting the extracted literals' spellings
/// changes it, `None` where it stays. The whole answer is `None` when the
/// restore does not apply — no literal was extracted or the plan
/// references no auto-parameter — so a user-authored column that merely
/// looks like a placeholder is never rewritten.
fn authored_names<'a>(
    logical: &LogicalPlan,
    names: impl Iterator<Item = &'a str>,
    extracted: &[Extracted],
) -> Option<Vec<Option<String>>> {
    if extracted.is_empty() || !relate_planner::plan_references_auto_parameter(logical) {
        return None;
    }
    Some(
        names
            .map(|name| {
                relate_parser::column_carries_auto_parameter(name)
                    .then(|| {
                        relate_parser::substitute_auto_parameters(
                            name,
                            extracted.iter().map(|literal| &literal.spelling),
                        )
                    })
                    .filter(|authored| authored != name)
            })
            .collect(),
    )
}
