//! Hybrid search: the `COMBINE` source specification behind the
//! ADR-0371 `hybrid-search` preview gate (reopened per ADR-0756: the
//! opt-in name resolves through every preview carrier — typed open
//! option, preview env var, `--preview`, `relate.yaml`). Fixtures opt
//! in per connection through the typed open option so this suite shares
//! the merged binary safely; the name-resolved opt-in and closed-gate
//! contracts are pinned below. The film corpus (synopses,
//! embeddings, motif embeddings) and every query below are authored
//! locally for this suite; the WRRF-fused expectations were recomputed
//! by running these fixtures through this engine and are pinned to its
//! deterministic rank orders.

use crate::common;

use common::fixtures::connection;
use common::rows::{assert_preview_closed_on, column_strings, first_column_strings as titles};
use common::store::preview_rows;
use relate::{OpenOptions, PreviewFeature, PreviewFeatures, Value};

/// Canonical weighted vector + fulltext `COMBINE` statement shared by the
/// WRRF fusion test and the closed/open preview-gate checks.
const WEIGHTED_COMBINE_QUERY: &str = "MATCH (node) \
     SEARCH node IN ( \
       COMBINE ( \
         VECTOR INDEX filmSynopsisEmbeddings \
           FOR [0.85, 0.50, 0.15] LIMIT 10 WEIGHT 0.7, \
         FULLTEXT INDEX filmSynopsisFulltext \
           FOR 'lunar freighter relay beacon' LIMIT 10 WEIGHT 0.3 \
       ) USING WRRF WITH CONSTANT 60 LIMIT 5 \
     ) SCORE AS score \
     RETURN node.title AS title ORDER BY score DESC";

/// Extracts a FLOAT cell from a result row.
fn float(value: &Value) -> f64 {
    let Value::Float(score) = value else {
        panic!("expected a FLOAT score, got {value:?}");
    };
    *score
}

/// Seeds the film corpus (eight films + fulltext and vector indexes) onto
/// an already-opened connection.
fn seed_films(c: &mut relate::Connection) {
    c.query(
        "CREATE FULLTEXT INDEX filmSynopsisFulltext IF NOT EXISTS \
         FOR (film:Film) ON EACH [film.synopsis]",
    )
    .unwrap();
    c.query(
        "CREATE VECTOR INDEX filmSynopsisEmbeddings IF NOT EXISTS \
         FOR (film:Film) ON film.embedding \
         OPTIONS {indexConfig: {`vector.dimensions`: 3, \
         `vector.similarity_function`: 'cosine'}}",
    )
    .unwrap();
    c.query(
        "CREATE (f1:Film {id: 'film-signal-to-titan', title: 'Signal to Titan', \
           synopsis: 'A lunar freighter relay officer strands alone on a beacon \
                      station after a solar storm, routing her distress signal \
                      through the beacon network of the outer moons.', \
           embedding: [0.88, 0.46, 0.20]}), \
         (f2:Film {id: 'film-long-dark-of-europa', title: 'The Long Dark of Europa', \
           synopsis: 'An ice crew on Europa loses the lunar freighter relay in a \
                      quake and crosses the dark side to relight their beacon.', \
           embedding: [0.80, 0.55, 0.25]}), \
         (f3:Film {id: 'film-debris-halo', title: 'Debris Halo', \
           synopsis: 'A salvage team clears a wreckage halo after two docks \
                      collide, quarrelling over the last log of the lost hauler.', \
           embedding: [0.83, 0.45, 0.31]}), \
         (f4:Film {id: 'film-freighter-of-the-quiet-sea', \
           title: 'Freighter of the Quiet Sea', \
           synopsis: 'A cargo pilot hauling ore between the orbital docks \
                      remembers her first lunar run, when a dead beacon nearly \
                      scattered the convoy across the quiet sea of craters.', \
           embedding: [0.76, 0.58, 0.28]}), \
         (f5:Film {id: 'film-cartographers-daughter', \
           title: \"The Cartographer's Daughter\", \
           synopsis: 'A mapmaker\u{2019}s daughter inherits a half-finished atlas \
                      of the outer moons and finishes his survey among the \
                      shepherd satellites.', \
           embedding: [0.60, 0.70, 0.35]}), \
         (f6:Film {id: 'film-nine-docks-of-mars', title: 'Nine Docks of Mars', \
           synopsis: 'A dock master juggles nine rival crews, a stowaway cat, \
                      and a lunar quarantine that closes her busiest pier.', \
           embedding: [0.55, 0.72, 0.40]}), \
         (f7:Film {id: 'film-ballad-of-the-ice-miners', \
           title: 'Ballad of the Ice Miners', \
           synopsis: 'Ice miners on the south pole sing of the year the bore \
                      collapsed and the whole town dug out one family at a time.', \
           embedding: [0.40, 0.75, 0.50]}), \
         (f8:Film {id: 'film-harvest-of-the-belt', title: 'Harvest of the Belt', \
           synopsis: 'A widow captains her late husband\u{2019}s ore harvester \
                      through the belt\u{2019}s spring swarm, bargaining for a \
                      berth at the far station.', \
           embedding: [0.20, 0.80, 0.55]})",
    )
    .unwrap();
}

