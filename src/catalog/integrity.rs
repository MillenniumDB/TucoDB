//! Structural integrity check of a graph's single `.db` file
//! (`docs/dev/crash_simulator_plan.md` §5). Used by the crash tests after every reopen, and
//! available to callers through [`crate::Database::check_integrity`].
//!
//! Checks, collecting every problem found rather than stopping at the first:
//! - **B+trees:** every tree passes [`BPlusTree::verify`] (key order, separator bounds, equal
//!   leaf depth, leaf links).
//! - **Paired trees agree:** each tree and its mirror hold the same facts
//!   (`node_name`/`name_node`, `node_label`/`label_node`, the key-value pairs, the five edge
//!   trees).
//! - **Stats:** the global counts and each label's and key's counts match the trees.
//! - **Pages:** every page below the page count has exactly one owner (page 0, a stats or
//!   string page, a tree page, a secondary index page) or is on the free list; the free list
//!   has no cycle, no out-of-range page and no page that is also in use.
//! - **Text and BM25 indexes:** each term's document frequency equals its posting count (T2).
//! - **Tensor stores:** every tensor a property references is in a live extent and ALIVE for
//!   that entity; each extent's free chain holds only FREE records, no cycle and no referenced
//!   slot; its alive count is right and every slot is referenced or free. Extent, directory
//!   and free extent pages count as owned in the page accounting.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::catalog::graph_catalog::GraphCatalog;
use crate::catalog::header::{
    OFFSET_FIRST_STR_PAGE, OFFSET_GC_PAGE, OFFSET_LAST_STR_PAGE, OFFSET_NEXT_CATALOG_PAGE, read_u32,
};
use crate::catalog::stats::IndexKind;
use crate::catalog::strings::decode_chain_end;
use crate::error::Result;
use crate::storage::bplus_tree::BPlusTree;
use crate::storage::page::PageId;

/// Who owns each page, for the page accounting.
struct Pages {
    count: u32,
    owner: HashMap<u32, String>,
    problems: Vec<String>,
}

impl Pages {
    fn claim(&mut self, page: u32, owner: &str) {
        if page >= self.count {
            self.problems.push(format!(
                "{owner} uses page {page}, past the end of the file ({} pages)",
                self.count
            ));
        } else if let Some(prev) = self.owner.insert(page, owner.to_string()) {
            self.problems
                .push(format!("page {page} belongs to both {prev} and {owner}"));
        }
    }
}

fn records<const N: usize>(tree: &BPlusTree<N>) -> Result<Vec<[u8; N]>> {
    Ok(tree
        .all_records()?
        .into_iter()
        .map(|r| *r.as_bytes())
        .collect())
}

/// The facts of `tree`, each rebuilt by `f` into a canonical byte order.
fn facts<const N: usize>(
    tree: &BPlusTree<N>,
    f: impl Fn(&[u8; N]) -> Vec<u8>,
) -> Result<BTreeSet<Vec<u8>>> {
    Ok(records(tree)?.iter().map(f).collect())
}

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

