use serde_json::json;
use typica_formats::{
    FormatError, JsonPatchOp, JsonPatchOpKind, XmlQueryMatch, apply_json_patch, evaluate_jsonpath,
    format_json, json_values_equal, parse_xml_document, query_xml_nodes, tokenize_xml,
    validate_json,
};

#[test]
fn json_validate_format_and_jsonpath_queries() {
    let raw = "{\"items\":[{\"id\":1,\"name\":\"alpha\",\"score\":10,\"active\":true},{\"id\":2,\"name\":\"beta\",\"score\":25,\"active\":false},{\"id\":3,\"name\":\"gamma\",\"score\":30,\"active\":true}],\"meta\":{\"tags\":[\"rust\",\"mcp\"]}}";
    let parsed = validate_json(raw).unwrap();
    assert_eq!(parsed["items"][1]["name"], json!("beta"));

    let pretty = format_json(raw, true).unwrap();
    assert!(pretty.contains("\n  \"items\": ["));
    let compact = format_json(&pretty, false).unwrap();
    assert!(!compact.contains('\n'));

    assert_eq!(
        evaluate_jsonpath(&parsed, "$.items[?(@.score >= 25)].name").unwrap(),
        vec![json!("beta"), json!("gamma")]
    );
    assert_eq!(
        evaluate_jsonpath(&parsed, "$.items[?(@.active)].id").unwrap(),
        vec![json!(1), json!(3)]
    );
    assert_eq!(
        evaluate_jsonpath(&parsed, "$.items[?(@.name != 'alpha')].id").unwrap(),
        vec![json!(2), json!(3)]
    );
    assert_eq!(
        evaluate_jsonpath(&parsed, "$.items[-1].name").unwrap(),
        vec![json!("gamma")]
    );
    assert_eq!(
        evaluate_jsonpath(&parsed, "$.items[0:2].id").unwrap(),
        vec![json!(1), json!(2)]
    );
    assert_eq!(
        evaluate_jsonpath(&parsed, "$['meta']['tags'][*]").unwrap(),
        vec![json!("rust"), json!("mcp")]
    );
    assert_eq!(
        evaluate_jsonpath(&parsed, "$..tags[*]").unwrap(),
        vec![json!("rust"), json!("mcp")]
    );

    assert!(matches!(
        evaluate_jsonpath(&parsed, "items[0]"),
        Err(FormatError::JsonPathSyntax(_))
    ));
    assert!(matches!(
        validate_json("{bad"),
        Err(FormatError::InvalidJson(_))
    ));
}

#[test]
fn rfc6902_json_patch_supports_all_operations_and_guards() {
    let doc = json!({
        "title": "Draft",
        "count": 1.0,
        "items": ["a", "b"],
        "nested": { "k": "v" }
    });

    let ops_json = "[{\"op\":\"test\",\"path\":\"/title\",\"value\":\"Draft\"},{\"op\":\"test\",\"path\":\"/count\",\"value\":1},{\"op\":\"replace\",\"path\":\"/title\",\"value\":\"Final\"},{\"op\":\"add\",\"path\":\"/items/-\",\"value\":\"c\"},{\"op\":\"add\",\"path\":\"/a~1b~0c\",\"value\":null},{\"op\":\"copy\",\"path\":\"/copied_k\",\"from\":\"/nested/k\"},{\"op\":\"move\",\"path\":\"/moved_k\",\"from\":\"/nested/k\"},{\"op\":\"remove\",\"path\":\"/items/0\"}]";
    let ops: Vec<JsonPatchOp> = serde_json::from_str(ops_json).unwrap();

    let patched = apply_json_patch(&doc, &ops).unwrap();
    assert_eq!(
        patched,
        json!({
            "title": "Final",
            "count": 1.0,
            "items": ["b", "c"],
            "nested": {},
            "a/b~c": null,
            "copied_k": "v",
            "moved_k": "v"
        })
    );

    let forbidden = vec![JsonPatchOp {
        op: JsonPatchOpKind::Add,
        path: "/__proto__/polluted".to_owned(),
        from: None,
        value: Some(json!(true)),
    }];
    assert!(matches!(
        apply_json_patch(&doc, &forbidden),
        Err(FormatError::JsonPatch(_))
    ));

    let failed_test = vec![JsonPatchOp {
        op: JsonPatchOpKind::Test,
        path: "/title".to_owned(),
        from: None,
        value: Some(json!("Wrong")),
    }];
    assert!(matches!(
        apply_json_patch(&doc, &failed_test),
        Err(FormatError::JsonPatch(_))
    ));

    let move_into_child = vec![JsonPatchOp {
        op: JsonPatchOpKind::Move,
        path: "/nested/sub".to_owned(),
        from: Some("/nested".to_owned()),
        value: None,
    }];
    assert!(matches!(
        apply_json_patch(&doc, &move_into_child),
        Err(FormatError::JsonPatch(_))
    ));
}

