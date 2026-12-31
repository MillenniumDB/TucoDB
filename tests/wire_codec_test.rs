//! Golden-file conformance test for the `/v1` typed/plain value codec.
//!
//! `fixtures/wire_values.json` is the shared wire contract consumed by the official clients
//! (Python `client.py`, TypeScript client). This test pins the Rust encoder to it so the server
//! and every client decode the exact same shapes. If you intentionally change the wire format,
//! update the fixture and the client decoders together.

#![cfg(feature = "server")]

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::Value as JsonValue;
use tucodb::server::codec::{OutputFormat, encode_resolved_value};
use tucodb::{
    DateTime, Decimal, NodeName, ResolvedNode, ResolvedPath, ResolvedPathStep, ResolvedValue,
    Tensor,
};

fn node(id: u64, name: NodeName) -> ResolvedValue {
    ResolvedValue::Node(Arc::new(ResolvedNode { id, name }))
}

#[allow(clippy::approx_constant)] // 3.14 is intentional golden-fixture data, not an approximation of PI
fn value_for(name: &str) -> ResolvedValue {
    match name {
        "null" => ResolvedValue::Null,
        "bool_true" => ResolvedValue::Bool(true),
        "string" => ResolvedValue::String("hello".into()),
        "int_small" => ResolvedValue::Int(42),
        "int_big" => ResolvedValue::Int(9_007_199_254_740_999),
        "int_big_neg" => ResolvedValue::Int(-9_007_199_254_740_999),
        "double" => ResolvedValue::Double(3.14),
        "double_nan" => ResolvedValue::Double(f64::NAN),
        "double_inf" => ResolvedValue::Double(f64::INFINITY),
        "double_neg_inf" => ResolvedValue::Double(f64::NEG_INFINITY),
        "decimal" => ResolvedValue::Decimal(Decimal::parse("123.45").unwrap()),
        "date" => ResolvedValue::DateTime(DateTime::parse_date("1815-12-10").unwrap()),
        "datetime" => {
            ResolvedValue::DateTime(DateTime::parse_datetime("2026-01-01T00:00:00").unwrap())
        }
        "datetime_tz" => ResolvedValue::DateTime(
            DateTime::new_datetime(2026, 1, 1, 12, 30, 0, 500, Some(120)).unwrap(),
        ),
        "time" => ResolvedValue::DateTime(DateTime::new_time(8, 5, 9, 0, None).unwrap()),
        "node_string" => node(1, NodeName::String("N1".into())),
        "node_uint64" => node(7, NodeName::Uint64(42)),
        "node_hex" => node(9, NodeName::Hex(vec![0xCA, 0xFE])),
        "node_uuid" => node(
            11,
            NodeName::Uuid([
                0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
                0xee, 0xff,
            ]),
        ),
        "edge" => ResolvedValue::Edge(5),
        "label" => ResolvedValue::Label("Person".into()),
        "key" => ResolvedValue::Key("age".into()),
        "list" => ResolvedValue::List(vec![
            ResolvedValue::Int(1),
            ResolvedValue::String("two".into()),
            ResolvedValue::Double(f64::NAN),
        ]),
        "dict" => {
            let mut m = BTreeMap::new();
            m.insert("a".to_string(), ResolvedValue::Int(1));
            m.insert("b".to_string(), ResolvedValue::String("x".into()));
            ResolvedValue::Dict(m)
        }
        "dict_with_t" => {
            let mut m = BTreeMap::new();
            m.insert("$t".to_string(), ResolvedValue::String("literal".into()));
            m.insert("ok".to_string(), ResolvedValue::Bool(true));
            ResolvedValue::Dict(m)
        }
        "tensor_f32" => ResolvedValue::Tensor(Tensor::F32(vec![1.0f32, 0.5, -0.25].into())),
        "tensor_f64" => ResolvedValue::Tensor(Tensor::F64(vec![2.0f64, 4.0].into())),
        "path" => ResolvedValue::Path(Box::new(ResolvedPath {
            nodes: vec![
                Arc::new(ResolvedNode {
                    id: 1,
                    name: NodeName::String("N1".into()),
                }),
                Arc::new(ResolvedNode {
                    id: 2,
                    name: NodeName::String("N2".into()),
                }),
            ],
            steps: vec![ResolvedPathStep {
                edge_id: 5,
                label: "KNOWS".into(),
                inverse: false,
            }],
            graph: None,
        })),
        other => panic!("no ResolvedValue construction for fixture case '{other}'"),
    }
}

#[test]
fn encoder_matches_golden_wire_fixture() {
    let raw = include_str!("fixtures/wire_values.json");
    let cases: Vec<JsonValue> = serde_json::from_str(raw).unwrap();
    assert!(!cases.is_empty());

    for case in &cases {
        let name = case["name"].as_str().unwrap();
        let value = value_for(name);

        let typed = encode_resolved_value(&value, OutputFormat::Typed);
        assert_eq!(typed, case["typed"], "typed encoding drifted for '{name}'");

        let plain = encode_resolved_value(&value, OutputFormat::Plain);
        assert_eq!(plain, case["plain"], "plain encoding drifted for '{name}'");
    }
}