/// The corpus: eight films with a synopsis and a 3-dimensional stand-in
/// embedding, plus the vector and fulltext indexes over them, opened with
/// the `hybrid-search` preview enabled.
fn film_store() -> relate::Connection {
    let mut c = common::fixtures::gated_connection(&[PreviewFeature::HybridSearch]);
    seed_films(&mut c);
    c
}

/// The weighted vector + fulltext hybrid over the corpus, weights
/// 0.7/0.3, constant 60, fused LIMIT 5. The expected fused order was
/// read off this engine's rows for these fixtures.
#[test]
fn combine_fuses_vector_and_fulltext_with_wrrf() {
    let mut c = film_store();
    let result = c.query(WEIGHTED_COMBINE_QUERY).unwrap();
    assert_eq!(
        titles(&result),
        vec![
            "Signal to Titan",
            "The Long Dark of Europa",
            "Freighter of the Quiet Sea",
            "Nine Docks of Mars",
            "Debris Halo",
        ]
    );
}

/// Omitted WEIGHTs default to 1 and an omitted WITH CONSTANT defaults to
/// 60 (unweighted RRF), with no fused LIMIT. The fused order was read
/// off this engine's rows for these fixtures.
#[test]
fn combine_defaults_weight_one_and_constant_sixty() {
    let mut c = film_store();
    let result = c
        .query(
            "MATCH (node) \
             SEARCH node IN ( \
               COMBINE ( \
                 VECTOR INDEX filmSynopsisEmbeddings \
                   FOR [0.85, 0.50, 0.15] LIMIT 10, \
                 FULLTEXT INDEX filmSynopsisFulltext \
                   FOR 'lunar freighter relay beacon' LIMIT 10 \
               ) USING WRRF \
             ) SCORE AS score \
             RETURN node.title AS title ORDER BY score DESC LIMIT 5",
        )
        .unwrap();
    assert_eq!(
        titles(&result),
        vec![
            "Signal to Titan",
            "The Long Dark of Europa",
            "Freighter of the Quiet Sea",
            "Nine Docks of Mars",
            "Debris Halo",
        ]
    );
}

/// The fused `SCORE AS` column is FLOAT NOT NULL: two sources both
/// ranking an entity first contribute exactly
/// `0.7/(60+1) + 0.3/(60+1) = 1/61`.
#[test]
fn combine_score_is_the_wrrf_sum() {
    let mut c = film_store();
    let result = c
        .query(
            "MATCH (node) \
             SEARCH node IN ( \
               COMBINE ( \
                 VECTOR INDEX filmSynopsisEmbeddings \
                   FOR [0.85, 0.50, 0.15] LIMIT 10 WEIGHT 0.7, \
                 FULLTEXT INDEX filmSynopsisFulltext \
                   FOR 'lunar freighter relay beacon' LIMIT 10 WEIGHT 0.3 \
               ) USING WRRF WITH CONSTANT 60 \
             ) SCORE AS score \
             RETURN score ORDER BY score DESC LIMIT 1",
        )
        .unwrap();
    let top = float(&result.rows[0][0]);
    assert!((top - 1.0 / 61.0).abs() < 1e-12, "top score {top}");
}

/// A source an entity is missing from contributes nothing from that
/// source: Debris Halo is the vector search's rank 3 (0-based 2) but
/// matches no fulltext term, so its fused score is exactly the vector
/// contribution `1/(60+2+1)`.
#[test]
fn combine_missing_source_contributes_zero() {
    let mut c = film_store();
    let result = c
        .query(
            "MATCH (node) \
             SEARCH node IN ( \
               COMBINE ( \
                 VECTOR INDEX filmSynopsisEmbeddings \
                   FOR [0.85, 0.50, 0.15] LIMIT 10, \
                 FULLTEXT INDEX filmSynopsisFulltext \
                   FOR 'lunar freighter relay beacon' LIMIT 10 \
               ) USING WRRF \
             ) SCORE AS score \
             RETURN node.title AS title, score",
        )
        .unwrap();
    let halo = result
        .rows
        .iter()
        .find(|row| matches!(&row[0], Value::String(t) if t.as_ref() == "Debris Halo"))
        .expect("Debris Halo rides the vector source alone");
    let score = float(&halo[1]);
    assert!((score - 1.0 / 63.0).abs() < 1e-12, "Halo score {score}");
}

