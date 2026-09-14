#![doc = include_str!("../README.md")]

use std::{
    fs,
    path::{Path, PathBuf},
    thread,
    time::Instant,
};

use brk_error::Result;
use brk_fetcher::Fetcher;
use brk_indexer::Indexer;
use brk_traversable::Traversable;
use brk_types::{Day1, Height, Version};
use tracing::info;
use vecdb::{AnyExportableVec, AnyVec, Exit, ReadableOptionVec, Ro, Rw, StorageMode};

mod blocks;
mod cointime;
mod constants;
mod distribution;
pub mod indexes;
mod indicators;
mod inputs;
mod internal;
mod investing;
pub mod macro_economy;
mod market;
mod mining;
pub mod models;
mod outputs;
mod pools;
pub mod prices;
mod supply;
mod transactions;

#[derive(Traversable)]
pub struct Computer<M: StorageMode = Rw> {
    pub blocks: Box<blocks::Vecs<M>>,
    pub mining: Box<mining::Vecs<M>>,
    pub transactions: Box<transactions::Vecs<M>>,
    pub cointime: Box<cointime::Vecs<M>>,
    pub constants: Box<constants::Vecs>,
    pub indexes: Box<indexes::Vecs<M>>,
    pub indicators: Box<indicators::Vecs<M>>,
    pub investing: Box<investing::Vecs<M>>,
    pub macro_economy: Box<macro_economy::Vecs<M>>,
    pub market: Box<market::Vecs<M>>,
    pub models: Box<models::Vecs<M>>,
    pub pools: Box<pools::Vecs<M>>,
    pub prices: Box<prices::Vecs<M>>,
    #[traversable(flatten)]
    pub distribution: Box<distribution::Vecs<M>>,
    pub supply: Box<supply::Vecs<M>>,
    pub inputs: Box<inputs::Vecs<M>>,
    pub outputs: Box<outputs::Vecs<M>>,
    #[traversable(skip)]
    fred: Option<brk_fetcher::Fred>,
    /// See [`pending_recompute`].
    #[traversable(skip)]
    pending_recompute_path: PathBuf,
}

const VERSION: Version = Version::new(6);

