use typica_formats::{
    FormatError, MarkdownDocument, MarkdownSpan, MarkdownSpanKind, TableAlignment, TextEdit,
    utf8_to_utf16_offset, utf16_to_utf8_offset,
};

fn slice_utf8(text: &str, span: &MarkdownSpan) -> String {
    text[span.range.utf8.start..span.range.utf8.end].to_owned()
}

fn slice_utf16(text: &str, span: &MarkdownSpan) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    String::from_utf16(&units[span.range.utf16.start..span.range.utf16.end]).unwrap()
}

#[test]
fn parses_headings_emphasis_code_links_embeds_callouts_tables_and_math() {
    let doc_text = [
        "# Title **Bold**",
        "",
        "Paragraph with *em*, **strong**, ***both***, ~~strike~~, `code` and $x^2 + y^2$.",
        "",
        "Links: [docs](https://example.com \"Title\"), ![pic](https://example.com/a.png), <https://typica.dev>, [[note-1|Alias]], ![[img-1#crop]], typica://item/01JTEST.",
        "",
        "> [!WARNING] Watch out",
        "> Callout line with **important** detail.",
        "",
        "> Plain blockquote line.",
        "",
        "- [ ] Todo one",
        "- [x] Done two",
        "1. Ordered item",
        "",
        "---",
        "",
        "| Name | Score | Align |",
        "| :--- | :---: | ---: |",
        "| Alice | 100 | `ok` |",
        "",
        "$$ E = mc^2 $$",
        "",
        "$$",
        "\\int_0^1 x\\,dx = \\frac{1}{2}",
        "$$",
        "",
        "```rust",
        "let x = \"# not a heading\";",
        "```",
        "",
        "~~~python",
        "print(\"tilde fence\")",
        "~~~",
    ]
    .join("\n");

    let doc = MarkdownDocument::parse(&doc_text);
    let spans = doc.spans();

    assert!(spans.iter().any(|s| {
        s.kind == MarkdownSpanKind::Heading { level: 1 }
            && slice_utf8(&doc_text, s) == "# Title **Bold**"
            && s.content_range
                .as_ref()
                .map(|r| &doc_text[r.utf8.start..r.utf8.end])
                == Some("Title **Bold**")
            && !s.syntax_ranges.is_empty()
    }));

    assert!(
        spans.iter().any(|s| {
            s.kind == MarkdownSpanKind::Emphasis && slice_utf8(&doc_text, s) == "*em*"
        })
    );
    assert!(spans.iter().any(|s| {
        s.kind == MarkdownSpanKind::Strong && slice_utf8(&doc_text, s) == "**strong**"
    }));
    assert!(spans.iter().any(|s| {
        s.kind == MarkdownSpanKind::StrongEmphasis && slice_utf8(&doc_text, s) == "***both***"
    }));
    assert!(spans.iter().any(|s| {
        s.kind == MarkdownSpanKind::Strikethrough && slice_utf8(&doc_text, s) == "~~strike~~"
    }));
    assert!(spans.iter().any(|s| {
        s.kind == MarkdownSpanKind::InlineCode && slice_utf8(&doc_text, s) == "`code`"
    }));
    assert!(spans.iter().any(|s| {
        s.kind == MarkdownSpanKind::InlineMath && slice_utf8(&doc_text, s) == "$x^2 + y^2$"
    }));

    assert!(spans.iter().any(|s| {
        s.kind
            == MarkdownSpanKind::Link {
                url: "https://example.com".to_owned(),
                title: Some("Title".to_owned()),
            }
            && slice_utf8(&doc_text, s) == "[docs](https://example.com \"Title\")"
    }));
    assert!(spans.iter().any(|s| {
        s.kind
            == MarkdownSpanKind::Image {
                url: "https://example.com/a.png".to_owned(),
                alt: "pic".to_owned(),
                title: None,
            }
    }));
    assert!(spans.iter().any(|s| {
        s.kind
            == MarkdownSpanKind::Autolink {
                url: "https://typica.dev".to_owned(),
            }
    }));
    assert!(spans.iter().any(|s| {
        s.kind
            == MarkdownSpanKind::WikiLink {
                target_id: "note-1".to_owned(),
                anchor: None,
                alias: Some("Alias".to_owned()),
            }
            && slice_utf8(&doc_text, s) == "[[note-1|Alias]]"
    }));
    assert!(spans.iter().any(|s| {
        s.kind
            == MarkdownSpanKind::Embed {
                target_id: "img-1".to_owned(),
                anchor: Some("crop".to_owned()),
                alias: None,
            }
            && slice_utf8(&doc_text, s) == "![[img-1#crop]]"
    }));
    assert!(spans.iter().any(|s| {
        s.kind
            == MarkdownSpanKind::TypicaUri {
                target_id: "01JTEST".to_owned(),
            }
            && slice_utf8(&doc_text, s) == "typica://item/01JTEST"
    }));

    assert!(spans.iter().any(|s| {
        s.kind
            == MarkdownSpanKind::Callout {
                kind: "WARNING".to_owned(),
                title: Some("Watch out".to_owned()),
            }
    }));
    assert!(spans.iter().any(|s| s.kind == MarkdownSpanKind::Blockquote));
    assert!(spans.iter().any(|s| {
        s.kind
            == MarkdownSpanKind::ListItem {
                ordered: false,
                checked: Some(false),
            }
    }));
    assert!(spans.iter().any(|s| {
        s.kind
            == MarkdownSpanKind::ListItem {
                ordered: false,
                checked: Some(true),
            }
    }));
    assert!(spans.iter().any(|s| {
        s.kind
            == MarkdownSpanKind::ListItem {
                ordered: true,
                checked: None,
            }
    }));
    assert!(
        spans
            .iter()
            .any(|s| s.kind == MarkdownSpanKind::ThematicBreak)
    );

    assert!(spans.iter().any(|s| {
        s.kind
            == MarkdownSpanKind::Table {
                alignments: vec![
                    TableAlignment::Left,
                    TableAlignment::Center,
                    TableAlignment::Right,
                ],
            }
    }));
    assert!(spans.iter().any(|s| {
        matches!(s.kind, MarkdownSpanKind::TableCell { column: 2, .. })
            && slice_utf8(&doc_text, s).trim() == "`ok`"
    }));

    assert_eq!(
        spans
            .iter()
            .filter(|s| s.kind == MarkdownSpanKind::BlockMath)
            .count(),
        2
    );
    assert!(spans.iter().any(|s| {
        s.kind
            == MarkdownSpanKind::FencedCode {
                language: Some("rust".to_owned()),
                fence_char: '`',
                fence_len: 3,
            }
    }));
    assert!(spans.iter().any(|s| {
        s.kind
            == MarkdownSpanKind::FencedCode {
                language: Some("python".to_owned()),
                fence_char: '~',
                fence_len: 3,
            }
    }));
    assert!(
        !spans
            .iter()
            .any(|s| matches!(s.kind, MarkdownSpanKind::Heading { .. })
                && slice_utf8(&doc_text, s).contains("not a heading")),
        "fenced code contents must not be parsed as headings"
    );
}