/// A nested COMBINE source fuses its own sources first, then ranks into
/// the outer fusion under its own weight (here the motif-embedding
/// vector source fused with the fulltext source inside, the synopsis
/// embedding outside). The head of the fused order was read off this
/// engine's rows for these fixtures.
#[test]
fn combine_nests_a_combine_source() {
    let mut c = film_store();
    c.query(
        "CREATE VECTOR INDEX filmMotifEmbeddings IF NOT EXISTS \
         FOR (film:Film) ON film.motifEmbedding \
         OPTIONS {indexConfig: {`vector.dimensions`: 3, \
         `vector.similarity_function`: 'cosine'}}",
    )
    .unwrap();
    c.query(
        "MATCH (f:Film) WHERE f.id IN ['film-signal-to-titan', 'film-long-dark-of-europa', \
         'film-debris-halo', 'film-freighter-of-the-quiet-sea', 'film-cartographers-daughter', \
         'film-nine-docks-of-mars', 'film-ballad-of-the-ice-miners', 'film-harvest-of-the-belt'] \
         SET f.motifEmbedding = CASE f.id \
           WHEN 'film-signal-to-titan' THEN [0.10, 0.95, 0.05] \
           WHEN 'film-long-dark-of-europa' THEN [0.15, 0.80, 0.10] \
           WHEN 'film-debris-halo' THEN [0.85, 0.20, 0.10] \
           WHEN 'film-freighter-of-the-quiet-sea' THEN [0.30, 0.70, 0.15] \
           WHEN 'film-cartographers-daughter' THEN [0.05, 0.60, 0.30] \
           WHEN 'film-nine-docks-of-mars' THEN [0.20, 0.75, 0.05] \
           WHEN 'film-ballad-of-the-ice-miners' THEN [0.40, 0.60, 0.10] \
           WHEN 'film-harvest-of-the-belt' THEN [0.60, 0.35, 0.10] END",
    )
    .unwrap();
    let result = c
        .query(
            "MATCH (node) \
             SEARCH node IN ( \
               COMBINE ( \
                 VECTOR INDEX filmSynopsisEmbeddings \
                   FOR [0.55, 0.70, 0.40] LIMIT 10 WEIGHT 1.0, \
                 COMBINE ( \
                   VECTOR INDEX filmMotifEmbeddings \
                     FOR [0.35, 0.65, 0.05] LIMIT 10 WEIGHT 1.3, \
                   FULLTEXT INDEX filmSynopsisFulltext \
                     FOR 'lunar freighter relay beacon' LIMIT 10 WEIGHT 0.7 \
                 ) USING WRRF WEIGHT 0.7 \
               ) USING WRRF \
             ) SCORE AS score \
             RETURN node.title AS title ORDER BY score DESC LIMIT 5",
        )
        .unwrap();
    let got = titles(&result);
    assert_eq!(got.len(), 5, "{got:?}");
    assert_eq!(got[0], "Nine Docks of Mars", "{got:?}");
    assert_eq!(got[1], "Freighter of the Quiet Sea", "{got:?}");
}

fn assert_non_numeric_combine_input_is_rejected(weight: &str, constant: &str, clause: &str) {
    let mut c = film_store();
    let error = common::rows::err_text(c.query(&format!(
        "MATCH (node) \
             SEARCH node IN ( \
               COMBINE ( \
                 VECTOR INDEX filmSynopsisEmbeddings \
                   FOR [0.85, 0.50, 0.15] LIMIT 10 WEIGHT {weight}, \
                 FULLTEXT INDEX filmSynopsisFulltext \
                   FOR 'lunar freighter relay beacon' LIMIT 10 WEIGHT 0.3 \
               ) USING WRRF WITH CONSTANT {constant} \
             ) SCORE AS score \
             RETURN node, score"
    )));
    assert!(
        error.contains(&format!(
            "Expected the value to be of type INTEGER NOT NULL or FLOAT NOT NULL, \
             but was of type STRING NOT NULL ({clause})"
        )),
        "{error}"
    );
}

/// A WEIGHT that is not INTEGER NOT NULL or FLOAT NOT NULL fails with
/// the invalid-type error.
#[test]
fn combine_rejects_a_non_numeric_weight() {
    assert_non_numeric_combine_input_is_rejected("'not a number'", "60", "SEARCH WEIGHT");
}

/// A WITH CONSTANT that is not INTEGER NOT NULL or FLOAT NOT NULL fails
/// the same way.
#[test]
fn combine_rejects_a_non_numeric_constant() {
    assert_non_numeric_combine_input_is_rejected("0.7", "'not a number'", "SEARCH CONSTANT");
}

/// A WEIGHT expression may not reference the search clause's own binding
/// variable.
#[test]
fn combine_rejects_a_self_referencing_weight() {
    let mut c = film_store();
    let error = common::rows::err_text(c.query(
        "MATCH (node) \
             SEARCH node IN ( \
               COMBINE ( \
                 VECTOR INDEX filmSynopsisEmbeddings \
                   FOR [0.85, 0.50, 0.15] LIMIT 10 WEIGHT 0.3 * node.weight, \
                 FULLTEXT INDEX filmSynopsisFulltext \
                   FOR 'lunar freighter relay beacon' LIMIT 10 WEIGHT 0.3 \
               ) USING WRRF WITH CONSTANT 60 \
             ) SCORE AS score \
             RETURN node, score",
    ));
    assert!(
        error.contains(
            "SelfReferencingSearch: the WEIGHT or CONSTANT expression \
             may not depend on the search clause binding variable 'node'"
        ),
        "{error}"
    );
}

/// A single weighted source fails the parse with the missing-source
/// error.
#[test]
fn combine_requires_two_sources() {
    let mut c = film_store();
    let error = common::rows::err_text(c.query(
        "MATCH (node) \
             SEARCH node IN ( \
               COMBINE ( \
                 VECTOR INDEX filmSynopsisEmbeddings \
                   FOR [0.85, 0.50, 0.15] LIMIT 10 WEIGHT 0.3 \
               ) USING WRRF WITH CONSTANT 60 \
             ) SCORE AS score \
             RETURN node, score",
    ));
    assert!(
        error.contains("The COMBINE clause requires two or more sources provided"),
        "{error}"
    );
}

