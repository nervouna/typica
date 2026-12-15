use typica_formats::{
    LinkType, augment_text_with_cjk_bigrams, build_fts_match_query, extract_cjk_bigrams,
    extract_links_from_text,
};

#[test]
fn extracts_wikilinks_embeds_and_typica_uris_matching_backend() {
    let content = [
        "First line references [[01JNOTE1|My Note]] and [[01JNOTE1#section|Duplicate Ref]].",
        "Embed line: ![[01JIMG1|Diagram]] and ![[01JIMG1]] and ![[01JNOTE1]].",
        "URI line: see typica://item/01JURI1 and typica://item/01JNOTE1.",
        "Invalid targets: [[has space]] [[bad/slash]] [[bad\\slash]].",
    ]
    .join("\n");

    let links = extract_links_from_text(&content);
    assert_eq!(links.len(), 4);

    assert_eq!(links[0].target_id, "01JNOTE1");
    assert_eq!(links[0].link_type, LinkType::Reference);
    assert!(links[0].context_snippet.contains("[[01JNOTE1|My Note]]"));

    assert_eq!(links[1].target_id, "01JIMG1");
    assert_eq!(links[1].link_type, LinkType::Embed);
    assert!(links[1].context_snippet.contains("![[01JIMG1|Diagram]]"));

    assert_eq!(links[2].target_id, "01JNOTE1");
    assert_eq!(links[2].link_type, LinkType::Embed);

    assert_eq!(links[3].target_id, "01JURI1");
    assert_eq!(links[3].link_type, LinkType::Reference);
}

#[test]
fn truncates_long_context_snippets_safely_with_cjk() {
    let prefix = "前".repeat(120);
    let suffix = "后".repeat(120);
    let content = format!("{prefix}[[01JTARGET|别名]]{suffix}");
    let links = extract_links_from_text(&content);
    assert_eq!(links.len(), 1);
    assert!(links[0].context_snippet.chars().count() <= 160);
    assert!(links[0].context_snippet.contains("[[01JTARGET|别名]]"));
}

#[test]
fn cjk_bigrams_and_fts_match_query_match_backend() {
    assert_eq!(
        extract_cjk_bigrams("搜索引擎"),
        vec!["搜索", "索引", "引擎"]
    );
    assert_eq!(augment_text_with_cjk_bigrams("Rust 笔记"), "Rust 笔记 笔记");
    assert_eq!(
        build_fts_match_query("Rust 搜索引擎"),
        Some("\"Rust\" AND ((\"搜索\" AND \"索引\" AND \"引擎\") OR \"搜索引擎\"*)".to_owned())
    );
    assert_eq!(build_fts_match_query("   "), None);
}