#[test]
fn utf8_and_utf16_offsets_handle_cjk_emoji_crlf_and_viewport_ranges() {
    let text = "前缀😀 **中文标题** and [[item_1|笔记]]\r\n第二行 *斜体*\r\n";
    let mut doc = MarkdownDocument::parse(text);
    let spans = doc.spans();

    for span in &spans {
        assert_eq!(slice_utf8(text, span), slice_utf16(text, span));
        assert_eq!(
            utf8_to_utf16_offset(text, span.range.utf8.start).unwrap(),
            span.range.utf16.start
        );
        assert_eq!(
            utf8_to_utf16_offset(text, span.range.utf8.end).unwrap(),
            span.range.utf16.end
        );
        assert_eq!(
            utf16_to_utf8_offset(text, span.range.utf16.start).unwrap(),
            span.range.utf8.start
        );
    }

    let strong = spans
        .iter()
        .find(|s| s.kind == MarkdownSpanKind::Strong)
        .unwrap();
    assert_eq!(slice_utf8(text, strong), "**中文标题**");
    assert_eq!(strong.range.utf8.start, "前缀😀 ".len());
    assert_eq!(strong.range.utf16.start, "前缀😀 ".encode_utf16().count());

    let line2_utf16_start = text.find("第二行").unwrap();
    let line2_u16 = utf8_to_utf16_offset(text, line2_utf16_start).unwrap();
    let line2_spans = doc.spans_in_utf16_range(line2_u16, text.encode_utf16().count());
    assert!(
        line2_spans
            .iter()
            .any(|s| s.kind == MarkdownSpanKind::Emphasis)
    );
    assert!(
        !line2_spans
            .iter()
            .any(|s| s.kind == MarkdownSpanKind::Strong)
    );

    assert!(matches!(
        utf16_to_utf8_offset(text, 3),
        Err(FormatError::InvalidMarkdownEdit(_))
    ));
    assert!(matches!(
        doc.apply_edit(TextEdit::new(1, 2, "x")),
        Err(FormatError::InvalidMarkdownEdit(_))
    ));

    let emoji_u16_end = "前缀😀".encode_utf16().count();
    doc.apply_utf16_edit(2, emoji_u16_end, "🚀").unwrap();
    assert!(doc.text().starts_with("前缀🚀"));
    assert_eq!(doc.spans(), MarkdownDocument::parse(doc.text()).spans());
}