impl Computer {
    pub fn forced_import(
        outputs_path: &Path,
        indexer: &Indexer,
        fetcher: Option<Fetcher>,
    ) -> Result<Self> {
        info!("Importing computer...");
        let import_start = Instant::now();

        let computed_path = outputs_path.join("computed");

        const STACK_SIZE: usize = 8 * 1024 * 1024;
        let big_thread = || thread::Builder::new().stack_size(STACK_SIZE);

        let indexes = timed("Imported indexes", || -> Result<_> {
            Ok(Box::new(indexes::Vecs::forced_import(
                &computed_path,
                VERSION,
                indexer,
            )?))
        })?;

        let (constants, prices) = timed("Imported prices/constants", || -> Result<_> {
            let constants = Box::new(constants::Vecs::new(VERSION, &indexes));
            let prices = Box::new(prices::Vecs::forced_import(
                &computed_path,
                VERSION,
                &indexes,
            )?);
            Ok((constants, prices))
        })?;

        let blocks = timed("Imported blocks", || -> Result<_> {
            Ok(Box::new(blocks::Vecs::forced_import(
                &computed_path,
                VERSION,
                indexer,
                &indexes,
            )?))
        })?;

        let cached_starts = blocks.lookback.cached_window_starts();

        let (inputs, outputs, mining, transactions, pools, cointime) =
            timed("Imported inputs/outputs/mining/tx/pools/cointime", || {
                thread::scope(|s| -> Result<_> {
                    let inputs_handle = big_thread().spawn_scoped(s, || -> Result<_> {
                        Ok(Box::new(inputs::Vecs::forced_import(
                            &computed_path,
                            VERSION,
                            &indexes,
                            &cached_starts,
                        )?))
                    })?;

                    let outputs_handle = big_thread().spawn_scoped(s, || -> Result<_> {
                        Ok(Box::new(outputs::Vecs::forced_import(
                            &computed_path,
                            VERSION,
                            &indexes,
                            &cached_starts,
                        )?))
                    })?;

                    let mining_handle = big_thread().spawn_scoped(s, || -> Result<_> {
                        Ok(Box::new(mining::Vecs::forced_import(
                            &computed_path,
                            VERSION,
                            &indexes,
                            &cached_starts,
                        )?))
                    })?;

                    let transactions_handle = big_thread().spawn_scoped(s, || -> Result<_> {
                        Ok(Box::new(transactions::Vecs::forced_import(
                            &computed_path,
                            VERSION,
                            indexer,
                            &indexes,
                            &cached_starts,
                        )?))
                    })?;

                    let pools_handle = big_thread().spawn_scoped(s, || -> Result<_> {
                        Ok(Box::new(pools::Vecs::forced_import(
                            &computed_path,
                            VERSION,
                            &indexes,
                            &cached_starts,
                        )?))
                    })?;

                    let cointime = Box::new(cointime::Vecs::forced_import(
                        &computed_path,
                        VERSION,
                        &indexes,
                        &cached_starts,
                    )?);

                    let inputs = inputs_handle.join().unwrap()?;
                    let outputs = outputs_handle.join().unwrap()?;
                    let mining = mining_handle.join().unwrap()?;
                    let transactions = transactions_handle.join().unwrap()?;
                    let pools = pools_handle.join().unwrap()?;

                    Ok((inputs, outputs, mining, transactions, pools, cointime))
                })
            })?;

        // Market, indicators, and distribution are independent; import in parallel.
        // Supply depends on distribution so it runs after.
        let (distribution, market, indicators, investing) =
            timed("Imported distribution/market/indicators/investing", || {
                thread::scope(|s| -> Result<_> {
                    let market_handle = big_thread().spawn_scoped(s, || -> Result<_> {
                        Ok(Box::new(market::Vecs::forced_import(
                            &computed_path,
                            VERSION,
                            &indexes,
                        )?))
                    })?;

                    let indicators_handle = big_thread().spawn_scoped(s, || -> Result<_> {
                        Ok(Box::new(indicators::Vecs::forced_import(
                            &computed_path,
                            VERSION,
                            &indexes,
                        )?))
                    })?;

                    let investing_handle = big_thread().spawn_scoped(s, || -> Result<_> {
                        Ok(Box::new(investing::Vecs::forced_import(
                            &computed_path,
                            VERSION,
                            &indexes,
                        )?))
                    })?;

                    let distribution = Box::new(distribution::Vecs::forced_import(
                        &computed_path,
                        VERSION,
                        &indexes,
                        &cached_starts,
                    )?);

                    let market = market_handle.join().unwrap()?;
                    let indicators = indicators_handle.join().unwrap()?;
                    let investing = investing_handle.join().unwrap()?;
                    Ok((distribution, market, indicators, investing))
                })
            })?;

        let supply = timed("Imported supply", || -> Result<_> {
            Ok(Box::new(supply::Vecs::forced_import(
                &computed_path,
                VERSION,
                &indexes,
                &distribution,
                &cointime,
                &cached_starts,
            )?))
        })?;

        let fred = fetcher.and_then(|fetcher| fetcher.fred);
        let macro_economy = Box::new(timed("Imported macro economy", || {
            macro_economy::Vecs::forced_import(&computed_path, VERSION)
        })?);

        let models = Box::new(timed("Imported models", || {
            models::Vecs::forced_import(&computed_path, VERSION)
        })?);

        info!("Total import time: {:?}", import_start.elapsed());

        let this = Self {
            blocks,
            mining,
            transactions,
            constants,
            indicators,
            investing,
            macro_economy,
            market,
            models,
            distribution,
            supply,
            pools,
            cointime,
            indexes,
            inputs,
            prices,
            outputs,
            fred,
            pending_recompute_path: computed_path.join(pending_recompute::FILE_NAME),
        };

        Self::retain_databases(&computed_path)?;

        Ok(this)
    }

