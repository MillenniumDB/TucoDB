use std::collections::{HashMap, HashSet};
use std::fmt;

use crate::catalog::tensor::DistanceMetric;

pub const MIN_HYBRID_CANDIDATES: usize = 100;

/// Fusion algorithm combining sparse (BM25) and dense (tensor) rankings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FusionMethod {
    /// Reciprocal Rank Fusion: `(1-alpha)/(k + r_sparse) + alpha/(k + r_dense)`.
    #[default]
    Rrf,
    /// Min-Max normalized weighted linear combination over the candidate union.
    Linear,
    /// Distribution-Based Score Fusion (`mean +/- 3*std` clamped to `[0, 1]`).
    Dbsf,
}

impl FusionMethod {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Rrf => "rrf",
            Self::Linear => "linear",
            Self::Dbsf => "dbsf",
        }
    }

    pub fn from_option_str(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "rrf" => Some(Self::Rrf),
            "linear" | "minmax" | "min_max" | "weighted" => Some(Self::Linear),
            "dbsf" => Some(Self::Dbsf),
            _ => None,
        }
    }
}

impl fmt::Display for FusionMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

/// Parses a dense distance/similarity metric option string.
pub fn parse_distance_metric(s: &str) -> Option<DistanceMetric> {
    match s.to_ascii_lowercase().as_str() {
        "cosine" | "cosine_distance" => Some(DistanceMetric::Cosine),
        "cosine_similarity" => Some(DistanceMetric::CosineSimilarity),
        "euclidean" | "euclidean_distance" | "l2" => Some(DistanceMetric::Euclidean),
        "manhattan" | "manhattan_distance" | "l1" => Some(DistanceMetric::Manhattan),
        "dot" | "dot_product" | "ip" | "inner_product" => Some(DistanceMetric::DotProduct),
        _ => None,
    }
}

/// Converts a raw dense metric score into a monotonically higher-is-better similarity value
/// suitable for score-based normalization (`Linear` / `Dbsf`).
#[inline]
pub fn dense_to_similarity(metric: DistanceMetric, raw_score: f64) -> f64 {
    match metric {
        DistanceMetric::Cosine => 1.0 - (raw_score * 0.5),
        DistanceMetric::CosineSimilarity => (raw_score + 1.0) * 0.5,
        DistanceMetric::Euclidean | DistanceMetric::Manhattan => 1.0 / (1.0 + raw_score.max(0.0)),
        DistanceMetric::DotProduct => raw_score,
    }
}

/// Single fused hit produced by hybrid search.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HybridSearchHit {
    pub entity_id: u64,
    /// Combined hybrid score (higher is better).
    pub score: f64,
    /// Raw BM25 score if the entity matched the sparse query.
    pub sparse_score: Option<f64>,
    /// Raw dense metric score (distance for cosine/L2/L1, dot product for dot_product) if available.
    pub dense_score: Option<f64>,
}

fn minmax_normalize(scores: &HashMap<u64, f64>) -> HashMap<u64, f64> {
    if scores.is_empty() {
        return HashMap::new();
    }
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    for &v in scores.values() {
        if v < min_v {
            min_v = v;
        }
        if v > max_v {
            max_v = v;
        }
    }
    let span = max_v - min_v;
    scores
        .iter()
        .map(|(&id, &v)| {
            let norm = if span <= 1e-12 {
                1.0
            } else {
                ((v - min_v) / span).clamp(0.0, 1.0)
            };
            (id, norm)
        })
        .collect()
}

/// Scales non-negative scores into `[0, 1]` by their maximum (`0` stays `0`).
fn max_normalize(scores: &HashMap<u64, f64>) -> HashMap<u64, f64> {
    let max_v = scores.values().copied().fold(0.0f64, f64::max);
    scores
        .iter()
        .map(|(&id, &v)| {
            let norm = if max_v <= 1e-12 {
                1.0
            } else {
                (v / max_v).clamp(0.0, 1.0)
            };
            (id, norm)
        })
        .collect()
}

fn dbsf_normalize(scores: &HashMap<u64, f64>) -> HashMap<u64, f64> {
    if scores.is_empty() {
        return HashMap::new();
    }
    let n = scores.len() as f64;
    let mean = scores.values().sum::<f64>() / n;
    let var = scores
        .values()
        .map(|&v| {
            let d = v - mean;
            d * d
        })
        .sum::<f64>()
        / n;
    let std = var.sqrt();
    if std <= 1e-12 {
        return scores.keys().map(|&id| (id, 1.0)).collect();
    }
    let low = mean - 3.0 * std;
    let span = 6.0 * std;
    scores
        .iter()
        .map(|(&id, &v)| (id, ((v - low) / span).clamp(0.0, 1.0)))
        .collect()
}