#[test]
fn incremental_edits_match_full_reparse_and_shift_trailing_blocks() {
    let mut lines = Vec::new();
    for i in 0..40 {
        lines.push(format!("## Section {i}"));
        lines.push(format!("Body {i} with **bold** and [[item-{i}]]."));
        lines.push(String::new());
    }
    let initial = lines.join("\n");
    let mut doc = MarkdownDocument::parse(&initial);

    let target = "Body 5 with **bold**";
    let pos = initial.find(target).unwrap();
    let replacement = "Body 5 😀 *updated* and **bold**";
    let update = doc
        .apply_edit(TextEdit::new(pos, pos + target.len(), replacement))
        .unwrap();

    assert!(update.shifted_blocks > 20);
    let full = MarkdownDocument::parse(doc.text());
    assert_eq!(doc.blocks(), full.blocks());
    assert_eq!(doc.spans(), full.spans());

    let fence_insert_pos = doc.text().find("## Section 2").unwrap();
    doc.apply_edit(TextEdit::new(
        fence_insert_pos,
        fence_insert_pos,
        "```markdown\n",
    ))
    .unwrap();
    let full_after_open = MarkdownDocument::parse(doc.text());
    assert_eq!(doc.blocks(), full_after_open.blocks());
    assert_eq!(doc.spans(), full_after_open.spans());

    let after_section_4 = doc.text().find("## Section 5").unwrap();
    doc.apply_edit(TextEdit::new(after_section_4, after_section_4, "```\n\n"))
        .unwrap();
    let full_after_close = MarkdownDocument::parse(doc.text());
    assert_eq!(doc.blocks(), full_after_close.blocks());
    assert_eq!(doc.spans(), full_after_close.spans());
}

#[test]
fn handles_currency_and_snake_case_without_false_positive_spans() {
    let text = "Price is $5 and $10, or $5/$10. Variable foo_bar_baz stays plain.";
    let doc = MarkdownDocument::parse(text);
    let spans = doc.spans();

    assert!(!spans.iter().any(|s| s.kind == MarkdownSpanKind::InlineMath));
    assert!(!spans.iter().any(|s| s.kind == MarkdownSpanKind::Emphasis));
}

#[test]
fn rejects_colon_only_table_delimiters_without_panicking() {
    for text in ["| A |\n| : |", "| A |\n| :: |", "| A | B |\n| : | --- |"] {
        let doc = MarkdownDocument::parse(text);
        let spans = doc.spans();
        assert!(
            !spans
                .iter()
                .any(|s| matches!(s.kind, MarkdownSpanKind::Table { .. })),
            "unexpected table span for {text:?}"
        );
    }
}

#[test]
fn incremental_realign_does_not_duplicate_blank_blocks_or_shift_lines() {
    let initial = "# A\n\ntext\n\n# B\n\nbody\n\n# C\n";
    let mut doc = MarkdownDocument::parse(initial);
    let pos = initial.find('A').unwrap();
    let update = doc.apply_edit(TextEdit::new(pos, pos + 1, "AA")).unwrap();

    let full = MarkdownDocument::parse(doc.text());
    assert_eq!(doc.blocks().len(), full.blocks().len());
    assert_eq!(doc.blocks(), full.blocks());
    assert!(update.shifted_blocks > 0);
}