/// REL8-3176: a `COMBINE` search validates its row-invariant vector sources
/// even when the upstream driving table is empty, raising the same
/// dimension-mismatch type error as non-empty input while valid
/// dimensions return `c = 0`.
#[test]
fn combine_validates_vector_dimensions_on_empty_input() {
    let mut c = film_store();
    let query = |prefix: &str, vector: &str| {
        format!(
            "{prefix}MATCH (node) \
             SEARCH node IN ( \
               COMBINE ( \
                 FULLTEXT INDEX filmSynopsisFulltext \
                   FOR 'lunar freighter' LIMIT 5, \
                 VECTOR INDEX filmSynopsisEmbeddings \
                   FOR {vector} LIMIT 5 \
               ) USING WRRF \
             ) SCORE AS score \
             RETURN count(*) AS c"
        )
    };
    let control = common::rows::err_text(c.query(&query("", "[0.85, 0.50]")));
    assert!(
        control
            == "type error: Vector index 'filmSynopsisEmbeddings' has a configured \
                dimensionality of 3, but the provided vector has dimension 2.",
        "control must name the COMBINE vector source's index and both dimensions: {control}"
    );

    let empty_err =
        common::rows::err_text(c.query(&query("WITH 1 AS x WHERE false ", "[0.85, 0.50]")));
    assert_eq!(empty_err, control);

    let ok = c
        .query(&query("WITH 1 AS x WHERE false ", "[0.85, 0.50, 0.15]"))
        .unwrap();
    assert_eq!(ok.rows, vec![vec![Value::Int(0)]]);
}

/// Without the `hybrid-search` opt-in, a `COMBINE` statement fails closed
/// with the authored preview error (ADR-0371, ADR-0379), while single-source
/// `SEARCH` stays ungated on the same store.
#[test]
fn combine_fails_closed_without_the_opt_in() {
    let mut c = connection();
    seed_films(&mut c);
    assert_preview_closed_on(&mut c, PreviewFeature::HybridSearch, WEIGHTED_COMBINE_QUERY);
    let plain = column_strings(
        &mut c,
        "MATCH (node) \
         SEARCH node IN ( \
           FULLTEXT INDEX filmSynopsisFulltext \
             FOR 'lunar freighter relay beacon' LIMIT 5 \
         ) SCORE AS score \
         RETURN node.title AS title ORDER BY score DESC",
    );
    assert_eq!(
        plain,
        vec![
            "Signal to Titan",
            "The Long Dark of Europa",
            "Freighter of the Quiet Sea",
            "Nine Docks of Mars",
        ]
    );
}

/// The reopening's name-resolved half (ADR-0756): `hybrid-search` resolves
/// through the one `PreviewFeatures::parse` grammar every preview carrier
/// shares (ADR-0719), enabling `COMBINE` and surfacing
/// `relate.preview.hybrid-search` in `SHOW SETTINGS`.
#[test]
fn the_hybrid_search_opt_in_name_enables_combine() {
    let db = common::env_seam::open(
        ":memory:",
        OpenOptions {
            preview: PreviewFeatures::parse("hybrid-search").features(),
            ..Default::default()
        },
    );
    assert_eq!(preview_rows(&db), ["relate.preview.hybrid-search"]);

    let mut c = db.connect().unwrap();
    seed_films(&mut c);
    let result = c.query(WEIGHTED_COMBINE_QUERY).unwrap();
    assert_eq!(result.rows.len(), 5);
}

/// The workspace-capped, preview-enabled store the COMBINE charge tests
/// share: [`common::fixtures::workspace_capped`]'s limit beside the typed
/// `hybrid-search` opt-in, composed from the fixtures' one options helper.
fn capped_store(limit: u64) -> relate::Connection {
    common::fixtures::connection_with(OpenOptions {
        concurrent_logical_workspace_limit: Some(limit),
        ..common::fixtures::preview_options(&[PreviewFeature::HybridSearch])
    })
}

/// [`capped_store`] on the corpus the suite already seeds.
fn capped_film_store(limit: u64) -> relate::Connection {
    let mut c = capped_store(limit);
    seed_films(&mut c);
    c
}

/// REL8-3424 (ADR-0463): the fused map is retained state, so its charge
/// rides the workspace pool. A generous cap changes nothing: the capped
/// store answers row-for-row what the uncapped store answers — same ids,
/// same scores, same order (the fusion's deterministic rank order, ties
/// on entity id ascending).
#[test]
fn combine_results_are_identical_under_a_workspace_cap() {
    let query = "MATCH (node) \
         SEARCH node IN ( \
           COMBINE ( \
             VECTOR INDEX filmSynopsisEmbeddings \
               FOR [0.85, 0.50, 0.15] LIMIT 10 WEIGHT 0.7, \
             FULLTEXT INDEX filmSynopsisFulltext \
               FOR 'lunar freighter relay beacon' LIMIT 10 WEIGHT 0.3 \
           ) USING WRRF WITH CONSTANT 60 \
         ) SCORE AS score \
         RETURN node.title AS title, score ORDER BY score DESC";
    let uncapped = film_store().query(query).unwrap().rows;
    let capped = capped_film_store(64 << 20).query(query).unwrap().rows;
    assert_eq!(capped, uncapped);
    assert_eq!(capped.len(), 8, "no fused LIMIT keeps every fused result");
}

