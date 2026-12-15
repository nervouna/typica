use serde_json::json;
use std::collections::BTreeMap;
use std::io::Cursor;
use typica_formats::{
    FormatError, JsonlColumnType, JsonlFilter, JsonlFilterOp, JsonlIndex, JsonlQuery,
    query_jsonl_stream, sniff_jsonl_schema,
};

fn build_large_jsonl(count: usize) -> Vec<u8> {
    let mut buf = Vec::with_capacity(count * 96);
    for i in 0..count {
        let role = if i % 3 == 0 {
            "admin"
        } else if i % 3 == 1 {
            "editor"
        } else {
            "viewer"
        };
        let active = i % 2 == 0;
        let line = if i % 5 == 0 {
            format!(
                "{{\"id\":{i},\"user\":{{\"name\":\"User {i}\",\"role\":\"{role}\"}},\"score\":{},\"tags\":[\"rust\",\"{role}\"],\"active\":{active},\"note\":null}}\n",
                (i as f64) * 1.5
            )
        } else {
            format!(
                "{{\"id\":{i},\"user\":{{\"name\":\"User {i}\",\"role\":\"{role}\"}},\"score\":{},\"tags\":[\"rust\",\"{role}\"],\"active\":{active}}}\n",
                i * 2
            )
        };
        buf.extend_from_slice(line.as_bytes());
    }
    buf
}

#[test]
fn jsonl_byte_offset_index_reads_any_viewport_with_o1_page_size() {
    let raw = build_large_jsonl(5_000);
    let index = JsonlIndex::build(Cursor::new(&raw)).unwrap();
    assert_eq!(index.total_rows(), 5_000);

    let mut cursor = Cursor::new(&raw);
    let page = index
        .read_viewport(
            &mut cursor,
            4_250,
            25,
            Some(&["id".to_owned(), "user.role".to_owned()]),
        )
        .unwrap();

    assert_eq!(page.total_rows, 5_000);
    assert_eq!(page.matched_rows, 5_000);
    assert_eq!(page.offset, 4_250);
    assert_eq!(page.limit, 25);
    assert_eq!(page.rows.len(), 25);
    assert_eq!(
        page.rows[0],
        json!({ "id": 4250, "user": { "role": "viewer" } })
    );
    assert_eq!(
        page.rows[24],
        json!({ "id": 4274, "user": { "role": "viewer" } })
    );

    let sparse_index = JsonlIndex::build_with_stride(Cursor::new(&raw), 64).unwrap();
    assert_eq!(sparse_index.total_rows(), 5_000);
    assert!(sparse_index.checkpoint_count() < 100);
    let mut sparse_cursor = Cursor::new(&raw);
    let sparse_page = sparse_index
        .read_viewport(&mut sparse_cursor, 4_250, 5, None)
        .unwrap();
    assert_eq!(sparse_page.rows.len(), 5);
    assert_eq!(sparse_page.rows[0]["id"], json!(4250));
    assert_eq!(sparse_page.rows[4]["id"], json!(4254));

    let empty_page = sparse_index
        .read_viewport(&mut sparse_cursor, 6_000, 10, None)
        .unwrap();
    assert!(empty_page.rows.is_empty());
}

#[test]
fn jsonl_schema_sniffer_infers_types_and_nullability() {
    let raw = build_large_jsonl(200);
    let schema = sniff_jsonl_schema(Cursor::new(&raw), Some(50)).unwrap();
    assert_eq!(schema.sampled_rows, 50);

    let id_col = schema.columns.iter().find(|c| c.name == "id").unwrap();
    assert_eq!(id_col.inferred_type, JsonlColumnType::Integer);
    assert!(!id_col.nullable);

    let score_col = schema.columns.iter().find(|c| c.name == "score").unwrap();
    assert_eq!(score_col.inferred_type, JsonlColumnType::Number);

    let tags_col = schema.columns.iter().find(|c| c.name == "tags").unwrap();
    assert_eq!(tags_col.inferred_type, JsonlColumnType::Array);

    let note_col = schema.columns.iter().find(|c| c.name == "note").unwrap();
    assert!(note_col.nullable);
    assert_eq!(note_col.inferred_type, JsonlColumnType::Null);
}

#[test]
fn jsonl_streaming_filter_and_projection_pagination_works_on_large_fixture() {
    let raw = build_large_jsonl(4_000);
    let mut where_eq = BTreeMap::new();
    where_eq.insert("user.role".to_owned(), json!("admin"));

    let query = JsonlQuery {
        fields: Some(vec!["id".to_owned(), "user.name".to_owned()]),
        filters: vec![
            JsonlFilter {
                field: "id".to_owned(),
                op: JsonlFilterOp::Gte,
                value: Some(json!(3000)),
            },
            JsonlFilter {
                field: "tags".to_owned(),
                op: JsonlFilterOp::Contains,
                value: Some(json!("admin")),
            },
            JsonlFilter {
                field: "active".to_owned(),
                op: JsonlFilterOp::Eq,
                value: Some(json!(true)),
            },
        ],
        where_eq,
        offset: 5,
        limit: 10,
    };

    let page = query_jsonl_stream(Cursor::new(&raw), &query).unwrap();
    assert_eq!(page.total_rows, 4_000);
    assert_eq!(page.rows.len(), 10);
    assert_eq!(
        page.rows[0],
        json!({ "id": 3030, "user": { "name": "User 3030" } })
    );
}