    /// Removes database folders that are no longer in use.
    fn retain_databases(computed_path: &Path) -> Result<()> {
        const EXPECTED_DBS: &[&str] = &[
            blocks::DB_NAME,
            mining::DB_NAME,
            transactions::DB_NAME,
            cointime::DB_NAME,
            indicators::DB_NAME,
            indexes::DB_NAME,
            investing::DB_NAME,
            macro_economy::DB_NAME,
            market::DB_NAME,
            models::DB_NAME,
            pools::DB_NAME,
            prices::DB_NAME,
            distribution::DB_NAME,
            supply::DB_NAME,
            inputs::DB_NAME,
            outputs::DB_NAME,
        ];

        if !computed_path.exists() {
            return Ok(());
        }

        for entry in fs::read_dir(computed_path)? {
            let entry = entry?;
            let file_type = entry.file_type()?;

            if !file_type.is_dir() {
                continue;
            }

            if let Some(name) = entry.file_name().to_str()
                && !name.starts_with('_')
                && !EXPECTED_DBS.contains(&name)
            {
                info!("Removing obsolete database folder: {}", name);
                let path = entry.path();
                fs::remove_dir_all(&path)
                    .map_err(|e| std::io::Error::other(format!("remove_dir_all {path:?}: {e}")))?;
            }
        }

        Ok(())
    }