/// Fuses pre-ranked sparse hits (`(bm25_score, entity_id)`, DESC) and dense hits
/// (`(raw_metric_score, entity_id)`, sorted best-first), plus optional exact backfilled scores
/// for the hits only the other branch returned (`sparse_backfill`: `entity_id -> bm25_score`,
/// `dense_backfill`: `entity_id -> raw_metric_score`), returning up to `limit` hits ordered by
/// `(fused_score DESC, entity_id ASC)`. Backfills only feed score-based fusion (Linear, DBSF);
/// RRF uses the ranks of the branches' own hits.
#[allow(clippy::too_many_arguments)]
pub fn fuse_hybrid_results(
    sparse_hits: &[(f64, u64)],
    dense_hits: &[(f64, u64)],
    sparse_backfill: &HashMap<u64, f64>,
    dense_backfill: &HashMap<u64, f64>,
    metric: DistanceMetric,
    method: FusionMethod,
    alpha: f64,
    rrf_k: f64,
    limit: usize,
) -> Vec<HybridSearchHit> {
    if limit == 0 || (sparse_hits.is_empty() && dense_hits.is_empty()) {
        return Vec::new();
    }

    let w_dense = alpha;
    let w_sparse = 1.0 - alpha;

    let mut sparse_raw: HashMap<u64, f64> = HashMap::with_capacity(sparse_hits.len());
    let mut sparse_rank: HashMap<u64, usize> = HashMap::with_capacity(sparse_hits.len());
    for (idx, &(score, eid)) in sparse_hits.iter().enumerate() {
        sparse_raw.insert(eid, score);
        sparse_rank.insert(eid, idx + 1);
    }
    for (&eid, &score) in sparse_backfill {
        if score > 0.0 {
            sparse_raw.entry(eid).or_insert(score);
        }
    }

    let mut dense_raw: HashMap<u64, f64> =
        HashMap::with_capacity(dense_hits.len() + dense_backfill.len());
    let mut dense_rank: HashMap<u64, usize> = HashMap::with_capacity(dense_hits.len());
    for (idx, &(score, eid)) in dense_hits.iter().enumerate() {
        dense_raw.insert(eid, score);
        dense_rank.insert(eid, idx + 1);
    }
    for (&eid, &score) in dense_backfill {
        dense_raw.entry(eid).or_insert(score);
    }

    let mut all_ids: HashSet<u64> = HashSet::with_capacity(sparse_raw.len() + dense_raw.len());
    all_ids.extend(sparse_raw.keys().copied());
    all_ids.extend(dense_raw.keys().copied());

    let mut fused: Vec<HybridSearchHit> = Vec::with_capacity(all_ids.len());

    match method {
        FusionMethod::Rrf => {
            for eid in all_ids {
                let s_part = sparse_rank
                    .get(&eid)
                    .map_or(0.0, |&r| w_sparse / (rrf_k + r as f64));
                let d_part = dense_rank
                    .get(&eid)
                    .map_or(0.0, |&r| w_dense / (rrf_k + r as f64));
                fused.push(HybridSearchHit {
                    entity_id: eid,
                    score: s_part + d_part,
                    sparse_score: sparse_raw.get(&eid).copied(),
                    dense_score: dense_raw.get(&eid).copied(),
                });
            }
        }
        FusionMethod::Linear | FusionMethod::Dbsf => {
            let dense_sim: HashMap<u64, f64> = dense_raw
                .iter()
                .map(|(&id, &raw)| (id, dense_to_similarity(metric, raw)))
                .collect();

            let (norm_s, norm_d) = match method {
                // BM25 has a natural zero (no match), so it is scaled by its maximum: the
                // lowest hit keeps a positive weight instead of scoring like a non-match (T6).
                FusionMethod::Linear => (max_normalize(&sparse_raw), minmax_normalize(&dense_sim)),
                FusionMethod::Dbsf => (dbsf_normalize(&sparse_raw), dbsf_normalize(&dense_sim)),
                FusionMethod::Rrf => unreachable!(),
            };

            for eid in all_ids {
                let s_norm = norm_s.get(&eid).copied().unwrap_or(0.0);
                let d_norm = norm_d.get(&eid).copied().unwrap_or(0.0);
                fused.push(HybridSearchHit {
                    entity_id: eid,
                    score: w_sparse * s_norm + w_dense * d_norm,
                    sparse_score: sparse_raw.get(&eid).copied(),
                    dense_score: dense_raw.get(&eid).copied(),
                });
            }
        }
    }

    fused.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.entity_id.cmp(&b.entity_id))
    });
    fused.truncate(limit);
    fused
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rrf_boosts_shared_documents() {
        let sparse = vec![(10.0, 1), (8.0, 2), (5.0, 3)];
        let dense = vec![(0.1, 4), (0.2, 2), (0.3, 1)];
        let fused = fuse_hybrid_results(
            &sparse,
            &dense,
            &HashMap::new(),
            &HashMap::new(),
            DistanceMetric::Cosine,
            FusionMethod::Rrf,
            0.5,
            60.0,
            10,
        );
        // Doc 2 is rank 2 in both; Doc 1 is rank 1 sparse + rank 3 dense -> Doc 1 & 2 top 2 ahead of single-branch hits
        assert!(fused[0].entity_id == 1 || fused[0].entity_id == 2);
        assert!(fused[1].entity_id == 1 || fused[1].entity_id == 2);
        assert_eq!(fused.len(), 4);
    }

    #[test]
    fn test_linear_with_dense_backfill() {
        let sparse = vec![(12.0, 10), (4.0, 20)];
        let dense = vec![(0.05, 30), (0.4, 20)];
        // Backfill doc 10 with a strong dense cosine distance (0.02 -> higher similarity than doc 30!)
        let mut backfill = HashMap::new();
        backfill.insert(10, 0.02);

        let fused = fuse_hybrid_results(
            &sparse,
            &dense,
            &HashMap::new(),
            &backfill,
            DistanceMetric::Cosine,
            FusionMethod::Linear,
            0.5,
            60.0,
            10,
        );
        assert_eq!(fused[0].entity_id, 10);
        assert!((fused[0].score - 1.0).abs() < 1e-9);
        assert_eq!(fused[0].dense_score, Some(0.02));
    }

    /// T6: in linear fusion the lowest BM25 hit keeps a positive sparse weight (BM25 is
    /// scaled by its maximum, not min-max), and a dense-only hit that also matches the text
    /// gets its backfilled BM25 score.
    #[test]
    fn t6_linear_fusion_is_symmetric() {
        let sparse = vec![(10.0, 1), (5.0, 2)];
        let dense = vec![(0.1, 3), (0.1, 2), (0.1, 1)];
        let mut sparse_backfill = HashMap::new();
        sparse_backfill.insert(3, 2.5);
        let fused = fuse_hybrid_results(
            &sparse,
            &dense,
            &sparse_backfill,
            &HashMap::new(),
            DistanceMetric::Cosine,
            FusionMethod::Linear,
            0.5,
            60.0,
            10,
        );
        let by_id = |id| fused.iter().find(|h| h.entity_id == id).unwrap();
        // Equal dense scores: the order is the BM25 order, and every hit has a sparse part.
        assert_eq!(
            fused.iter().map(|h| h.entity_id).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert!((by_id(1).score - 1.0).abs() < 1e-9);
        assert!(
            (by_id(2).score - 0.75).abs() < 1e-9,
            "lowest BM25 hit: {}",
            by_id(2).score
        );
        assert!(
            (by_id(3).score - 0.625).abs() < 1e-9,
            "backfilled: {}",
            by_id(3).score
        );
        assert_eq!(by_id(3).sparse_score, Some(2.5));
    }

    #[test]
    fn test_dbsf_fusion_orders_monotonically() {
        let sparse = vec![(20.0, 1), (5.0, 2), (4.0, 3), (3.0, 4)];
        let dense = vec![(0.05, 1), (0.5, 2), (0.8, 3), (1.2, 4)];
        let fused = fuse_hybrid_results(
            &sparse,
            &dense,
            &HashMap::new(),
            &HashMap::new(),
            DistanceMetric::Cosine,
            FusionMethod::Dbsf,
            0.5,
            60.0,
            4,
        );
        assert_eq!(
            fused.iter().map(|h| h.entity_id).collect::<Vec<_>>(),
            vec![1, 2, 3, 4]
        );
    }

    #[test]
    fn test_cosine_similarity_hybrid_metric_matches_cosine_distance() {
        assert_eq!(
            parse_distance_metric("cosine_similarity"),
            Some(DistanceMetric::CosineSimilarity)
        );
        for sim in [-1.0_f64, -0.5, 0.0, 0.25, 1.0] {
            let d = 1.0 - sim;
            let from_dist = dense_to_similarity(DistanceMetric::Cosine, d);
            let from_sim = dense_to_similarity(DistanceMetric::CosineSimilarity, sim);
            assert!((from_dist - from_sim).abs() < 1e-12);
        }

        let sparse = vec![(10.0, 1), (4.0, 2)];
        let dense_dist = vec![(0.05, 3), (0.4, 2)];
        let dense_sim = vec![(0.95, 3), (0.6, 2)];
        let mut backfill_dist = HashMap::new();
        backfill_dist.insert(1, 0.02);
        let mut backfill_sim = HashMap::new();
        backfill_sim.insert(1, 0.98);

        for method in [FusionMethod::Rrf, FusionMethod::Linear, FusionMethod::Dbsf] {
            let a = fuse_hybrid_results(
                &sparse,
                &dense_dist,
                &HashMap::new(),
                &backfill_dist,
                DistanceMetric::Cosine,
                method,
                0.5,
                60.0,
                10,
            );
            let b = fuse_hybrid_results(
                &sparse,
                &dense_sim,
                &HashMap::new(),
                &backfill_sim,
                DistanceMetric::CosineSimilarity,
                method,
                0.5,
                60.0,
                10,
            );
            assert_eq!(a.len(), b.len());
            for (ha, hb) in a.iter().zip(b.iter()) {
                assert_eq!(ha.entity_id, hb.entity_id);
                assert!((ha.score - hb.score).abs() < 1e-12);
            }
        }
    }
}