impl GraphCatalog {
    /// Checks the structure of the whole database; returns the problems found (empty when it
    /// is intact). An `Err` means a page could not be read at all.
    pub fn check_integrity(&self) -> Result<Vec<String>> {
        let mut problems = Vec::new();
        let page_count = self.buffer_manager.page_count(self.graph_id)?;
        let mut pages = Pages {
            count: page_count,
            owner: HashMap::new(),
            problems: Vec::new(),
        };
        pages.claim(0, "the catalog root");

        // ---- B+trees ----
        macro_rules! verify_trees {
            ($($name:ident),*) => {{
                let mut counts: HashMap<&'static str, u64> = HashMap::new();
                $(
                    match self.$name.verify() {
                        Ok(report) => {
                            for p in &report.pages {
                                pages.claim(*p, concat!("tree ", stringify!($name)));
                            }
                            counts.insert(stringify!($name), report.records);
                        }
                        Err(e) => {
                            problems.push(format!("tree {}: {e}", stringify!($name)));
                            // Still claim what can be reached, for the page accounting.
                            for p in self.$name.collect_all_pages().unwrap_or_default() {
                                pages.claim(p, concat!("tree ", stringify!($name)));
                            }
                        }
                    }
                )*
                counts
            }};
        }
        let counts = verify_trees!(
            node_name,
            name_node,
            node_label,
            label_node,
            node_key_value,
            key_value_node,
            edge_key_value,
            key_value_edge,
            edge_from_to_label,
            from_to_label_edge,
            to_label_from_edge,
            label_from_to_edge,
            label_to_from_edge,
            ext2id
        );
        // Reading records out of broken trees would only add noise: compare them only when
        // every tree is sound. The page checks below run either way.
        let indexes = if problems.is_empty() {
            self.check_records(&counts, &mut problems)?
        } else {
            let stats = self
                .stats
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            stats.secondary_indexes.values().cloned().collect()
        };
        self.check_pages(page_count, pages, indexes, &mut problems)?;
        Ok(problems)
    }