#[test]
fn parses_link_and_image_destinations_with_apostrophes_and_titles() {
    let text = [
        "See [post](https://example.com/it's) and ![photo](https://example.com/it's.png).",
        "Titled: [titled](https://example.com/it's \"title\") and ![titled-img](https://example.com/it's.png \"title (1)\").",
        "Single: [single](https://example.com/a 'title') and ![single-img](https://example.com/a.png 'title (2)').",
        "Mixed: [nested](https://example.com/it's_(ok)) and [angle](<https://example.com/it's> \"title (3)\").",
        "Quotes: [inner](https://example.com/it's \"it's a (title)\") and [esc](https://example.com/it's 'it\\'s (ok)').",
        "Multiple: [first](https://example.com/it's) and [second](https://example.com/o'reilly 'book (v1)').",
        "Invalid: [dup](https://example.com/a \"one\" \"two\") and [unclosed](https://example.com/a \"bad\\\").",
    ]
    .join("\n");

    let doc = MarkdownDocument::parse(&text);
    let spans = doc.spans();

    let links: Vec<_> = spans
        .iter()
        .filter_map(|s| match &s.kind {
            MarkdownSpanKind::Link { url, title } => {
                Some((url.as_str(), title.as_deref(), slice_utf8(&text, s)))
            }
            _ => None,
        })
        .collect();

    assert_eq!(
        links,
        vec![
            (
                "https://example.com/it's",
                None,
                "[post](https://example.com/it's)".to_owned()
            ),
            (
                "https://example.com/it's",
                Some("title"),
                "[titled](https://example.com/it's \"title\")".to_owned()
            ),
            (
                "https://example.com/a",
                Some("title"),
                "[single](https://example.com/a 'title')".to_owned()
            ),
            (
                "https://example.com/it's_(ok)",
                None,
                "[nested](https://example.com/it's_(ok))".to_owned()
            ),
            (
                "https://example.com/it's",
                Some("title (3)"),
                "[angle](<https://example.com/it's> \"title (3)\")".to_owned()
            ),
            (
                "https://example.com/it's",
                Some("it's a (title)"),
                "[inner](https://example.com/it's \"it's a (title)\")".to_owned()
            ),
            (
                "https://example.com/it's",
                Some("it\\'s (ok)"),
                "[esc](https://example.com/it's 'it\\'s (ok)')".to_owned()
            ),
            (
                "https://example.com/it's",
                None,
                "[first](https://example.com/it's)".to_owned()
            ),
            (
                "https://example.com/o'reilly",
                Some("book (v1)"),
                "[second](https://example.com/o'reilly 'book (v1)')".to_owned()
            ),
        ]
    );

    let images: Vec<_> = spans
        .iter()
        .filter_map(|s| match &s.kind {
            MarkdownSpanKind::Image { url, alt, title } => Some((
                url.as_str(),
                alt.as_str(),
                title.as_deref(),
                slice_utf8(&text, s),
            )),
            _ => None,
        })
        .collect();

    assert_eq!(
        images,
        vec![
            (
                "https://example.com/it's.png",
                "photo",
                None,
                "![photo](https://example.com/it's.png)".to_owned()
            ),
            (
                "https://example.com/it's.png",
                "titled-img",
                Some("title (1)"),
                "![titled-img](https://example.com/it's.png \"title (1)\")".to_owned()
            ),
            (
                "https://example.com/a.png",
                "single-img",
                Some("title (2)"),
                "![single-img](https://example.com/a.png 'title (2)')".to_owned()
            ),
        ]
    );
}

#[test]
fn parses_link_and_image_titles_after_unicode_whitespace() {
    let text = [
        "[u1](https://example.com\u{3000}\"title )\")",
        "![u2](https://example.com\u{3000}\"title )\")",
        "[u3](https://example.com/it's\u{3000}\"title )\")",
        "[u4](\u{3000}<https://example.com/it's>\u{3000}'title )'\u{3000})",
    ]
    .join("\n");

    let doc = MarkdownDocument::parse(&text);
    let spans = doc.spans();

    let links: Vec<_> = spans
        .iter()
        .filter_map(|s| match &s.kind {
            MarkdownSpanKind::Link { url, title } => {
                Some((url.as_str(), title.as_deref(), slice_utf8(&text, s)))
            }
            _ => None,
        })
        .collect();

    assert_eq!(
        links,
        vec![
            (
                "https://example.com",
                Some("title )"),
                "[u1](https://example.com\u{3000}\"title )\")".to_owned()
            ),
            (
                "https://example.com/it's",
                Some("title )"),
                "[u3](https://example.com/it's\u{3000}\"title )\")".to_owned()
            ),
            (
                "https://example.com/it's",
                Some("title )"),
                "[u4](\u{3000}<https://example.com/it's>\u{3000}'title )'\u{3000})".to_owned()
            ),
        ]
    );

    let images: Vec<_> = spans
        .iter()
        .filter_map(|s| match &s.kind {
            MarkdownSpanKind::Image { url, alt, title } => Some((
                url.as_str(),
                alt.as_str(),
                title.as_deref(),
                slice_utf8(&text, s),
            )),
            _ => None,
        })
        .collect();

    assert_eq!(
        images,
        vec![(
            "https://example.com",
            "u2",
            Some("title )"),
            "![u2](https://example.com\u{3000}\"title )\")".to_owned()
        )]
    );
}