#[test]
fn jsonl_supports_all_filter_operators_and_skips_blank_lines() {
    let raw = b"\n{\"id\":1,\"name\":\"alpha\",\"score\":10.0,\"tags\":[\"a\"]}\n\n{\"id\":2,\"name\":\"beta\",\"score\":20,\"tags\":[\"b\"],\"opt\":\"yes\"}\n{\"id\":3,\"name\":\"gamma\",\"score\":30,\"tags\":[\"c\"],\"opt\":null}\n";
    let query = JsonlQuery {
        fields: None,
        filters: vec![
            JsonlFilter {
                field: "name".to_owned(),
                op: JsonlFilterOp::Neq,
                value: Some(json!("gamma")),
            },
            JsonlFilter {
                field: "name".to_owned(),
                op: JsonlFilterOp::In,
                value: Some(json!(["alpha", "beta"])),
            },
            JsonlFilter {
                field: "score".to_owned(),
                op: JsonlFilterOp::Gt,
                value: Some(json!(9.5)),
            },
            JsonlFilter {
                field: "score".to_owned(),
                op: JsonlFilterOp::Lte,
                value: Some(json!(20.0)),
            },
            JsonlFilter {
                field: "opt".to_owned(),
                op: JsonlFilterOp::Exists,
                value: None,
            },
            JsonlFilter {
                field: "name".to_owned(),
                op: JsonlFilterOp::Contains,
                value: Some(json!("et")),
            },
        ],
        where_eq: BTreeMap::new(),
        offset: 0,
        limit: 10,
    };
    let page = query_jsonl_stream(Cursor::new(raw), &query).unwrap();
    assert_eq!(page.total_rows, 3);
    assert_eq!(page.matched_rows, 1);
    assert_eq!(page.rows[0]["id"], json!(2));
}

#[test]
fn jsonl_rejects_malformed_lines_and_forbidden_field_paths() {
    let bad = b"{\"ok\":1}\n{broken\n";
    let err = query_jsonl_stream(Cursor::new(bad), &JsonlQuery::default()).unwrap_err();
    assert!(matches!(err, FormatError::InvalidJsonl { line: 2, .. }));

    let good = b"{\"a\":1}\n";
    let forbidden_query = JsonlQuery {
        fields: Some(vec!["__proto__.pollute".to_owned()]),
        ..JsonlQuery::default()
    };
    let err = query_jsonl_stream(Cursor::new(good), &forbidden_query).unwrap_err();
    assert!(matches!(err, FormatError::InvalidQuery(_)));
}

#[test]
fn jsonl_exact_mixed_int_float_comparisons() {
    let raw = [
        "{\"id\":\"exact_f\",\"v\":9007199254740992}",
        "{\"id\":\"plus_one\",\"v\":9007199254740993}",
        "{\"id\":\"neg_minus_one\",\"v\":-9007199254740993}",
        "{\"id\":\"u64_max\",\"v\":18446744073709551615}",
        "{\"id\":\"one\",\"v\":1}",
        "{\"id\":\"neg_one\",\"v\":-1}",
    ]
    .join("\n");

    let run = |filters: Vec<JsonlFilter>| -> Vec<String> {
        let query = JsonlQuery {
            filters,
            ..JsonlQuery::default()
        };
        query_jsonl_stream(Cursor::new(raw.as_bytes()), &query)
            .unwrap()
            .rows
            .into_iter()
            .map(|r| r["id"].as_str().unwrap().to_owned())
            .collect()
    };

    assert_eq!(
        run(vec![JsonlFilter {
            field: "v".to_owned(),
            op: JsonlFilterOp::Eq,
            value: Some(json!(9_007_199_254_740_992.0_f64)),
        }]),
        vec!["exact_f"]
    );
    assert_eq!(
        run(vec![JsonlFilter {
            field: "v".to_owned(),
            op: JsonlFilterOp::Gt,
            value: Some(json!(9_007_199_254_740_992.0_f64)),
        }]),
        vec!["plus_one", "u64_max"]
    );
    assert_eq!(
        run(vec![JsonlFilter {
            field: "v".to_owned(),
            op: JsonlFilterOp::Lte,
            value: Some(json!(9_007_199_254_740_992.0_f64)),
        }]),
        vec!["exact_f", "neg_minus_one", "one", "neg_one"]
    );
    assert_eq!(
        run(vec![JsonlFilter {
            field: "v".to_owned(),
            op: JsonlFilterOp::Lt,
            value: Some(json!(-9_007_199_254_740_992.0_f64)),
        }]),
        vec!["neg_minus_one"]
    );
    assert_eq!(
        run(vec![
            JsonlFilter {
                field: "v".to_owned(),
                op: JsonlFilterOp::Gt,
                value: Some(json!(18_446_744_073_709_549_568.0_f64)),
            },
            JsonlFilter {
                field: "v".to_owned(),
                op: JsonlFilterOp::Lt,
                value: Some(json!(u64::MAX as f64)),
            },
        ]),
        vec!["u64_max"]
    );
    assert_eq!(
        run(vec![
            JsonlFilter {
                field: "v".to_owned(),
                op: JsonlFilterOp::Gt,
                value: Some(json!(-0.5_f64)),
            },
            JsonlFilter {
                field: "v".to_owned(),
                op: JsonlFilterOp::Lt,
                value: Some(json!(1.5_f64)),
            },
        ]),
        vec!["one"]
    );
    assert_eq!(
        run(vec![
            JsonlFilter {
                field: "v".to_owned(),
                op: JsonlFilterOp::Gt,
                value: Some(json!(-1.5_f64)),
            },
            JsonlFilter {
                field: "v".to_owned(),
                op: JsonlFilterOp::Lt,
                value: Some(json!(-0.5_f64)),
            },
        ]),
        vec!["neg_one"]
    );
    assert_eq!(
        run(vec![JsonlFilter {
            field: "v".to_owned(),
            op: JsonlFilterOp::In,
            value: Some(json!([
                9_007_199_254_740_992.0_f64,
                -9_007_199_254_740_992.0_f64
            ])),
        }]),
        vec!["exact_f"]
    );
}