    /// Paired trees and stats; returns the registered secondary indexes.
    fn check_records(
        &self,
        counts: &HashMap<&'static str, u64>,
        problems: &mut Vec<String>,
    ) -> Result<Vec<crate::catalog::stats::SecondaryIndexMeta>> {
        // ---- paired trees ----
        let mut pair = |what: &str, a: BTreeSet<Vec<u8>>, b: BTreeSet<Vec<u8>>| {
            if a != b {
                problems.push(format!(
                    "{what}: {} facts only in the first tree, {} only in the second",
                    a.difference(&b).count(),
                    b.difference(&a).count()
                ));
            }
        };
        // node (6) + value (9)
        pair(
            "node_name/name_node",
            facts(&self.node_name, |r| r.to_vec())?,
            facts(&self.name_node, |r| cat(&[&r[9..15], &r[0..9]]))?,
        );
        // node (6) + label (4)
        pair(
            "node_label/label_node",
            facts(&self.node_label, |r| r.to_vec())?,
            facts(&self.label_node, |r| cat(&[&r[4..10], &r[0..4]]))?,
        );
        // entity (6) + key (4) + value (9)
        pair(
            "node_key_value/key_value_node",
            facts(&self.node_key_value, |r| r.to_vec())?,
            facts(&self.key_value_node, |r| cat(&[&r[13..19], &r[0..13]]))?,
        );
        pair(
            "edge_key_value/key_value_edge",
            facts(&self.edge_key_value, |r| r.to_vec())?,
            facts(&self.key_value_edge, |r| cat(&[&r[13..19], &r[0..13]]))?,
        );
        // edge (6) + from (6) + to (6) + label (4)
        let edges = facts(&self.edge_from_to_label, |r| r.to_vec())?;
        pair(
            "edge_from_to_label/from_to_label_edge",
            edges.clone(),
            facts(&self.from_to_label_edge, |r| {
                cat(&[&r[16..22], &r[0..6], &r[6..12], &r[12..16]])
            })?,
        );
        pair(
            "edge_from_to_label/to_label_from_edge",
            edges.clone(),
            facts(&self.to_label_from_edge, |r| {
                cat(&[&r[16..22], &r[10..16], &r[0..6], &r[6..10]])
            })?,
        );
        pair(
            "edge_from_to_label/label_from_to_edge",
            edges.clone(),
            facts(&self.label_from_to_edge, |r| {
                cat(&[&r[16..22], &r[4..10], &r[10..16], &r[0..4]])
            })?,
        );
        pair(
            "edge_from_to_label/label_to_from_edge",
            edges.clone(),
            facts(&self.label_to_from_edge, |r| {
                cat(&[&r[16..22], &r[10..16], &r[4..10], &r[0..4]])
            })?,
        );

        // ---- stats ----
        let stats = self
            .stats
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let distinct = |set: &BTreeSet<Vec<u8>>, range: std::ops::Range<usize>| {
            set.iter()
                .map(|r| r[range.clone()].to_vec())
                .collect::<BTreeSet<_>>()
                .len() as u64
        };
        let node_keys = facts(&self.node_key_value, |r| r.to_vec())?;
        let edge_keys = facts(&self.edge_key_value, |r| r.to_vec())?;
        let globals = [
            ("node_count", stats.node_count, counts["node_name"]),
            ("edge_count", stats.edge_count, counts["edge_from_to_label"]),
            (
                "node_label_count",
                stats.node_label_count,
                counts["node_label"],
            ),
            (
                "node_key_count",
                stats.node_key_count,
                distinct(&node_keys, 0..10),
            ),
            (
                "edge_key_count",
                stats.edge_key_count,
                distinct(&edge_keys, 0..10),
            ),
        ];
        for (what, stored, found) in globals {
            if stored != found {
                problems.push(format!("stats {what} is {stored}, the trees hold {found}"));
            }
        }
        // Per label: nodes carrying it, edges carrying it. Per key: entities carrying it.
        let mut label_nodes: BTreeMap<[u8; 4], u64> = BTreeMap::new();
        for r in records(&self.label_node)? {
            *label_nodes.entry(r[0..4].try_into().unwrap()).or_default() += 1;
        }
        let mut label_edges: BTreeMap<[u8; 4], u64> = BTreeMap::new();
        for r in &edges {
            *label_edges
                .entry(r[18..22].try_into().unwrap())
                .or_default() += 1;
        }
        let per_key = |set: &BTreeSet<Vec<u8>>| {
            let mut m: BTreeMap<[u8; 4], BTreeSet<Vec<u8>>> = BTreeMap::new();
            for r in set {
                m.entry(r[6..10].try_into().unwrap())
                    .or_default()
                    .insert(r[0..6].to_vec());
            }
            m.into_iter()
                .map(|(k, v)| (k, v.len() as u64))
                .collect::<BTreeMap<_, _>>()
        };
        let (key_nodes, key_edges) = (per_key(&node_keys), per_key(&edge_keys));
        for (name, info) in &stats.labels {
            let id = info.id.to_be_bytes();
            let (n, e) = (
                label_nodes.remove(&id).unwrap_or(0),
                label_edges.remove(&id).unwrap_or(0),
            );
            if (info.node_count, info.edge_count) != (n, e) {
                problems.push(format!(
                    "label {name:?}: stats count {} nodes and {} edges, the trees hold {n} and {e}",
                    info.node_count, info.edge_count
                ));
            }
        }
        for (name, info) in &stats.keys {
            let id = info.id.to_be_bytes();
            let (n, e) = (
                key_nodes.get(&id).copied().unwrap_or(0),
                key_edges.get(&id).copied().unwrap_or(0),
            );
            if (info.node_count, info.edge_count) != (n, e) {
                problems.push(format!(
                    "key {name:?}: stats count {} nodes and {} edges, the trees hold {n} and {e}",
                    info.node_count, info.edge_count
                ));
            }
        }
        for (id, n) in label_nodes.iter().chain(label_edges.iter()) {
            problems.push(format!(
                "{n} records use label ID {} that the stats do not name",
                u32::from_be_bytes(*id)
            ));
        }
        let tensor_types: Vec<_> = stats.tensor_types.values().copied().collect();
        let indexes = stats.secondary_indexes.values().cloned().collect();
        drop(stats);
        self.check_tensors(&tensor_types, &node_keys, &edge_keys, problems)?;
        Ok(indexes)
    }