/// REL8-3424 (ADR-0463): a COMBINE without a fused LIMIT retains its whole
/// fused set, so a workspace pool too small for that set refuses the
/// statement with the typed `concurrent-logical-workspace-limit` error —
/// the same refusal the vector pool workers raise. Two fulltext sources
/// over one 50k-film corpus fuse a 50k-entry map whose charge (about
/// 1.1 MiB at the map's bucket ladder) a 1 MiB pool cannot hold; the
/// fulltext scans themselves charge the expression limit, not the
/// workspace pool, so the refusal names the fused map's charge. The corpus
/// is seeded into an unlimited store and reopened capped: the seeding
/// statements charge the same pool the test measures.
#[test]
fn combine_refuses_when_the_fused_map_exceeds_the_workspace_pool() {
    let (_dir, mut c) = many_films_store(1 << 20);
    // The typed decode of "the refusal is the workspace pool" — never the
    // rendered text.
    common::rows::refused_workspace_limit(&mut c, &many_films_combine("", ""));
}

/// The fusion of two fulltext sources over the 50k-film corpus, each source
/// followed by its `SCORE AS` text (empty for none).
fn many_films_combine(first: &str, second: &str) -> String {
    format!(
        "MATCH (node) \
         SEARCH node IN ( \
           COMBINE ( \
             FULLTEXT INDEX manySynopsisFulltext FOR 'lunar' LIMIT 50000{first}, \
             FULLTEXT INDEX manySynopsisFulltext FOR 'freighter' LIMIT 50000{second} \
           ) USING WRRF \
         ) SCORE AS score \
         RETURN count(*) AS c"
    )
}

/// The 50k-film corpus seeded into an unlimited store and reopened under a
/// `limit`-byte workspace pool, with its own fulltext index.
fn many_films_store(limit: u64) -> (tempfile::TempDir, relate::Connection) {
    const FILMS: i64 = 50_000;
    const BATCH: i64 = 5_000;
    let mut seeding = Vec::new();
    let mut start = 1;
    while start <= FILMS {
        seeding.push(format!(
            "UNWIND range({start}, {}) AS i \
             CREATE (:Film {{id: 'film-' + toString(i), \
                      synopsis: 'lunar freighter relay beacon ' + toString(i)}})",
            (start + BATCH - 1).min(FILMS)
        ));
        start += BATCH;
    }
    let statements: Vec<&str> = seeding.iter().map(String::as_str).collect();
    let (_dir, mut c) = common::fixtures::reopened_with(
        OpenOptions {
            concurrent_logical_workspace_limit: Some(limit),
            ..common::fixtures::preview_options(&[PreviewFeature::HybridSearch])
        },
        &statements,
    );
    // A dedicated store: `IF NOT EXISTS` dedupes on the (label, property)
    // target, so the big corpus's index cannot ride beside seed_films'.
    c.query(
        "CREATE FULLTEXT INDEX manySynopsisFulltext IF NOT EXISTS \
         FOR (film:Film) ON EACH [film.synopsis]",
    )
    .unwrap();
    (_dir, c)
}

/// ADR-0953 (ADR-0463): the `SCORE AS` evidence is retained state charged
/// to the same pool. The fused map of the 50k-film fusion fits a 2 MiB
/// pool (about 1.1 MiB at the map's ladder); the same statement with two
/// aliased sources adds two more id-keyed columns (about 2.2 MiB) and is
/// refused with the typed workspace-limit error, naming the evidence charge.
#[test]
fn combine_source_scores_are_charged_to_the_workspace_pool() {
    let (_dir, mut c) = many_films_store(2 << 20);
    let plain = c.query(&many_films_combine("", "")).unwrap();
    assert_eq!(plain.rows, vec![vec![Value::Int(50_000)]]);
    common::rows::refused_workspace_limit(
        &mut c,
        &many_films_combine(" SCORE AS a", " SCORE AS b"),
    );
}

const CONCEPT_VECTOR: &str = "VECTOR INDEX concept_embedding FOR [1.0, 0.0] LIMIT 3";
const CONCEPT_TEXT: &str = "FULLTEXT INDEX concept_text FOR 'relay' LIMIT 3";

fn concept_store() -> relate::Connection {
    let mut c = common::fixtures::gated_connection(&[PreviewFeature::HybridSearch]);
    for query in [
        "CREATE VECTOR INDEX concept_embedding FOR (c:Concept) ON c.embedding \
         OPTIONS {indexConfig: {`vector.dimensions`: 2, `vector.similarity_function`: 'cosine'}}",
        "CREATE FULLTEXT INDEX concept_text FOR (c:Concept) ON EACH [c.text]",
        "CREATE (:Concept {id:'A', text:'relay relay', embedding:[1.0, 0.0]}), \
         (:Concept {id:'B', text:'beacon', embedding:[0.0, 1.0]}), \
         (:Concept {id:'M', text:'relay'}), \
         (:Concept {id:'Z', text:'relay obsolete', embedding:[-1.0, 0.0]})",
    ] {
        c.query(query).unwrap();
    }
    c
}

