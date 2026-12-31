use std::collections::HashMap;
use std::io::{self, BufWriter, Write};
use std::iter::Peekable;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::catalog::graph_catalog::GraphCatalog;
use crate::catalog::ids::{KeyId, LabelId, NodeId};
use crate::catalog::node_name::NodeName;
use crate::catalog::value::Value;
use crate::error::{DatabaseError, Result};
use crate::storage::bplus_tree::{BPlusTree, BptIter, Record};

/// Summary statistics returned by [`export_qm`] and [`crate::Database::export_qm_to_writer`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExportSummary {
    pub node_count: u64,
    pub edge_count: u64,
}

/// Most slots of the direct-mapped cache for formatted `.qm` node names during edge export.
/// Smaller graphs get a slot per node, so each name is looked up once; for bigger ones it bounds the
/// memory (some 60 MB) and still spares most lookups of high-degree hub nodes.
const MAX_NAME_CACHE_SLOTS: u64 = 1 << 20;

/// Reads a tree whose records start with an entity ID next to a scan of the entities in the same
/// order: one pass over both, instead of a lookup in the tree for each entity.
struct Follower<const N: usize>(Peekable<BptIter<N>>);

impl<const N: usize> Follower<N> {
    fn new(tree: &BPlusTree<N>) -> Result<Self> {
        let iter = tree.get_range(&Record::new([0x00; N]), &Record::new([0xFF; N]))?;
        Ok(Self(iter.peekable()))
    }

    /// The next record of the entity `id`. IDs must be asked for in ascending order.
    fn next_of(&mut self, id: &[u8; 6]) -> Result<Option<Record<N>>> {
        while let Some(rec) = self
            .0
            .next_if(|rec| rec.as_ref().map_or(true, |rec| rec[0..6] <= id[..]))
        {
            let rec = rec?;
            if rec[0..6] == id[..] {
                return Ok(Some(rec));
            }
        }
        Ok(None)
    }
}

/// Writes the properties of the entity `id`, sorted by name. `names` caches those of the keys.
fn write_properties<W: Write>(
    out: &mut W,
    catalog: &GraphCatalog,
    records: &mut Follower<19>,
    id: &[u8; 6],
    is_edge: bool,
    names: &mut HashMap<u32, Option<Arc<str>>>,
) -> Result<()> {
    let mut props: Vec<(Arc<str>, Value)> = Vec::new();
    // EntityId(6) + KeyId(4) + Value(9)
    while let Some(rec) = records.next_of(id)? {
        let mut key_b = [0u8; 4];
        key_b.copy_from_slice(&rec[6..10]);
        let key_id = KeyId::from_4_bytes(&key_b, catalog.graph_id);
        let name = names
            .entry(key_id.id)
            .or_insert_with(|| catalog.get_key_name(key_id).map(Arc::from));
        if let Some(name) = name {
            let record = Record::<9>::from_slice(&rec[10..19]);
            let value = catalog.decode_property_value(key_id, is_edge, &record)?;
            props.push((Arc::clone(name), value));
        }
    }
    props.sort_by(|a, b| a.0.cmp(&b.0));
    for (key, value) in &props {
        out.write_all(b" ")?;
        write_qm_key(out, key)?;
        out.write_all(b":")?;
        write_qm_value(out, value)?;
    }
    Ok(())
}

/// Returns whether `s` can be written as an unquoted `.qm` identifier (labels and property keys).
fn is_valid_qm_identifier(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    if !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_') {
        return false;
    }
    if !bytes[1..]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
    {
        return false;
    }
    if matches!(s, "true" | "false" | "null") {
        return false;
    }
    if let Some(rest) = s.strip_prefix("_n")
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    true
}

/// Writes a double-quoted `.qm` string literal using the shared escape table in
/// [`crate::catalog::string_escape`].
fn write_qm_string<W: Write>(w: &mut W, s: &str) -> io::Result<()> {
    w.write_all(b"\"")?;
    for ch in s.chars() {
        match ch {
            '"' => w.write_all(b"\\\"")?,
            '\\' => w.write_all(b"\\\\")?,
            '\n' => w.write_all(b"\\n")?,
            '\t' => w.write_all(b"\\t")?,
            '\r' => w.write_all(b"\\r")?,
            '\0' => w.write_all(b"\\0")?,
            other => {
                let mut buf = [0u8; 4];
                w.write_all(other.encode_utf8(&mut buf).as_bytes())?;
            }
        }
    }
    w.write_all(b"\"")
}