    /// Tensor slots against the property records that reference them.
    fn check_tensors(
        &self,
        tensor_types: &[crate::catalog::stats::TensorTypeMeta],
        node_keys: &BTreeSet<Vec<u8>>,
        edge_keys: &BTreeSet<Vec<u8>>,
        problems: &mut Vec<String>,
    ) -> Result<()> {
        use crate::catalog::ids::KeyId;
        use crate::catalog::tensor::TensorType;
        use crate::catalog::value::Value;
        use crate::storage::bplus_tree::Record;
        use crate::storage::tensor_store::SlotState;

        // Every tensor record must name a registered type of its key.
        let known: BTreeSet<(u32, TensorType)> =
            tensor_types.iter().map(|m| (m.key_id, m.ty)).collect();
        for r in node_keys.iter().chain(edge_keys) {
            let key_id = u32::from_be_bytes(r[6..10].try_into().unwrap());
            if let Some((ty, _)) = Value::decode_tensor_record(&Record::<9>::from_slice(&r[10..19]))
                && !known.contains(&(key_id, ty))
            {
                problems.push(format!(
                    "tensor key {key_id}: a record references unknown type {ty}"
                ));
            }
        }

        for meta in tensor_types {
            for is_edge in [false, true] {
                let count = meta.store(is_edge).next_slot;
                let what = format!(
                    "tensor key {} {} ({})",
                    meta.key_id,
                    meta.ty,
                    if is_edge { "edges" } else { "nodes" }
                );
                // Slot -> referencing entity, from the property records of this key and type.
                let key = meta.key_id.to_be_bytes();
                let mut referenced: BTreeMap<u32, u64> = BTreeMap::new();
                for r in if is_edge { edge_keys } else { node_keys } {
                    if r[6..10] != key {
                        continue;
                    }
                    let slot =
                        match Value::decode_tensor_record(&Record::<9>::from_slice(&r[10..19])) {
                            Some((ty, slot)) if ty == meta.ty => slot,
                            _ => continue,
                        };
                    let entity = r[0..6]
                        .iter()
                        .fold(0u64, |acc, &b| (acc << 8) | u64::from(b));
                    if let Some(other) = referenced.insert(slot, entity) {
                        problems.push(format!(
                            "{what}: slot {slot} is referenced by entities {other} and {entity}"
                        ));
                    }
                }
                if count == 0 && referenced.is_empty() {
                    continue;
                }
                let Some(store) = self.get_tensor_store(
                    KeyId::new(meta.key_id, self.graph_id),
                    meta.ty,
                    is_edge,
                )?
                else {
                    problems.push(format!(
                        "{what}: slots are referenced, but the store has none"
                    ));
                    continue;
                };
                for (&slot, &entity) in &referenced {
                    if slot >= count {
                        problems.push(format!(
                            "{what}: slot {slot} is referenced but the store has {count} slots"
                        ));
                        continue;
                    }
                    match store.slot_state(slot) {
                        Ok(SlotState::Alive(e)) if e == entity => {}
                        Ok(state) => problems.push(format!(
                            "{what}: slot {slot} is referenced by entity {entity} but is {state:?}"
                        )),
                        Err(e) => problems.push(format!("{what}: slot {slot}: {e}")),
                    }
                }
                // Each live extent: its free chain holds only free records, without a cycle or a
                // referenced slot; its alive count is right; every slot is referenced or free.
                let mut prev_end = 0;
                for e in store.extents() {
                    let range = format!("slots {}..{}", e.first_slot, e.end_slot());
                    if e.first_slot < prev_end {
                        problems.push(format!("{what}: extent of {range} overlaps the one before"));
                    }
                    prev_end = e.end_slot();
                    let mut free = BTreeSet::new();
                    let mut local = e.free_head;
                    while local != crate::storage::extent::NO_FREE_SLOT {
                        let slot = e.first_slot + local;
                        if local >= e.capacity {
                            problems.push(format!(
                                "{what}: the free chain of {range} reaches local slot {local}"
                            ));
                            break;
                        }
                        if !free.insert(slot) {
                            problems.push(format!(
                                "{what}: the free chain of {range} has a cycle at slot {slot}"
                            ));
                            break;
                        }
                        if referenced.contains_key(&slot) {
                            problems.push(format!(
                                "{what}: slot {slot} is on the free chain but referenced"
                            ));
                        }
                        match store.slot_record(slot) {
                            Ok(crate::storage::extent::SlotRecord::Free(next)) => local = next,
                            Ok(rec) => {
                                problems.push(format!(
                                    "{what}: slot {slot} is on the free chain but is {rec:?}"
                                ));
                                break;
                            }
                            Err(err) => {
                                problems.push(format!("{what}: slot {slot}: {err}"));
                                break;
                            }
                        }
                    }
                    let alive = (e.first_slot..e.end_slot())
                        .filter(|s| referenced.contains_key(s))
                        .count() as u32;
                    if alive != e.alive {
                        problems.push(format!(
                            "{what}: the extent of {range} counts {} tensors, {alive} are referenced",
                            e.alive
                        ));
                    }
                    let leaked = (e.first_slot..e.end_slot())
                        .filter(|s| !referenced.contains_key(s) && !free.contains(s))
                        .count();
                    if leaked > 0 {
                        problems.push(format!(
                            "{what}: {leaked} slots of {range} are neither referenced nor free"
                        ));
                    }
                }
                if prev_end > count {
                    problems.push(format!(
                        "{what}: extents reach slot {prev_end}, past {count}"
                    ));
                }
            }
        }
        Ok(())
    }