/// The two-source COMBINE of the concept corpus with both sources aliased.
fn concept_combine_spec() -> String {
    format!("COMBINE ({CONCEPT_VECTOR} SCORE AS v, {CONCEPT_TEXT} SCORE AS t) USING WRRF")
}

#[test]
fn combine_source_scores_equal_standalone_and_leave_wrrf_unchanged() {
    use common::plan::{metrics, plan, served};

    let mut c = concept_store();
    let plain = c
        .query(&format!(
            "PROFILE MATCH (c:Concept) SEARCH c IN (COMBINE ({CONCEPT_VECTOR}, {CONCEPT_TEXT}) \
         USING WRRF) SCORE AS fused RETURN c.id, fused"
        ))
        .unwrap();
    assert_eq!(titles(&plain), ["A", "Z", "B", "M"]); // Includes the id-ascending tie.
    let query = format!(
        "PROFILE MATCH (c:Concept) SEARCH c IN (COMBINE ({CONCEPT_VECTOR} SCORE AS v, \
         {CONCEPT_TEXT} SCORE AS t) USING WRRF) SCORE AS fused RETURN c.id, fused, v, t"
    );
    let aliased = c.query(&query).unwrap();
    assert_eq!(
        aliased.rows.iter().map(|row| &row[..2]).collect::<Vec<_>>(),
        plain.rows.iter().map(Vec::as_slice).collect::<Vec<_>>()
    );
    let (plain_op, aliased_op) = (
        served(plan(&plain)).unwrap(),
        served(plan(&aliased)).unwrap(),
    );
    assert_eq!(plain_op.operator, aliased_op.operator);
    let (plain_metrics, aliased_metrics) =
        (metrics(plain_op).unwrap(), metrics(aliased_op).unwrap());
    assert_eq!(plain_metrics.db_hits, aliased_metrics.db_hits);

    for (column, source) in [(2, CONCEPT_VECTOR), (3, CONCEPT_TEXT)] {
        let standalone = c
            .query(&format!(
                "MATCH (c:Concept) SEARCH c IN ({source}) SCORE AS s RETURN c.id, s"
            ))
            .unwrap();
        for row in &aliased.rows {
            let expected = standalone
                .rows
                .iter()
                .find(|hit| hit[0] == row[0])
                .map_or(&Value::Null, |hit| &hit[1]);
            assert_eq!(&row[column], expected, "source {source}, row {row:?}");
        }
    }
    assert_eq!(float(&aliased.rows[1][2]), 0.0);
    assert_eq!(aliased.rows[3][2], Value::Null);
    let shortened = c
        .query(&query.replace("LIMIT 3 SCORE AS v", "LIMIT 2 SCORE AS v"))
        .unwrap();
    let z = shortened
        .rows
        .iter()
        .find(|row| row[0] == Value::String("Z".into()))
        .unwrap();
    assert_eq!(z[2], Value::Null);
    assert_eq!(z[3], aliased.rows[1][3]);
}

#[test]
fn combine_source_scores_obey_nested_limits_and_distinguish_the_same_index() {
    let mut c = concept_store();
    let query = format!(
        "MATCH (c:Concept) SEARCH c IN (COMBINE (COMBINE ( \
         {CONCEPT_VECTOR} SCORE AS v, {CONCEPT_TEXT} SCORE AS relayScore \
         ) USING WRRF LIMIT 1 SCORE AS child WEIGHT 2, \
         FULLTEXT INDEX concept_text FOR 'obsolete' LIMIT 3 SCORE AS obsoleteScore \
         ) USING WRRF) SCORE AS fused \
         RETURN c.id, v, relayScore, child, obsoleteScore, fused"
    );
    let result = c.query(&query).unwrap();
    assert_eq!(titles(&result), ["A", "Z"]);
    let a = &result.rows[0];
    let z = &result.rows[1];
    assert_eq!(float(&a[3]), 2.0 / 61.0);
    assert_eq!(a[4], Value::Null);
    assert_eq!(&z[1..4], &[Value::Null, Value::Null, Value::Null]);
    assert_eq!(float(&z[5]), 1.0 / 61.0);

    let widened = c
        .query(&query.replace("LIMIT 1 SCORE AS child", "LIMIT 2 SCORE AS child"))
        .unwrap();
    assert_eq!(titles(&widened), ["Z", "A"]);
    let z = &widened.rows[0];
    assert_eq!(float(&z[1]), 0.0);
    assert_eq!(float(&z[3]), 2.0 / 63.0);
    assert_eq!(float(&z[5]), 2.0 / 62.0 + 1.0 / 61.0);
    assert_eq!(z[4], result.rows[1][4]);
    assert_ne!(z[2], z[4]); // Different queries of concept_text, different scores.
}