    pub fn compute(&mut self, indexer: &Indexer, exit: &Exit) -> Result<()> {
        // A previous cycle that started rewriting from below the on-disk tip
        // (reorg, forced walk-back) but never finished — crash, reboot,
        // SIGTERM mid-cycle — left a marker. Without it the resumed process
        // would start from the tip and every derived vec past the rewrite
        // point would keep its stale values forever (2026-09-13 incident).
        if let Some(pending) = pending_recompute::load(&self.pending_recompute_path) {
            info!(
                "Resuming interrupted recompute from height {} (pending marker)",
                pending.height
            );
            indexer.lower_safe_lengths_before(&pending);
        }

        internal::cache_clear_all();

        let compute_start = Instant::now();

        // Persist this cycle's starting point BEFORE any section writes, so
        // an interrupted cycle resumes from the same point. Cleared on success.
        pending_recompute::store(&self.pending_recompute_path, &indexer.safe_lengths())?;

        timed("Computed indexes", || self.indexes.compute(indexer, exit))?;

        let starting_lengths = indexer.safe_lengths();
        timed("Computed macro economy", || {
            self.macro_economy
                .compute(self.fred.as_ref(), &self.indexes, &starting_lengths, exit)
        })?;

        thread::scope(|scope| -> Result<()> {
            timed("Computed blocks", || {
                self.blocks.compute(indexer, &self.indexes, exit)
            })?;

            let (inputs_result, prices_result) = rayon::join(
                || {
                    timed("Computed inputs", || {
                        self.inputs
                            .compute(indexer, &self.indexes, &self.blocks, exit)
                    })
                },
                || {
                    timed("Computed prices", || {
                        self.prices.compute(indexer, &self.indexes, exit)
                    })
                },
            );
            inputs_result?;
            prices_result?;

            // market, outputs, and (transactions → mining) are pairwise
            // independent. Run all three in parallel.
            let market = scope.spawn(|| {
                timed("Computed market", || {
                    self.market
                        .compute(indexer, &self.prices, &self.indexes, &self.blocks, exit)
                })
            });

            let tx_mining = scope.spawn(|| -> Result<()> {
                timed("Computed transactions", || {
                    self.transactions.compute(
                        indexer,
                        &self.indexes,
                        &self.blocks,
                        &self.inputs,
                        &self.prices,
                        exit,
                    )
                })?;
                timed("Computed mining", || {
                    self.mining.compute(
                        indexer,
                        &self.indexes,
                        &self.blocks,
                        &self.transactions,
                        &self.prices,
                        exit,
                    )
                })
            });

            timed("Computed outputs", || {
                self.outputs.compute(
                    indexer,
                    &self.indexes,
                    &self.inputs,
                    &self.blocks,
                    &self.prices,
                    exit,
                )
            })?;

            tx_mining.join().unwrap()?;
            market.join().unwrap()?;
            Ok(())
        })?;

        thread::scope(|scope| -> Result<()> {
            let pools = scope.spawn(|| {
                timed("Computed pools", || {
                    self.pools.compute(
                        indexer,
                        &self.indexes,
                        &self.blocks,
                        &self.prices,
                        &self.mining,
                        exit,
                    )
                })
            });

            let investing = scope.spawn(|| {
                timed("Computed investing", || {
                    self.investing.compute(
                        indexer,
                        &self.indexes,
                        &self.prices,
                        &self.blocks,
                        &self.market.lookback,
                        exit,
                    )
                })
            });

            timed("Computed distribution", || {
                self.distribution.compute(
                    indexer,
                    &self.indexes,
                    &self.inputs,
                    &self.outputs,
                    &self.transactions,
                    &self.blocks,
                    &self.prices,
                    exit,
                )
            })?;

            pools.join().unwrap()?;
            investing.join().unwrap()?;
            Ok(())
        })?;

        // Indicators doesn't depend on supply or cointime — run it in the
        // background alongside supply + cointime to save a scope barrier.
        thread::scope(|scope| -> Result<()> {
            let indicators = scope.spawn(|| {
                timed("Computed indicators", || {
                    self.indicators.compute(
                        indexer,
                        &self.mining,
                        &self.distribution,
                        &self.transactions,
                        &self.market,
                        exit,
                    )
                })
            });

            timed("Computed supply", || {
                self.supply.compute(
                    indexer,
                    &self.outputs,
                    &self.blocks,
                    &self.mining,
                    &self.transactions,
                    &self.prices,
                    &self.distribution,
                    exit,
                )
            })?;

            timed("Computed cointime", || {
                self.cointime.compute(
                    indexer,
                    &self.prices,
                    &self.blocks,
                    &self.mining,
                    &self.supply,
                    &self.distribution,
                    exit,
                )
            })?;

            indicators.join().unwrap()?;
            Ok(())
        })?;

        self.indicators
            .rarity_meter
            .compute(indexer, &self.distribution, &self.prices, exit)?;

        timed("Computed models", || {
            self.models.compute(
                &self.prices,
                &self.indicators,
                &self.supply,
                &self.indexes,
                exit,
            )
        })?;

        info!("Total compute time: {:?}", compute_start.elapsed());

        pending_recompute::clear(&self.pending_recompute_path)?;
        Ok(())
    }
}

/// Crash-safe record of the `Lengths` a compute cycle started from.
///
/// Every section truncates its derived vecs to the cycle's starting lengths
/// and recomputes from there. That obligation only lived in memory: if the
/// process died mid-cycle, the next start took the on-disk tip as its
/// starting point and silently kept stale derived values for the whole
/// rewritten range. The marker makes the obligation durable.
mod pending_recompute {
    use std::{fs, io, path::Path};

    use brk_error::Result;
    use brk_indexer::Lengths;
    use tracing::warn;

    pub(super) const FILE_NAME: &str = "pending_recompute_lengths.json";