    /// Claims the pages of tensor extents and directories, and the free extents.
    fn claim_tensor_pages(&self, pages: &mut Pages, problems: &mut Vec<String>) {
        use crate::catalog::ids::KeyId;
        let (metas, free) = {
            let stats = self
                .stats
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (
                stats.tensor_types.values().copied().collect::<Vec<_>>(),
                stats.free_extents.clone(),
            )
        };
        for meta in metas {
            for is_edge in [false, true] {
                if meta.store(is_edge).next_slot == 0 {
                    continue;
                }
                let owner = format!(
                    "tensor key {} {} ({})",
                    meta.key_id,
                    meta.ty,
                    if is_edge { "edges" } else { "nodes" }
                );
                match self.get_tensor_store(
                    KeyId::new(meta.key_id, self.graph_id),
                    meta.ty,
                    is_edge,
                ) {
                    Ok(Some(store)) => {
                        for p in store.directory_pages() {
                            pages.claim(p, &format!("{owner} directory"));
                        }
                        for e in store.extents() {
                            for p in e.start_page..e.start_page + e.total_pages() {
                                pages.claim(p, &owner);
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(e) => problems.push(format!("{owner}: {e}")),
                }
            }
        }
        for (start, len) in free.iter() {
            for p in start..start + len {
                pages.claim(p, "the free tensor extents");
            }
        }
    }

    /// Stats chain, string chain, index pages, free list, and leaked pages.
    fn check_pages(
        &self,
        page_count: u32,
        mut pages: Pages,
        indexes: Vec<crate::catalog::stats::SecondaryIndexMeta>,
        problems: &mut Vec<String>,
    ) -> Result<()> {
        let read = |p: u32, off: usize| -> Result<u32> {
            let page = self
                .buffer_manager
                .get_page(PageId::new(self.graph_id, p))?;
            let data = page.read();
            Ok(read_u32(&*data, off))
        };
        let mut next = read(0, OFFSET_NEXT_CATALOG_PAGE)?;
        let mut steps = 0;
        while next != 0 && next < page_count && steps <= page_count {
            pages.claim(next, "the stats chain");
            next = read(next, OFFSET_NEXT_CATALOG_PAGE)?;
            steps += 1;
        }
        if next != 0 {
            problems.push(format!(
                "the stats chain reaches page {next}, past the end or in a cycle"
            ));
        }

        let (first_str, last_str) = (
            read(0, OFFSET_FIRST_STR_PAGE)?,
            read(0, OFFSET_LAST_STR_PAGE)?,
        );
        if first_str != 0 {
            let mut p = first_str;
            let mut steps = 0;
            loop {
                if p >= page_count || steps > page_count {
                    problems.push(format!(
                        "the string chain reaches page {p}, past the end or in a cycle"
                    ));
                    break;
                }
                pages.claim(p, "the string chain");
                let slot = read(p, 0)?;
                if slot == 0 || decode_chain_end(slot).is_some() {
                    if p != last_str {
                        problems.push(format!(
                            "the string chain ends at page {p}, but the header's last string page is {last_str}"
                        ));
                    }
                    break;
                }
                p = slot;
                steps += 1;
            }
        } else if last_str != 0 {
            problems.push(format!(
                "no first string page, but last string page {last_str}"
            ));
        }

        for meta in indexes {
            let owner = format!("index {:?}", meta.name);
            let owned = match meta.kind {
                IndexKind::TextTrie => match self.get_text_index(&meta.name) {
                    Some((_, idx)) => {
                        if let Err(e) = idx.check_doc_frequencies() {
                            problems.push(format!("{owner}: {e}"));
                        }
                        Some(idx.owned_pages()?)
                    }
                    None => None,
                },
                IndexKind::Bm25 => match self.get_bm25_index(&meta.name) {
                    Some((_, idx)) => {
                        if let Err(e) = idx.check_doc_frequencies() {
                            problems.push(format!("{owner}: {e}"));
                        }
                        Some(idx.owned_pages()?)
                    }
                    None => None,
                },
                _ => Some(Vec::new()), // Metadata only: no pages in this file.
            };
            match owned {
                Some(list) => list.into_iter().for_each(|p| pages.claim(p, &owner)),
                None => problems.push(format!("{owner} is registered but not loaded")),
            }
        }

        self.claim_tensor_pages(&mut pages, problems);

        let mut free = BTreeSet::new();
        let mut p = read(0, OFFSET_GC_PAGE)?;
        while p != 0 {
            if p >= page_count {
                problems.push(format!(
                    "the free list reaches page {p}, past the end of the file"
                ));
                break;
            }
            if !free.insert(p) {
                problems.push(format!("the free list has a cycle at page {p}"));
                break;
            }
            if let Some(owner) = pages.owner.get(&p) {
                problems.push(format!("page {p} is free but belongs to {owner}"));
            }
            p = read(p, 0)?;
        }

        let leaked: Vec<u32> = (0..page_count)
            .filter(|p| !pages.owner.contains_key(p) && !free.contains(p))
            .collect();
        if !leaked.is_empty() {
            problems.push(format!(
                "{} pages are neither in use nor free (first: {:?})",
                leaked.len(),
                &leaked[..leaked.len().min(8)]
            ));
        }
        problems.append(&mut pages.problems);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::Database;
    use crate::catalog::tensor::{TensorDType, TensorType};
    use crate::storage::bplus_tree::Record;
    use crate::storage::page::PageId;

    /// A database with enough data for multi-leaf trees, strings and both index kinds.
    fn sample() -> (tempfile::TempDir, Database) {
        let dir = tempfile::TempDir::new().unwrap();
        let db = Database::create(dir.path().join("sample.db")).unwrap();
        let nodes: Vec<String> = (0..2000)
            .map(|i| format!("(N{i} :N {{v: {i}, s: \"word{} common\"}})", i % 7))
            .collect();
        db.execute(&format!("INSERT {}", nodes.join(", "))).unwrap();
        db.execute("INSERT (N0)-[:E {w: 1}]->(N1), (N1)-[:E]->(N2)")
            .unwrap();
        db.execute(r#"CREATE BM25 INDEX "b" WITH { property: "s" }"#)
            .unwrap();
        assert_eq!(db.check_integrity().unwrap(), Vec::<String>::new());
        (dir, db)
    }

    fn assert_reports(db: &Database, needle: &str) {
        let problems = db.check_integrity().unwrap();
        assert!(
            problems.iter().any(|p| p.contains(needle)),
            "expected a problem containing {needle:?}, got {problems:?}"
        );
    }

    #[test]
    fn detects_a_fact_missing_from_its_mirror() {
        let (_d, db) = sample();
        let mut r = [0u8; 10];
        r[..6].copy_from_slice(&[0, 0, 0, 0, 0xAB, 0xCD]);
        db.catalog().node_label.insert(&Record::new(r)).unwrap();
        assert_reports(&db, "node_label/label_node");
        assert_reports(&db, "node_label_count");
    }

    #[test]
    fn detects_wrong_stats() {
        let (_d, db) = sample();
        db.catalog().stats.write().unwrap().edge_count += 1;
        assert_reports(&db, "edge_count is 3, the trees hold 2");
    }

    #[test]
    fn detects_a_used_page_on_the_free_list() {
        let (_d, db) = sample();
        let c = db.catalog();
        let page = c.node_name.collect_all_pages().unwrap()[1];
        c.page_allocator.free_page(page, &c.catalog_root).unwrap();
        assert_reports(
            &db,
            &format!("page {page} is free but belongs to tree node_name"),
        );
    }

    #[test]
    fn detects_a_leaked_page() {
        let (_d, db) = sample();
        let c = db.catalog();
        drop(c.buffer_manager.append_page(c.graph_id).unwrap());
        assert_reports(&db, "neither in use nor free");
    }

    #[test]
    fn detects_a_broken_leaf_link() {
        let (_d, db) = sample();
        let c = db.catalog();
        let leaves = c.node_key_value.verify().unwrap().leaves;
        assert!(leaves.len() >= 3, "a multi-leaf tree");
        // The first leaf skips the second.
        let g = c
            .buffer_manager
            .get_page(PageId::new(c.graph_id, leaves[0]))
            .unwrap();
        g.write()[4..8].copy_from_slice(&leaves[2].to_le_bytes());
        assert_reports(&db, "but the next leaf in key order is");
    }

    fn tensor_db() -> (tempfile::TempDir, Database) {
        let dir = tempfile::TempDir::new().unwrap();
        let db = Database::create(dir.path().join("tensor.db")).unwrap();
        for i in 0..6 {
            db.execute(&format!(r#"INSERT (T{i} :T {{e: tensor([{i}.0, 1.0])}})"#))
                .unwrap();
        }
        db.execute(r#"INSERT (T0)-[:R {w: tensor([1.0, 2.0], FLOAT64)}]->(T1)"#)
            .unwrap();
        db.execute(r#"MATCH (?n :T) WHERE ?n == T2 SET ?n.e = tensor([9.0, 9.0])"#)
            .unwrap();
        db.execute("MATCH (?n :T) WHERE ?n == T3 DETACH DELETE ?n")
            .unwrap();
        db.execute(r#"INSERT (T9 :T {e: tensor([7.0, 7.0])})"#)
            .unwrap();
        (dir, db)
    }

    #[test]
    fn healthy_tensors_pass() {
        let (_d, db) = tensor_db();
        assert_eq!(db.check_integrity().unwrap(), Vec::<String>::new());
    }

    #[test]
    fn detects_a_referenced_tensor_slot_marked_free() {
        let (_d, db) = tensor_db();
        let c = db.catalog();
        let key = c.get_key_id("e");
        let store = c
            .get_tensor_store(key, TensorType::new(TensorDType::F32, 2), false)
            .unwrap()
            .unwrap();
        store.free_slot(0).unwrap(); // Outside a transaction: freed at once.
        assert_reports(&db, "is referenced by entity");
    }

    #[test]
    fn detects_a_free_slot_of_a_second_type() {
        let (_d, db) = tensor_db();
        db.execute("INSERT (T10 :T {e: tensor([7.0, 7.0, 7.0])})")
            .unwrap();
        assert_eq!(db.check_integrity().unwrap(), Vec::<String>::new());
        let c = db.catalog();
        let store = c
            .get_tensor_store(
                c.get_key_id("e"),
                TensorType::new(TensorDType::F32, 3),
                false,
            )
            .unwrap()
            .unwrap();
        store.free_slot(0).unwrap();
        assert_reports(&db, "FLOAT32[3] (nodes): slot 0 is referenced by entity");
    }

    #[test]
    fn detects_a_wrong_document_frequency() {
        let (_d, db) = sample();
        let (_, bm25) = db.catalog().get_bm25_index("b").unwrap();
        bm25.trie.decrement_doc_count("common").unwrap();
        assert_reports(&db, "term \"common\" has df 1999 but 2000 postings");
    }
}