/// Formats a typed [`NodeName`] as a valid `.qm` node identifier that round-trips losslessly.
fn write_qm_node_name<W: Write>(w: &mut W, name: &NodeName) -> io::Result<()> {
    match name {
        NodeName::String(s) => {
            if NodeName::is_valid_unquoted_string(s)
                && !matches!(s.as_str(), "true" | "false" | "null")
            {
                w.write_all(s.as_bytes())
            } else {
                write_qm_string(w, s)
            }
        }
        NodeName::Uint64(v) => write!(w, "_n{v}"),
        NodeName::Hex(_) | NodeName::Uuid(_) => write!(w, "{name}"),
    }
}

fn format_qm_node_name(name: &NodeName) -> String {
    let mut buf = Vec::with_capacity(32);
    // Writing to a `Vec<u8>` is infallible.
    let _ = write_qm_node_name(&mut buf, name);
    String::from_utf8(buf).expect("qm node name is always valid UTF-8")
}

fn write_qm_label<W: Write>(w: &mut W, label: &str) -> io::Result<()> {
    if is_valid_qm_identifier(label) {
        w.write_all(label.as_bytes())
    } else {
        write_qm_string(w, label)
    }
}

fn write_qm_key<W: Write>(w: &mut W, key: &str) -> io::Result<()> {
    if is_valid_qm_identifier(key) {
        w.write_all(key.as_bytes())
    } else {
        write_qm_string(w, key)
    }
}

fn write_qm_value<W: Write>(w: &mut W, value: &Value) -> Result<()> {
    match value {
        Value::Null => w.write_all(b"null")?,
        Value::Bool(true) => w.write_all(b"true")?,
        Value::Bool(false) => w.write_all(b"false")?,
        Value::Int(v) => write!(w, "{v}")?,
        Value::Double(v) => {
            if !v.is_finite() {
                return Err(DatabaseError::QueryExecution(format!(
                    "Cannot export non-finite Double value ({v}) to .qm format"
                )));
            }
            // Rust's `Debug` formatting for finite `f64` always contains `.` or `e` and
            // round-trips bit-exactly through `f64::from_str`.
            write!(w, "{v:?}")?;
        }
        Value::Decimal(d) => write!(w, "decimal(\"{d}\")")?,
        Value::DateTime(dt) => write!(w, "{dt}")?,
        Value::String(s) => write_qm_string(w, s)?,
        Value::Tensor(t) => write!(w, "{t}")?,
        Value::List(items) => {
            w.write_all(b"[")?;
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    w.write_all(b", ")?;
                }
                write_qm_value(w, item)?;
            }
            w.write_all(b"]")?;
        }
        Value::Dict(map) => {
            w.write_all(b"{")?;
            for (idx, (k, v)) in map.iter().enumerate() {
                if idx > 0 {
                    w.write_all(b", ")?;
                }
                write_qm_string(w, k)?;
                w.write_all(b": ")?;
                write_qm_value(w, v)?;
            }
            w.write_all(b"}")?;
        }
        Value::Node(_)
        | Value::NodeName(_)
        | Value::Edge(_)
        | Value::ScopedEdge(_, _)
        | Value::Label(_)
        | Value::Key(_)
        | Value::Path(_)
        | Value::ScopedPath(_, _) => {
            return Err(DatabaseError::QueryExecution(format!(
                "Cannot export internal value {:?} to .qm format",
                value
            )));
        }
    }
    Ok(())
}

/// Streams all nodes and edges in `catalog` to `writer` in lossless Quad Model (`.qm`) format.
///
/// Nodes are emitted first (in `NodeId` order), followed by edges (in `EdgeId` order).
/// Memory usage is O(1) with respect to graph size.
pub fn export_qm<W: Write>(catalog: &GraphCatalog, writer: &mut W) -> Result<ExportSummary> {
    export_qm_with_cancel(catalog, writer, None)
}

