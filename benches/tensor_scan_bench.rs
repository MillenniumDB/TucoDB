//! Exact top-k scans over a tensor store (`TensorStore::parallel_top_k_scan`).
//!
//! `cargo bench --bench tensor_scan_bench [-- <vectors> <dim>]` (default: 100000 x 768). The
//! store is written to a temporary database first (about 310 MB, then 610 MB), and the timings are
//! of a warm file cache. `results` is a checksum of the hits' exact scores and entities: it must
//! not change when the scan is optimized.

use std::hint::black_box;
use std::time::Instant;

use tucodb::Database;
use tucodb::TensorDType;
use tucodb::catalog::TensorType;
use tucodb::catalog::tensor::{DistanceMetric, QueryTensor, Tensor};

const ROUNDS: usize = 15;
const TOP_K: usize = 10;

struct Rng(u64);

impl Rng {
    /// Uniform in `[-1, 1)`.
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 52) as f64 - 1.0
    }

    fn tensor(&mut self, dtype: TensorDType, dim: usize) -> Tensor {
        match dtype {
            TensorDType::F32 => Tensor::F32((0..dim).map(|_| self.next() as f32).collect()),
            TensorDType::F64 => Tensor::F64((0..dim).map(|_| self.next()).collect()),
        }
    }
}

fn main() {
    let mut args = std::env::args()
        .skip(1)
        .filter_map(|a| a.parse::<usize>().ok());
    let vectors = args.next().unwrap_or(100_000);
    let dim = args.next().unwrap_or(768);

    for dtype in [TensorDType::F32, TensorDType::F64] {
        let dir = tempfile::TempDir::new().unwrap();
        let db = Database::create(dir.path().join("bench.db")).unwrap();
        let catalog = db.catalog();
        let meta = catalog
            .stats
            .write()
            .unwrap()
            .tensor_types
            .find_or_add(0, TensorType::new(dtype, dim as u32))
            .unwrap();
        let store = catalog.tensors.get_or_open_store(&meta, false).unwrap();
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let mut sample_slots: Vec<(u32, Tensor)> = Vec::new();
        let slot_ops = vectors.min(10_000);
        for entity in 0..vectors {
            let t = rng.tensor(dtype, dim);
            let (slot, _hash) = store.put_tensor(entity as u64, &t).unwrap();
            if entity < slot_ops {
                sample_slots.push((slot, t));
            }
        }
        println!("{vectors} x {}", meta.ty);

        for query_dtype in [TensorDType::F32, TensorDType::F64] {
            let query = QueryTensor::new(rng.tensor(query_dtype, dim));
            for metric in [
                DistanceMetric::Cosine,
                DistanceMetric::Euclidean,
                DistanceMetric::Manhattan,
                DistanceMetric::DotProduct,
            ] {
                let scan = || {
                    store
                        .parallel_top_k_scan(metric, &query, TOP_K, metric.is_distance(), |_| true)
                        .unwrap()
                };
                let hits = scan();
                if hits.is_empty() {
                    continue; // The types cannot be compared.
                }
                let checksum = hits.iter().fold(0u64, |h, (score, entity)| {
                    (h ^ score.to_bits() ^ entity.rotate_left(32)).wrapping_mul(0x0100_0000_01B3)
                });
                let mut ms: Vec<f64> = (0..ROUNDS)
                    .map(|_| {
                        let t = Instant::now();
                        black_box(scan());
                        t.elapsed().as_secs_f64() * 1e3
                    })
                    .collect();
                ms.sort_by(f64::total_cmp);
                println!(
                    "  {query_dtype} query, {:<18} median {:>7.2} ms  min {:>7.2} ms  results {checksum:016x}",
                    metric.fn_name(),
                    ms[ROUNDS / 2],
                    ms[0],
                );
            }
        }

        // Single-slot operations that go through `with_tensor` / `ElementBuf`.
        let single_query = QueryTensor::new(rng.tensor(dtype, dim));
        let bench_single = |label: &str, mut f: Box<dyn FnMut() -> u64>| {
            let checksum = f();
            let mut ms: Vec<f64> = (0..ROUNDS)
                .map(|_| {
                    let t = Instant::now();
                    black_box(f());
                    t.elapsed().as_secs_f64() * 1e3
                })
                .collect();
            ms.sort_by(f64::total_cmp);
            println!(
                "  single-slot ({slot_ops}), {:<16} median {:>7.2} ms  min {:>7.2} ms  results {checksum:016x}",
                label,
                ms[ROUNDS / 2],
                ms[0],
            );
        };
        bench_single(
            "read_tensor",
            Box::new(|| {
                let mut h = 0u64;
                for (slot, _) in &sample_slots {
                    let t = store.read_tensor(*slot).unwrap();
                    h = (h ^ t.as_slice().hash32() as u64).wrapping_mul(0x0100_0000_01B3);
                }
                h
            }),
        );
        bench_single(
            "equals_slot",
            Box::new(|| {
                let mut matches = 0u64;
                for (slot, target) in &sample_slots {
                    if store.equals_slot(*slot, target).unwrap() {
                        matches += 1;
                    }
                }
                matches
            }),
        );
        bench_single(
            "distance_to_slot",
            Box::new(|| {
                let mut h = 0u64;
                for (slot, _) in &sample_slots {
                    let d = store
                        .distance_to_slot(*slot, DistanceMetric::Cosine, &single_query)
                        .unwrap()
                        .unwrap();
                    h = (h ^ d.to_bits()).wrapping_mul(0x0100_0000_01B3);
                }
                h
            }),
        );
    }
}