#[test]
fn xml_tokenizer_dom_and_xpath_queries_match_backend() {
    let xml = "<?xml version=\"1.0\"?><!DOCTYPE library><!-- note --><library name=\"Typica &amp; Co\"><book id=\"1\" lang=\"en\"><title>Rust &lt;Core&gt; &amp;lt;</title><author>Ada</author></book><book id=\"2\" lang=\"zh\"><title>笔记</title><author><![CDATA[Lin & Co]]></author></book><empty flag=\"1\"/></library>";

    let tokens = tokenize_xml(xml).unwrap();
    assert!(!tokens.is_empty());

    let dom = parse_xml_document(xml).unwrap();
    assert_eq!(dom.tag, "library");
    assert_eq!(
        dom.attributes.get("name").map(String::as_str),
        Some("Typica & Co")
    );
    assert_eq!(dom.children.len(), 3);
    assert_eq!(dom.children[0].children[0].text, "Rust <Core> &lt;");
    assert_eq!(dom.children[1].children[1].text, "Lin & Co");

    let books = query_xml_nodes(xml, "/library/book[@lang=\"zh\"]/title/text()").unwrap();
    assert_eq!(books, vec![XmlQueryMatch::Text("笔记".to_owned())]);

    let ids = query_xml_nodes(xml, "//book/@id").unwrap();
    assert_eq!(
        ids,
        vec![
            XmlQueryMatch::Text("1".to_owned()),
            XmlQueryMatch::Text("2".to_owned())
        ]
    );

    let with_flag = query_xml_nodes(xml, "/*/*[@flag]/@flag").unwrap();
    assert_eq!(with_flag, vec![XmlQueryMatch::Text("1".to_owned())]);

    let second = query_xml_nodes(xml, "//book[2]").unwrap();
    assert_eq!(second.len(), 1);
    match &second[0] {
        XmlQueryMatch::Node(summary) => {
            assert_eq!(summary.tag, "book");
            assert_eq!(summary.children_count, 2);
            assert_eq!(summary.text, "笔记 Lin & Co");
        }
        XmlQueryMatch::Text(_) => panic!("expected node match"),
    }

    assert!(matches!(
        parse_xml_document("<a><b></a>"),
        Err(FormatError::InvalidXml(_))
    ));
    assert!(matches!(
        parse_xml_document("<a/><b/>"),
        Err(FormatError::InvalidXml(_))
    ));
    assert!(matches!(
        query_xml_nodes(xml, "//book[0]"),
        Err(FormatError::InvalidXPath(_))
    ));
}

