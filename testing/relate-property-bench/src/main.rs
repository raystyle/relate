//! `relate-property-bench`: per-layout bytes per node, point-read ns by
//! node width and gather-compare ns over a store's node properties.

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;

use clap::builder::PossibleValuesParser;
use clap::{ArgGroup, Parser};
use relate_property_bench::layout::{Layout, LAYOUTS};
use relate_property_bench::load::{self, Source};
use relate_test_support::counting_alloc::Counting;
use serde_json::json;

#[global_allocator]
static ALLOC: Counting = Counting;

/// The layout names clap accepts, read from [`LAYOUTS`] so the list and the
/// help text can never drift from the layouts that exist.
fn layout_names() -> PossibleValuesParser {
    PossibleValuesParser::new(LAYOUTS.iter().map(|l| l.name()))
}

#[derive(Parser)]
#[command(about = "Benchmark packed property-record layouts over real node properties (ADR-0909)")]
#[command(group(ArgGroup::new("source").required(true).multiple(false).args(["store", "pokec"])))]
struct Args {
    /// A store directory (Parquet checkpoints), opened read-only
    #[arg(long)]
    store: Option<PathBuf>,
    /// Use the synthetic pokec fixture with this many :User nodes instead
    #[arg(long, value_name = "NODES")]
    pokec: Option<usize>,
    /// Run only this layout (default: every layout)
    #[arg(long, value_name = "NAME", value_parser = layout_names())]
    layout: Option<String>,
    /// Print one JSON line per layout instead of a text line
    #[arg(long)]
    json: bool,
    /// Nodes kept for the allocator and timing measurements
    #[arg(long, default_value_t = 200_000)]
    sample: usize,
}

impl Args {
    /// The node source the required `source` group selected.
    fn source(&self) -> Result<Source<'_>, String> {
        self.store
            .as_deref()
            .map(Source::Store)
            .or(self.pokec.map(Source::Pokec))
            .ok_or_else(|| "pass --store or --pokec".to_string())
    }
}

fn main() -> ExitCode {
    match run(Args::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("relate-property-bench: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Args) -> Result<(), String> {
    let layouts: Vec<&dyn Layout> = LAYOUTS
        .iter()
        .copied()
        .filter(|l| args.layout.as_deref().is_none_or(|name| l.name() == name))
        .collect();
    let source = args.source()?;
    let db = load::open(&source)?;
    let mut analytic = vec![0u64; layouts.len()];
    let loaded = load::load(&db, args.sample, |props| {
        for (sum, l) in analytic.iter_mut().zip(&layouts) {
            *sum += l.analytic_bytes(props) as u64;
        }
    })?;
    drop(db);
    for (l, analytic) in layouts.iter().zip(&analytic) {
        let m = l.measure(&loaded.sample);
        let analytic_per_node = *analytic as f64 / loaded.nodes.max(1) as f64;
        if args.json {
            let reads: serde_json::Map<_, _> = m
                .point_read_ns
                .iter()
                .map(|(k, v)| (k.to_string(), json!(v)))
                .collect();
            println!(
                "{}",
                json!({
                    "layout": l.name(),
                    "nodes": loaded.nodes,
                    "sampled_nodes": loaded.sample.len(),
                    "coerced_values": loaded.coerced_values,
                    "bytes_per_node": {
                        "analytic": analytic_per_node,
                        "allocator_adjusted": m.allocator_bytes_per_node,
                    },
                    "point_read_ns": reads,
                    "gather_compare_ns": m.gather_compare_ns,
                })
            );
        } else {
            println!(
                "{:<26} analytic {:>8.1} B/node  allocator {:>8.1} B/node  gather {:?} ns/morsel  reads {:?}",
                l.name(),
                analytic_per_node,
                m.allocator_bytes_per_node,
                m.gather_compare_ns,
                m.point_read_ns,
            );
        }
    }
    Ok(())
}