#[test]
fn combine_source_scores_bind_in_where_optional_prebound_and_deferred_paths() {
    let mut c = concept_store();
    let spec = concept_combine_spec();
    let filtered = c
        .query(&format!(
            "MATCH (c:Concept) SEARCH c IN ({spec}) WHERE v = 0.0 WITH c, t RETURN c.id, t"
        ))
        .unwrap();
    assert_eq!(titles(&filtered), ["Z"]);
    assert!(float(&filtered.rows[0][1]) > 0.0);

    let optional = c
        .query(&format!(
            "OPTIONAL MATCH (c:Concept) SEARCH c IN ({spec} LIMIT 1) SCORE AS fused \
         WHERE v = 0.0 RETURN c, v, t, fused"
        ))
        .unwrap();
    assert_eq!(optional.rows, vec![vec![Value::Null; 4]]); // Post-filter; no backfill.

    let prebound = c
        .query(&format!(
            "MATCH (c:Concept {{id:'Z'}}) WITH c MATCH (c) SEARCH c IN ({spec}) RETURN c.id, v, t"
        ))
        .unwrap();
    assert_eq!(
        prebound.rows,
        filtered
            .rows
            .iter()
            .map(|row| { vec![row[0].clone(), Value::Float(0.0), row[1].clone()] })
            .collect::<Vec<_>>()
    );

    let per_row = spec
        .replace("[1.0, 0.0]", "seed.embedding")
        .replace("'relay'", "seed.text");
    let deferred = c
        .query(&format!(
            "MATCH (seed:Concept), (c:Concept) SEARCH c IN ({per_row}) \
         WHERE seed.id IN ['A', 'Z'] AND c.id = 'Z' RETURN seed.id, v ORDER BY seed.id"
        ))
        .unwrap();
    assert_eq!(titles(&deferred), ["A", "Z"]);
    assert_eq!(float(&deferred.rows[0][1]), 0.0);
    assert_eq!(float(&deferred.rows[1][1]), 1.0);
}

#[test]
fn combine_source_scores_require_distinct_output_names_and_the_preview() {
    use common::rows::assert_rejected;

    let mut c = concept_store();
    let spec = concept_combine_spec();
    let query = format!("MATCH (c:Concept) SEARCH c IN ({spec}) RETURN v, t");
    assert_preview_closed_on(&mut connection(), PreviewFeature::HybridSearch, &query);
    for invalid in [
        query.replace("SCORE AS t", "SCORE AS v"),
        query.replace(") RETURN", ") SCORE AS v RETURN"),
        query.replace("SCORE AS v", "SCORE AS c"),
        format!("WITH 1 AS v {query}"),
    ] {
        assert_rejected(&mut c, &invalid, "already defined");
    }
    assert_rejected(
        &mut c,
        &query.replace("FOR 'relay'", "FOR v"),
        "not defined",
    );
}

#[test]
fn combine_source_scores_export_from_scoped_call_and_cannot_rebind_imports() {
    use common::rows::assert_rejected;

    let mut c = concept_store();
    let spec = concept_combine_spec();
    let result = c
        .query(&format!(
            "MATCH (c:Concept {{id:'Z'}}) CALL (c) {{ MATCH (c) SEARCH c IN ({spec}) RETURN * }} \
         RETURN c.id, v, t"
        ))
        .unwrap();
    assert_eq!(titles(&result), ["Z"]);
    assert_eq!(float(&result.rows[0][1]), 0.0);
    assert!(float(&result.rows[0][2]) > 0.0);
    assert_rejected(
        &mut c,
        &format!(
        "WITH 1 AS v CALL (v) {{ MATCH (c:Concept) SEARCH c IN ({spec}) RETURN t }} RETURN v, t"
    ),
        "already defined",
    );
}

/// The sources of one differential case with `{a}`..`{d}` slots for the
/// optional `SCORE AS` aliases, and the aliases the slots take.
struct AliasCase {
    sources: &'static str,
    fused_tail: &'static str,
    aliases: &'static [&'static str],
}

const ALIAS_CASES: &[AliasCase] = &[
    // Weights, constant and a fused LIMIT.
    AliasCase {
        sources: "VECTOR INDEX filmSynopsisEmbeddings FOR [0.85, 0.50, 0.15] LIMIT 10{a} \
                  WEIGHT 0.7, \
                  FULLTEXT INDEX filmSynopsisFulltext \
                  FOR 'lunar freighter relay beacon' LIMIT 10{b} WEIGHT 0.3",
        fused_tail: "WITH CONSTANT 60 LIMIT 5",
        aliases: &["a", "b"],
    },
    // A SKIP on the fulltext source (a vector source takes none).
    AliasCase {
        sources: "VECTOR INDEX filmSynopsisEmbeddings FOR [0.85, 0.50, 0.15] LIMIT 3{a}, \
                  FULLTEXT INDEX filmSynopsisFulltext \
                  FOR 'lunar freighter relay beacon' SKIP 2 LIMIT 4{b}",
        fused_tail: "",
        aliases: &["a", "b"],
    },
    // A nested COMBINE whose own LIMIT cuts, beside a source over the same index.
    AliasCase {
        sources: "VECTOR INDEX filmSynopsisEmbeddings FOR [0.10, 0.20, 0.90] LIMIT 6{a}, \
                  COMBINE (FULLTEXT INDEX filmSynopsisFulltext FOR 'lunar' LIMIT 5{b}, \
                           FULLTEXT INDEX filmSynopsisFulltext FOR 'beacon' LIMIT 5{c}) \
                  USING WRRF LIMIT 2{d} WEIGHT 0.5",
        fused_tail: "",
        aliases: &["a", "b", "c", "d"],
    },
];