    pub(super) fn load(path: &Path) -> Option<Lengths> {
        if !path.exists() {
            return None;
        }
        let parsed = fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|s| serde_json::from_str::<Lengths>(&s).map_err(|e| e.to_string()));
        match parsed {
            Ok(lengths) => Some(lengths),
            Err(e) => {
                warn!("Ignoring unreadable pending-recompute marker {path:?}: {e}");
                None
            }
        }
    }

    pub(super) fn store(path: &Path, lengths: &Lengths) -> Result<()> {
        let tmp = path.with_extension("json.tmp");
        let bytes = serde_json::to_vec(lengths).map_err(io::Error::other)?;
        fs::write(&tmp, bytes)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }

    pub(super) fn clear(path: &Path) -> Result<()> {
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    #[cfg(test)]
    mod tests {
        use brk_types::Height;

        use super::*;

        #[test]
        fn round_trip_and_clear() {
            let dir = std::env::temp_dir().join(format!(
                "brk_pending_recompute_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(&dir).unwrap();
            let path = dir.join(FILE_NAME);

            assert!(load(&path).is_none());

            let lengths = Lengths {
                height: Height::from(966_541_u32),
                ..Lengths::default()
            };
            store(&path, &lengths).unwrap();
            assert_eq!(load(&path), Some(lengths.clone()));

            // Overwrite keeps the newest value (the caller lowers first).
            let lower = Lengths {
                height: Height::from(1_u32),
                ..Lengths::default()
            };
            store(&path, &lower).unwrap();
            assert_eq!(load(&path).map(|l| l.height), Some(Height::from(1_u32)));

            clear(&path).unwrap();
            assert!(load(&path).is_none());
            clear(&path).unwrap(); // idempotent

            fs::write(&path, b"not json").unwrap();
            assert!(load(&path).is_none()); // unreadable marker is ignored, not fatal

            fs::remove_dir_all(&dir).unwrap();
        }
    }
}

impl<M: StorageMode> Computer<M> {
    /// Snapshot of the daily close price (USD) per `Day1` index — `None` where
    /// there is no positive close. Cheap to clone into an off-loop research
    /// thread (no vecdb handles cross the thread boundary).
    pub fn daily_closes(&self) -> Vec<Option<f64>> {
        let close = &self.prices.split.close.usd.day1;
        (0..self.indexes.day1.date.len())
            .map(|i| close.collect_one_flat(Day1::from(i)).map(f64::from))
            .collect()
    }
}

impl Computer<Ro> {
    /// Live computer stamp for diagnostics. Derived from
    /// `distribution.supply_state`'s stamp. For data reads use
    /// `Query::height` (clamped against the safe-lengths snapshot).
    pub fn computed_height(&self) -> Height {
        Height::from(self.distribution.supply_state.stamp())
    }
}

macro_rules! impl_iter_named {
    ($($field:ident),+ $(,)?) => {
        impl_iter_named!(@mode Ro, $($field),+);
        impl_iter_named!(@mode Rw, $($field),+);
    };
    (@mode $mode:ty, $($field:ident),+) => {
        impl Computer<$mode> {
            pub fn iter_named_exportable(
                &self,
            ) -> impl Iterator<Item = (&'static str, &dyn AnyExportableVec)> {
                use brk_traversable::Traversable;
                std::iter::empty()
                    $(.chain(self.$field.iter_any_exportable().map(|v| ($field::DB_NAME, v))))+
            }

            pub fn iter_named_visible(
                &self,
            ) -> impl Iterator<Item = (&'static str, &dyn AnyExportableVec)> {
                use brk_traversable::Traversable;
                std::iter::empty()
                    $(.chain(self.$field.iter_any_visible().map(|v| ($field::DB_NAME, v))))+
            }
        }
    };
}

impl_iter_named!(
    blocks,
    mining,
    transactions,
    cointime,
    constants,
    indicators,
    indexes,
    investing,
    macro_economy,
    market,
    models,
    pools,
    prices,
    distribution,
    supply,
    inputs,
    outputs
);

fn timed<T>(label: &str, f: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let result = f();
    info!("{label} in {:?}", start.elapsed());
    result
}