#[test]
fn exact_mixed_int_float_equality_and_jsonpath_comparisons() {
    assert!(!json_values_equal(
        &json!(9_007_199_254_740_993_i64),
        &json!(9_007_199_254_740_992.0_f64)
    ));
    assert!(!json_values_equal(
        &json!(9_007_199_254_740_992.0_f64),
        &json!(9_007_199_254_740_993_i64)
    ));
    assert!(json_values_equal(
        &json!(9_007_199_254_740_992_i64),
        &json!(9_007_199_254_740_992.0_f64)
    ));
    assert!(!json_values_equal(
        &json!(-9_007_199_254_740_993_i64),
        &json!(-9_007_199_254_740_992.0_f64)
    ));
    assert!(json_values_equal(
        &json!(-9_007_199_254_740_992_i64),
        &json!(-9_007_199_254_740_992.0_f64)
    ));
    assert!(!json_values_equal(
        &json!(u64::MAX),
        &json!(u64::MAX as f64)
    ));
    assert!(!json_values_equal(
        &json!(u64::MAX),
        &json!(18_446_744_073_709_549_568.0_f64)
    ));
    assert!(!json_values_equal(
        &json!(i64::MAX),
        &json!(i64::MAX as f64)
    ));
    assert!(json_values_equal(&json!(i64::MIN), &json!(i64::MIN as f64)));
    assert!(!json_values_equal(&json!(1_i64), &json!(1.5_f64)));
    assert!(!json_values_equal(&json!(-1_i64), &json!(-1.5_f64)));
    assert!(!json_values_equal(&json!(0_i64), &json!(-0.5_f64)));
    assert!(json_values_equal(&json!(0_i64), &json!(-0.0_f64)));
    assert!(!json_values_equal(&json!(-1_i64), &json!(u64::MAX)));
    assert!(!json_values_equal(&json!(1_i64), &json!(1e20_f64)));
    assert!(!json_values_equal(&json!(1_i64), &json!(-1e20_f64)));
    assert!(!json_values_equal(&json!(1_i64), &json!(1e40_f64)));
    assert!(!json_values_equal(&json!(1_i64), &json!(-1e40_f64)));

    let doc = json!({
        "items": [
            { "id": "a", "v": 9_007_199_254_740_992_i64 },
            { "id": "b", "v": 9_007_199_254_740_993_i64 },
            { "id": "c", "v": -9_007_199_254_740_993_i64 },
            { "id": "d", "v": u64::MAX },
            { "id": "e", "v": 1_i64 }
        ]
    });

    assert_eq!(
        evaluate_jsonpath(&doc, "$.items[?(@.v == 9007199254740992.0)].id").unwrap(),
        vec![json!("a")]
    );
    assert_eq!(
        evaluate_jsonpath(&doc, "$.items[?(@.v != 9007199254740992.0)].id").unwrap(),
        vec![json!("b"), json!("c"), json!("d"), json!("e")]
    );
    assert_eq!(
        evaluate_jsonpath(&doc, "$.items[?(@.v > 9007199254740992.0)].id").unwrap(),
        vec![json!("b"), json!("d")]
    );
    assert_eq!(
        evaluate_jsonpath(&doc, "$.items[?(@.v >= 9007199254740993)].id").unwrap(),
        vec![json!("b"), json!("d")]
    );
    assert_eq!(
        evaluate_jsonpath(&doc, "$.items[?(@.v <= 9007199254740992.0)].id").unwrap(),
        vec![json!("a"), json!("c"), json!("e")]
    );
    assert_eq!(
        evaluate_jsonpath(&doc, "$.items[?(@.v < -9007199254740992.0)].id").unwrap(),
        vec![json!("c")]
    );
    assert_eq!(
        evaluate_jsonpath(&doc, "$.items[?(@.v == -9007199254740992.0)].id").unwrap(),
        Vec::<serde_json::Value>::new()
    );
    assert_eq!(
        evaluate_jsonpath(&doc, "$.items[?(@.v == 18446744073709551615)].id").unwrap(),
        vec![json!("d")]
    );
    assert_eq!(
        evaluate_jsonpath(&doc, "$.items[?(@.v < 18446744073709551616.0)].id").unwrap(),
        vec![json!("a"), json!("b"), json!("c"), json!("d"), json!("e")]
    );
    assert_eq!(
        evaluate_jsonpath(&doc, "$.items[?(@.v > 0.5)].id").unwrap(),
        vec![json!("a"), json!("b"), json!("d"), json!("e")]
    );
    assert_eq!(
        evaluate_jsonpath(&doc, "$.items[?(@.v < 1.5)].id").unwrap(),
        vec![json!("c"), json!("e")]
    );

    let patch_doc = json!({ "n": 9_007_199_254_740_993_i64 });
    let patch_fail = vec![JsonPatchOp {
        op: JsonPatchOpKind::Test,
        path: "/n".to_owned(),
        from: None,
        value: Some(json!(9_007_199_254_740_992.0_f64)),
    }];
    assert!(matches!(
        apply_json_patch(&patch_doc, &patch_fail),
        Err(FormatError::JsonPatch(_))
    ));
}