fn alias_case_query(case: &AliasCase, aliased: bool) -> String {
    let mut sources = case.sources.to_string();
    for alias in case.aliases {
        let slot = format!("{{{alias}}}");
        let text = if aliased {
            format!(" SCORE AS {alias}")
        } else {
            String::new()
        };
        sources = sources.replace(&slot, &text);
    }
    let columns = if aliased {
        format!(", {}", case.aliases.join(", "))
    } else {
        String::new()
    };
    format!(
        "MATCH (node:Film) SEARCH node IN (COMBINE ({sources}) USING WRRF {}) \
         SCORE AS fused RETURN node.id AS id, fused{columns} ORDER BY fused DESC, id",
        case.fused_tail
    )
}

/// ADR-0953 point 4: a source alias is evidence only. Per case, the same
/// COMBINE with and without aliases returns the same entities in the same
/// order with the same fused score bits.
#[test]
fn combine_source_scores_never_change_the_fused_list_or_score_bits() {
    let mut c = film_store();
    for (n, case) in ALIAS_CASES.iter().enumerate() {
        let plain = c.query(&alias_case_query(case, false)).unwrap().rows;
        let aliased = c.query(&alias_case_query(case, true)).unwrap().rows;
        assert!(!plain.is_empty(), "case {n} fuses something");
        assert_eq!(plain.len(), aliased.len(), "case {n}: same entities");
        for (left, right) in plain.iter().zip(&aliased) {
            assert_eq!(left[0], right[0], "case {n}: same order");
            assert_eq!(
                float(&left[1]).to_bits(),
                float(&right[1]).to_bits(),
                "case {n}: fused bits of {:?}",
                left[0]
            );
        }
    }
}

/// A source's SKIP pages its own list: the skipped top hits are `null` in
/// that source's alias, the paged ones equal the standalone `SEARCH` with
/// the same window.
#[test]
fn combine_source_scores_follow_the_source_skip_window() {
    let mut c = film_store();
    let aliased = c
        .query(&alias_case_query(&ALIAS_CASES[1], true))
        .unwrap()
        .rows;
    let standalone = c
        .query(
            "MATCH (node:Film) SEARCH node IN (FULLTEXT INDEX filmSynopsisFulltext \
             FOR 'lunar freighter relay beacon' SKIP 2 LIMIT 4) SCORE AS s \
             RETURN node.id AS id, s",
        )
        .unwrap()
        .rows;
    assert!(
        !standalone.is_empty(),
        "the skipped window still holds hits"
    );
    let carried = aliased.iter().filter(|row| row[3] != Value::Null).count();
    assert_eq!(
        carried,
        standalone.len(),
        "exactly the paged window carries a score"
    );
    for row in &aliased {
        let expected = standalone
            .iter()
            .find(|hit| hit[0] == row[0])
            .map_or(&Value::Null, |hit| &hit[1]);
        assert_eq!(&row[3], expected, "fulltext alias of {:?}", row[0]);
    }
}

/// A nested COMBINE's own LIMIT cuts its aliases (its sources' included) for
/// an entity only a sibling source emits.
#[test]
fn combine_source_scores_of_a_nested_combine_follow_its_own_cut() {
    let mut c = film_store();
    let rows = c
        .query(&alias_case_query(&ALIAS_CASES[2], true))
        .unwrap()
        .rows;
    let emitted = rows.iter().filter(|row| row[5] != Value::Null).count();
    assert_eq!(emitted, 2, "the nested combination emits its LIMIT 2");
    for row in &rows {
        if row[5] == Value::Null {
            assert_eq!(&row[3..5], &[Value::Null, Value::Null], "cut: {:?}", row[0]);
        }
    }
}

/// An alias reports the source's own score, not its WEIGHT-scaled WRRF
/// contribution: with a weight on the vector source the alias still equals
/// the standalone vector `SEARCH` score.
#[test]
fn combine_source_scores_are_not_scaled_by_the_source_weight() {
    let mut c = film_store();
    let aliased = c
        .query(&alias_case_query(&ALIAS_CASES[0], true))
        .unwrap()
        .rows;
    let standalone = c
        .query(
            "MATCH (node:Film) SEARCH node IN (VECTOR INDEX filmSynopsisEmbeddings \
             FOR [0.85, 0.50, 0.15] LIMIT 10) SCORE AS s RETURN node.id AS id, s",
        )
        .unwrap()
        .rows;
    assert!(!standalone.is_empty());
    for row in &aliased {
        let hit = standalone.iter().find(|hit| hit[0] == row[0]).unwrap();
        assert_eq!(float(&row[2]).to_bits(), float(&hit[1]).to_bits());
    }
}