#[test]
fn bounds_10000_level_nested_markdown_links_and_adversarial_delimiters() {
    let depth = 10_000usize;
    let payload = format!("{}x{}", "[".repeat(depth), "](https://x)".repeat(depth));
    assert_eq!(payload.len(), 130_001);

    let parse_start = std::time::Instant::now();
    let mut doc = MarkdownDocument::parse(&payload);
    let parse_elapsed = parse_start.elapsed();

    assert_eq!(doc.text(), payload);
    assert!(
        parse_elapsed < std::time::Duration::from_millis(500),
        "10,000-level nested link parse took too long: {parse_elapsed:?}"
    );

    let spans = doc.spans();
    let link_count = spans
        .iter()
        .filter(|s| matches!(s.kind, MarkdownSpanKind::Link { .. }))
        .count();
    assert!(
        link_count <= 64,
        "link nesting must be bounded, got {link_count}"
    );
    for span in &spans {
        assert!(span.range.utf8.start <= span.range.utf8.end);
        assert!(span.range.utf8.end <= payload.len());
    }

    let edit_start = std::time::Instant::now();
    doc.apply_utf16_edit(depth, depth + 1, "y").unwrap();
    let edit_elapsed = edit_start.elapsed();
    assert!(
        edit_elapsed < std::time::Duration::from_millis(500),
        "10,000-level nested link edit took too long: {edit_elapsed:?}"
    );
    assert_eq!(
        doc.text(),
        format!("{}y{}", "[".repeat(depth), "](https://x)".repeat(depth))
    );

    let tail_edit_pos = doc.text().encode_utf16().count();
    doc.apply_utf16_edit(tail_edit_pos, tail_edit_pos, " **after**")
        .unwrap();
    assert!(
        doc.spans()
            .iter()
            .any(|s| s.kind == MarkdownSpanKind::Strong && slice_utf8(doc.text(), s) == "**after**")
    );

    let adversarial_inputs = [
        "[".repeat(130_000),
        format!("{}{}", "[a".repeat(20_000), "](https://x)".repeat(20_000)),
        "[a](x ".repeat(20_000),
        format!("[a]{}", "(".repeat(20_000)),
        "*a ".repeat(40_000),
        "_a ".repeat(40_000),
        "~~a ".repeat(30_000),
        "$a ".repeat(40_000),
        "<a ".repeat(40_000),
        "![".repeat(40_000),
    ];
    for adv in &adversarial_inputs {
        let t0 = std::time::Instant::now();
        let adv_doc = MarkdownDocument::parse(adv);
        let dt = t0.elapsed();
        assert_eq!(adv_doc.text().len(), adv.len());
        assert!(
            dt < std::time::Duration::from_millis(500),
            "adversarial input ({} bytes) took {dt:?}",
            adv.len()
        );
    }

    let normal_nested = "See [**bold** *em* `code` [inner](https://inner.test)](https://outer.test) and [![pic](https://img.test/a.png)](https://target.test).";
    let normal_doc = MarkdownDocument::parse(normal_nested);
    let normal_spans = normal_doc.spans();
    assert!(normal_spans.iter().any(|s| {
        s.kind
            == MarkdownSpanKind::Link {
                url: "https://outer.test".to_owned(),
                title: None,
            }
    }));
    assert!(normal_spans.iter().any(|s| {
        s.kind
            == MarkdownSpanKind::Link {
                url: "https://inner.test".to_owned(),
                title: None,
            }
    }));
    assert!(
        normal_spans
            .iter()
            .any(|s| s.kind == MarkdownSpanKind::Strong)
    );
    assert!(
        normal_spans
            .iter()
            .any(|s| s.kind == MarkdownSpanKind::Emphasis)
    );
    assert!(
        normal_spans
            .iter()
            .any(|s| s.kind == MarkdownSpanKind::InlineCode)
    );
    assert!(normal_spans.iter().any(|s| {
        matches!(s.kind, MarkdownSpanKind::Image { ref url, .. } if url == "https://img.test/a.png")
    }));
}
