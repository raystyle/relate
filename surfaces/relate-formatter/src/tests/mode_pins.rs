//! Cross-mode rendering pins: every row-rendering [`Mode`] in [`Mode::ALL`]
//! checked together so new modes cannot drift from a value-rendering contract.

use super::*;

#[test]
fn non_finite_floats_render_as_infinity_across_all_modes() {
    // ADR-0858: every row-rendering mode spells ±Infinity and NaN uniformly
    // (`Infinity`, `-Infinity`, `NaN`) — never `Inf` / `-Inf`.
    let cols = vec!["pos".to_string(), "neg".to_string(), "nan".to_string()];
    let rows = vec![vec![
        CypherValue::Float(f64::INFINITY),
        CypherValue::Float(f64::NEG_INFINITY),
        CypherValue::Float(f64::NAN),
    ]];

    for row in Mode::ALL {
        let expected = match row.mode {
            Mode::Table => concat!(
                "+----------+-----------+-----+\n",
                "| pos      | neg       | nan |\n",
                "+----------+-----------+-----+\n",
                "| Infinity | -Infinity | NaN |\n",
                "+----------+-----------+-----+\n",
            ),
            Mode::Markdown => concat!(
                "| pos      | neg       | nan |\n",
                "|----------|-----------|-----|\n",
                "| Infinity | -Infinity | NaN |\n",
            ),
            // CSV's formula-injection guard prefixes leading `-` with `'`.
            Mode::Csv => "pos,neg,nan\nInfinity,'-Infinity,NaN\n",
            Mode::Json => concat!(
                "[\n",
                "  {\n",
                "    \"pos\": \"Infinity\",\n",
                "    \"neg\": \"-Infinity\",\n",
                "    \"nan\": \"NaN\"\n",
                "  }\n",
                "]\n",
            ),
            Mode::Jsonl => "{\"pos\":\"Infinity\",\"neg\":\"-Infinity\",\"nan\":\"NaN\"}\n",
            // The envelope also closes with the result's facts, so its
            // expectation is the shared builder's, asserted here.
            Mode::Envelope => {
                assert_eq!(
                    render(Mode::Envelope, &cols, &rows),
                    envelope_of_a_read(concat!(
                        "{\"columns\":[\"pos\",\"neg\",\"nan\"],",
                        "\"columnTypes\":[\"FLOAT\",\"FLOAT\",\"FLOAT\"],",
                        "\"rows\":[{\"pos\":\"Infinity\",\"neg\":\"-Infinity\",\"nan\":\"NaN\"}],",
                        "\"truncated\":false,\"notifications\":[]"
                    )),
                    "mode `envelope`"
                );
                continue;
            }
            Mode::Toon => "rows[1]{pos,neg,\"nan\"}:\n  \"Infinity\",\"-Infinity\",\"NaN\"\n",
            Mode::Cypher => "CREATE ({pos: Infinity, neg: -Infinity, `nan`: NaN})\n",
            // Speedscope renders a PROFILE plan tree, not row data.
            Mode::Speedscope => continue,
        };

        let rendered = render(row.mode.clone(), &cols, &rows);
        assert_eq!(rendered, expected, "mode `{}`", row.name);
    }
}