/// Like [`export_qm`], but periodically checks `cancel` and aborts with
/// [`DatabaseError::Interrupted`] if set.
pub fn export_qm_with_cancel<W: Write>(
    catalog: &GraphCatalog,
    writer: &mut W,
    cancel: Option<&AtomicBool>,
) -> Result<ExportSummary> {
    let mut out = BufWriter::with_capacity(256 * 1024, writer);
    let mut summary = ExportSummary::default();

    let mut key_names = HashMap::new();

    // 1. Stream all nodes from `node_name` (`NodeId(6) + NodeName(9)`).
    let min_node = Record::new([0x00u8; 15]);
    let max_node = Record::new([0xFFu8; 15]);
    let mut node_labels = Follower::new(&catalog.node_label)?;
    let mut node_props = Follower::new(&catalog.node_key_value)?;
    let mut labels: Vec<String> = Vec::new();
    for rec_res in catalog.node_name.get_range(&min_node, &max_node)? {
        if let Some(flag) = cancel
            && (summary.node_count & 0xFF) == 0
            && flag.load(Ordering::Relaxed)
        {
            return Err(DatabaseError::Interrupted);
        }

        let rec = rec_res?;
        let mut id_bytes = [0u8; 6];
        id_bytes.copy_from_slice(&rec[0..6]);

        let name_rec = Record::<9>::from_slice(&rec[6..15]);
        let node_name = NodeName::from_record(&name_rec, |off| catalog.get_ext_bytes(off))?;
        write_qm_node_name(&mut out, &node_name)?;

        // `NodeId(6) + LabelId(4)`
        while let Some(rec) = node_labels.next_of(&id_bytes)? {
            let mut label_b = [0u8; 4];
            label_b.copy_from_slice(&rec[6..10]);
            labels
                .extend(catalog.get_label_name(LabelId::from_4_bytes(&label_b, catalog.graph_id)));
        }
        labels.sort();
        for label in labels.drain(..) {
            out.write_all(b" :")?;
            write_qm_label(&mut out, &label)?;
        }

        write_properties(
            &mut out,
            catalog,
            &mut node_props,
            &id_bytes,
            false,
            &mut key_names,
        )?;

        out.write_all(b"\n")?;
        summary.node_count += 1;
    }

    // 2. Stream all edges from `edge_from_to_label` (`Edge(6) + From(6) + To(6) + Label(4)`).
    let mut edge_props = Follower::new(&catalog.edge_key_value)?;
    let slots = summary
        .node_count
        .clamp(1, MAX_NAME_CACHE_SLOTS)
        .next_power_of_two() as usize;
    let mut name_cache: Vec<Option<(u64, Arc<str>)>> = vec![None; slots];
    let resolve_node =
        |node_id: NodeId, cache: &mut Vec<Option<(u64, Arc<str>)>>| -> Result<Arc<str>> {
            let slot = (node_id.id as usize) & (slots - 1);
            if let Some((cached_id, ref formatted)) = cache[slot]
                && cached_id == node_id.id
            {
                return Ok(Arc::clone(formatted));
            }
            let name = catalog.get_node_name_typed(node_id)?.ok_or_else(|| {
                DatabaseError::InvalidNodeFormat(
                    crate::storage::page::PageId::unassigned(),
                    format!(
                        "Missing node name for NodeId {} during .qm export",
                        node_id.id
                    ),
                )
            })?;
            let formatted: Arc<str> = format_qm_node_name(&name).into();
            cache[slot] = Some((node_id.id, Arc::clone(&formatted)));
            Ok(formatted)
        };

    let min_edge = Record::new([0x00u8; 22]);
    let max_edge = Record::new([0xFFu8; 22]);
    for rec_res in catalog.edge_from_to_label.get_range(&min_edge, &max_edge)? {
        if let Some(flag) = cancel
            && (summary.edge_count & 0xFF) == 0
            && flag.load(Ordering::Relaxed)
        {
            return Err(DatabaseError::Interrupted);
        }

        let rec = rec_res?;
        let mut edge_b = [0u8; 6];
        edge_b.copy_from_slice(&rec[0..6]);
        let mut from_b = [0u8; 6];
        from_b.copy_from_slice(&rec[6..12]);
        let mut to_b = [0u8; 6];
        to_b.copy_from_slice(&rec[12..18]);
        let mut label_b = [0u8; 4];
        label_b.copy_from_slice(&rec[18..22]);

        let from_id = NodeId::from_6_bytes(&from_b, catalog.graph_id);
        let to_id = NodeId::from_6_bytes(&to_b, catalog.graph_id);
        let label_id = LabelId::from_4_bytes(&label_b, catalog.graph_id);

        let from_str = resolve_node(from_id, &mut name_cache)?;
        let to_str = resolve_node(to_id, &mut name_cache)?;
        let label = catalog.get_label_name(label_id).ok_or_else(|| {
            DatabaseError::InvalidNodeFormat(
                crate::storage::page::PageId::unassigned(),
                format!(
                    "Missing label name for LabelId {} during .qm export",
                    label_id.id
                ),
            )
        })?;

        out.write_all(from_str.as_bytes())?;
        out.write_all(b" -> ")?;
        out.write_all(to_str.as_bytes())?;
        out.write_all(b" :")?;
        write_qm_label(&mut out, &label)?;

        write_properties(
            &mut out,
            catalog,
            &mut edge_props,
            &edge_b,
            true,
            &mut key_names,
        )?;

        out.write_all(b"\n")?;
        summary.edge_count += 1;
    }

    out.flush()?;
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{DateTime, Decimal, Tensor};
    use crate::{Database, DatabaseConfig, ImportConfig};
    use std::collections::BTreeMap;
    use std::sync::Arc;

    #[test]
    fn export_and_reimport_round_trips_all_types() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("src");
        let dst_dir = tmp.path().join("dst");

        let db = Database::create(&src_dir).unwrap();
        {
            let mut tx = db.begin_write().unwrap();
            tx.execute(
                r#"INSERT
                    (Alice :Person :Engineer {
                        name: "Alice \"A\"\nLine2\t\\path",
                        age: 30,
                        score: 1.0,
                        active: true,
                        flag: false
                    }),
                    (Bob :Person {
                        price: decimal("19.95"),
                        born: date("1990-05-12"),
                        created: datetime("2025-01-15T10:30:00.125Z"),
                        alarm: time("07:15:00"),
                        vec32: tensor([1.0, -2.5, 0.25], FLOAT32),
                        vec64: tensor([0.1, 0.2, 0.3], FLOAT64)
                    }),
                    (Alice)-[:KNOWS {since: 2020, weight: 0.75, note: "best\nfriend"}]->(Bob)
                "#,
            )
            .unwrap();

            // Also test scientific-notation doubles, lists/dicts, special node name variants
            // (Uint64, Hex, Uuid, quoted string, reserved word), quoted label with space, quoted
            // property key with hyphen, and NUL inside string.
            let cat = tx.catalog();
            let alice_src = cat.get_node("Alice").unwrap().unwrap();
            cat.set_node_property(alice_src, "tiny", &Value::Double(1e-12))
                .unwrap();
            cat.set_node_property(alice_src, "huge", &Value::Double(1e20))
                .unwrap();
            cat.set_node_property(
                alice_src,
                "tags",
                &Value::List(vec![
                    Value::string("rust"),
                    Value::string("db"),
                    Value::Null,
                    Value::Int(42),
                    Value::Double(2.5),
                ]),
            )
            .unwrap();
            let mut src_dict = BTreeMap::new();
            src_dict.insert("k1".to_string(), Value::string("v1"));
            src_dict.insert(
                "k2".to_string(),
                Value::List(vec![Value::Int(1), Value::Int(2)]),
            );
            cat.set_node_property(alice_src, "meta", &Value::Dict(src_dict))
                .unwrap();
            let n_true = cat.create_node(&NodeName::String("true".into())).unwrap();
            cat.add_node_label(n_true, "My Label").unwrap();
            cat.set_node_property(n_true, "first-name", &Value::string("a\0b"))
                .unwrap();

            let n_u64 = cat.create_node(&NodeName::Uint64(42)).unwrap();
            let n_hex = cat
                .create_node(&NodeName::hex_from_str("0xDEADBEEF").unwrap())
                .unwrap();
            let n_uuid = cat
                .create_node(
                    &NodeName::uuid_from_str("123e4567-e89b-12d3-a456-426614174000").unwrap(),
                )
                .unwrap();
            let e_special = cat.create_edge(n_u64, n_hex, "LINK TO").unwrap();
            cat.set_edge_property(e_special, "edge-key", &Value::Int(-99))
                .unwrap();
            cat.create_edge(n_hex, n_uuid, "REFERS").unwrap();

            tx.commit().unwrap();
        }

        let mut exported = Vec::new();
        let summary = db.export_qm_to_writer(&mut exported).unwrap();
        assert_eq!(summary.node_count, 6);
        assert_eq!(summary.edge_count, 3);

        let qm_text = String::from_utf8(exported).unwrap();

        let (reimported, imp_summary) = Database::import_from_str(
            &qm_text,
            &dst_dir,
            ImportConfig::default(),
            DatabaseConfig::default(),
        )
        .unwrap();
        assert_eq!(
            imp_summary.parsing_errors, 0,
            "Exported .qm had parse errors: {:?}\n--- QM ---\n{}",
            imp_summary.error_messages, qm_text
        );
        assert_eq!(imp_summary.node_count, 6);
        assert_eq!(imp_summary.edge_count, 3);

        // Verify Alice's properties & types survived losslessly (including Double 1.0 staying Double!)
        let alice_id = reimported.catalog().get_node("Alice").unwrap().unwrap();
        let alice_props = reimported.catalog().get_node_properties(alice_id).unwrap();
        assert_eq!(
            alice_props.get("name"),
            Some(&Value::string("Alice \"A\"\nLine2\t\\path"))
        );
        assert_eq!(alice_props.get("age"), Some(&Value::Int(30)));
        assert_eq!(alice_props.get("score"), Some(&Value::Double(1.0)));
        assert_eq!(alice_props.get("tiny"), Some(&Value::Double(1e-12)));
        assert_eq!(alice_props.get("huge"), Some(&Value::Double(1e20)));
        assert_eq!(alice_props.get("active"), Some(&Value::Bool(true)));
        assert_eq!(alice_props.get("flag"), Some(&Value::Bool(false)));
        assert_eq!(
            alice_props.get("tags"),
            Some(&Value::List(vec![
                Value::string("rust"),
                Value::string("db"),
                Value::Null,
                Value::Int(42),
                Value::Double(2.5),
            ]))
        );
        let mut expected_dict = BTreeMap::new();
        expected_dict.insert("k1".to_string(), Value::string("v1"));
        expected_dict.insert(
            "k2".to_string(),
            Value::List(vec![Value::Int(1), Value::Int(2)]),
        );
        assert_eq!(alice_props.get("meta"), Some(&Value::Dict(expected_dict)));

        // Verify Bob's Decimal, DateTime, and Tensors (F32 & F64)
        let bob_id = reimported.catalog().get_node("Bob").unwrap().unwrap();
        let bob_props = reimported.catalog().get_node_properties(bob_id).unwrap();
        assert_eq!(
            bob_props.get("price"),
            Some(&Value::Decimal(Decimal::parse("19.95").unwrap()))
        );
        assert_eq!(
            bob_props.get("born"),
            Some(&Value::DateTime(
                DateTime::parse_date("1990-05-12").unwrap()
            ))
        );
        assert_eq!(
            bob_props.get("created"),
            Some(&Value::DateTime(
                DateTime::parse_datetime("2025-01-15T10:30:00.125Z").unwrap()
            ))
        );
        assert_eq!(
            bob_props.get("alarm"),
            Some(&Value::DateTime(DateTime::parse_time("07:15:00").unwrap()))
        );
        assert_eq!(
            bob_props.get("vec32"),
            Some(&Value::Tensor(Tensor::F32(Arc::from([1.0f32, -2.5, 0.25]))))
        );
        assert_eq!(
            bob_props.get("vec64"),
            Some(&Value::Tensor(Tensor::F64(Arc::from([0.1f64, 0.2, 0.3]))))
        );

        // Verify special node names, quoted labels, quoted keys, NUL bytes
        let true_id = reimported.catalog().get_node("true").unwrap().unwrap();
        assert_eq!(
            reimported.catalog().get_node_labels(true_id).unwrap(),
            vec!["My Label".to_string()]
        );
        assert_eq!(
            reimported
                .catalog()
                .get_node_properties(true_id)
                .unwrap()
                .get("first-name"),
            Some(&Value::string("a\0b"))
        );

        assert!(
            reimported
                .catalog()
                .get_node_by_uint64(42)
                .unwrap()
                .is_some()
        );
        assert!(
            reimported
                .catalog()
                .get_node_by_hex("0xDEADBEEF")
                .unwrap()
                .is_some()
        );
        assert!(
            reimported
                .catalog()
                .get_node_by_uuid("123e4567-e89b-12d3-a456-426614174000")
                .unwrap()
                .is_some()
        );

        // Verify edge round-trip
        let res = reimported
            .query("MATCH (Alice)-[?e :KNOWS]->(Bob) RETURN ?e.since, ?e.weight, ?e.note")
            .unwrap();
        assert_eq!(res.len(), 1);
        assert_eq!(res.rows()[0].get(0), Some(&Value::Int(2020)));
        assert_eq!(res.rows()[0].get(1), Some(&Value::Double(0.75)));
        assert_eq!(res.rows()[0].get(2), Some(&Value::string("best\nfriend")));

        let res2 = reimported
            .query("MATCH (_n42)-[?e]->(0xDEADBEEF) RETURN ?e")
            .unwrap();
        assert_eq!(res2.len(), 1);
        if let Some(Value::Edge(eid)) = res2.rows()[0].get(0) {
            assert_eq!(
                reimported
                    .catalog()
                    .get_edge_label(*eid)
                    .unwrap()
                    .as_deref(),
                Some("LINK TO")
            );
            let eprops = reimported.catalog().get_edge_properties(*eid).unwrap();
            assert_eq!(eprops.get("edge-key"), Some(&Value::Int(-99)));
        } else {
            panic!("Expected edge");
        }
    }
}
