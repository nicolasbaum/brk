//! Replay the oracle over a height range with the legacy (per-output only)
//! filter vs the height-gated `TxFilter`, to diagnose a sustained mis-lock.
//! Requires exclusive access to ~/.brk (stop brk.service first).
//!
//! cargo run -p brk_oracle --example replay_lock --release -- <start_height> <seed_dollars> [end_height]

use std::path::PathBuf;

use brk_indexer::Indexer;
use brk_oracle::{Config, Oracle, TxFilter, bin_to_cents, cents_to_bin};
use brk_types::{OutputType, Sats, TxIndex, TxOutIndex};
use vecdb::{AnyVec, ReadableVec, VecIndex};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let start: usize = args[1].parse().unwrap();
    let seed_dollars: f64 = args[2].parse().unwrap();
    let data_dir = std::env::var("BRK_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(std::env::var("HOME").unwrap()).join(".brk"));
    let indexer = Indexer::forced_import(&data_dir).expect("indexer");
    let total_heights = indexer.vecs.blocks.timestamp.len();
    let end: usize = args.get(3).map(|s| s.parse().unwrap()).unwrap_or(total_heights);
    let total_txs = indexer.vecs.transactions.txid.len();
    let total_outputs = indexer.vecs.outputs.value.len();

    let first_tx_index: Vec<TxIndex> = indexer
        .vecs
        .transactions
        .first_tx_index
        .collect_range_at(start, (end + 1).min(total_heights));
    let out_first: Vec<TxOutIndex> = indexer
        .vecs
        .outputs
        .first_txout_index
        .collect_range_at(start, (end + 1).min(total_heights));

    let seed = cents_to_bin(seed_dollars * 100.0);
    let cfg = Config::default();
    let mut legacy = Oracle::new(seed, cfg.clone());
    let mut gated = Oracle::new(seed, cfg);

    println!("height legacy tx_filter txs max_fanout");
    for (i, h) in (start..end).enumerate() {
        let ft = first_tx_index[i].to_usize();
        let next_ft = first_tx_index
            .get(i + 1)
            .map(|v| v.to_usize())
            .unwrap_or(total_txs);
        let block_out_end = out_first
            .get(i + 1)
            .map(|v| v.to_usize())
            .unwrap_or(total_outputs);
        let tx_out_firsts: Vec<TxOutIndex> = indexer
            .vecs
            .transactions
            .first_txout_index
            .collect_range_at(ft, (next_ft + 1).min(total_txs));
        let tx_bound = |k: usize| -> usize {
            tx_out_firsts
                .get(k)
                .map(|v| v.to_usize())
                .unwrap_or(block_out_end)
        };
        let out_start = tx_bound(1); // skip coinbase
        let values: Vec<Sats> = indexer
            .vecs
            .outputs
            .value
            .collect_range_at(out_start, block_out_end);
        let types: Vec<OutputType> = indexer
            .vecs
            .outputs
            .output_type
            .collect_range_at(out_start, block_out_end);
        let ntx = next_ft.saturating_sub(ft + 1);
        let txs = (1..(next_ft - ft)).map(|k| {
            let s = tx_bound(k) - out_start;
            let e = tx_bound(k + 1).max(tx_bound(k)) - out_start;
            values[s..e].iter().copied().zip(types[s..e].iter().copied())
        });
        let max_fanout = txs.clone().map(|t| t.len()).max().unwrap_or(0);
        let pl = bin_to_cents(legacy.process_txs(TxFilter::LEGACY, txs.clone())) as f64 / 100.0;
        let pg = bin_to_cents(gated.process_txs(TxFilter::for_height(h), txs)) as f64 / 100.0;
        println!("{h} {pl:.0} {pg:.0} {ntx} {max_fanout}");
    }
}
