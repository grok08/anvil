use std::borrow::Cow;

use anvil_client::protocol::events::{SourceKind, SourceRecord};
use anvil_client::{
    CITATION_DESTINATION_PREFIX, linkify_valid_citations, parse_canonical_source_id,
    parse_citation_destination, resolve_citation_destination,
};

fn source(id: u32, url: &str, title: &str) -> SourceRecord {
    SourceRecord {
        id,
        url: url.to_owned(),
        title: title.to_owned(),
        domain: "example.com".to_owned(),
        published_at: Some("2026-12-17".to_owned()),
        snippet: format!("Snippet for source {id}"),
        extracted_chars: 1200,
        kind: SourceKind::Web,
    }
}

fn sample_sources() -> Vec<SourceRecord> {
    vec![
        source(1, "https://bun.com/blog/bun-v1.4", "Bun 1.4"),
        source(2, "https://tc39.es/ecma262/2026/", "ECMAScript 2026"),
        source(3, "https://bun.com/blog/bun-v1.4", "Bun 1.4 duplicate URL"),
        source(10, "https://example.com/ten", "Source ten"),
        source(1000, "https://example.com/thousand", "Source thousand"),
    ]
}

#[test]
fn adjacent_citations_rewrite_independently_and_preserve_raw_answer() {
    let sources = sample_sources();
    let raw = String::from("Bun shipped fast [1][2].\n");
    let before = raw.clone();

    let linked = linkify_valid_citations(&raw, &sources);

    assert_eq!(raw, before, "linkification must not mutate the raw answer");
    assert!(matches!(linked, Cow::Owned(_)));
    assert_eq!(
        linked.as_ref(),
        "Bun shipped fast [1](anvil-cite:1)[2](anvil-cite:2).\n"
    );
    assert_eq!(CITATION_DESTINATION_PREFIX, "anvil-cite:");
    assert!(
        !linked.contains("https://"),
        "local links carry no real URL"
    );

    let again = linkify_valid_citations(&linked, &sources);
    assert!(matches!(again, Cow::Borrowed(_)));
    assert_eq!(again.as_ref(), linked.as_ref());
}

#[test]
fn duplicate_urls_map_by_numeric_id_not_url() {
    let shared_url = "https://bun.com/blog/bun-v1.4";
    let sources = vec![
        source(1, shared_url, "Bun 1.4 first entry"),
        source(3, shared_url, "Bun 1.4 second entry"),
    ];
    let raw = "Both [1] and [3], but not [2].";

    let linked = linkify_valid_citations(raw, &sources);

    assert_eq!(
        linked.as_ref(),
        "Both [1](anvil-cite:1) and [3](anvil-cite:3), but not [2]."
    );
    assert!(!linked.contains(shared_url));

    let first = resolve_citation_destination("anvil-cite:1", &sources).expect("id 1 resolves");
    let second = resolve_citation_destination("anvil-cite:3", &sources).expect("id 3 resolves");
    assert_eq!(first.id, 1);
    assert_eq!(first.title, "Bun 1.4 first entry");
    assert_eq!(second.id, 3);
    assert_eq!(second.title, "Bun 1.4 second entry");
    assert_eq!(first.url, second.url);
}

#[test]
fn unknown_and_noncanonical_markers_stay_literal() {
    let sources = sample_sources();
    let raw = [
        "Known [1] [10] [1000].",
        "Unknown [99] [4294967296].",
        "Noncanonical [0] [01] [001] [+1] [-1] [ 1 ] [1.0] [1e0] [١] [] [abc].",
    ]
    .join("\n");
    let expected = [
        "Known [1](anvil-cite:1) [10](anvil-cite:10) [1000](anvil-cite:1000).",
        "Unknown [99] [4294967296].",
        "Noncanonical [0] [01] [001] [+1] [-1] [ 1 ] [1.0] [1e0] [١] [] [abc].",
    ]
    .join("\n");

    assert_eq!(linkify_valid_citations(&raw, &sources).as_ref(), expected);

    for (text, expected_id) in [
        ("1", Some(1)),
        ("42", Some(42)),
        ("4294967295", Some(u32::MAX)),
        ("0", None),
        ("01", None),
        ("+1", None),
        ("-1", None),
        (" 1", None),
        ("1 ", None),
        ("", None),
        ("1a", None),
        ("١", None),
        ("4294967296", None),
    ] {
        assert_eq!(
            parse_canonical_source_id(text),
            expected_id,
            "canonical ID {text:?}"
        );
    }
    assert_eq!(parse_citation_destination("anvil-cite:2"), Some(2));
    for invalid in [
        "anvil-cite:0",
        "anvil-cite:02",
        "anvil-cite:+2",
        "anvil-cite:-2",
        "anvil-cite: 2",
        "anvil-cite:2 ",
        "anvil-cite:",
        "anvil-cite:2?x=1",
        "ANVIL-CITE:2",
        "https://example.com/2",
    ] {
        assert_eq!(
            parse_citation_destination(invalid),
            None,
            "invalid destination {invalid:?}"
        );
    }
}

#[test]
fn identifiers_and_array_indexing_stay_literal() {
    let sources = sample_sources();
    let raw = "items[1], arr[1], value[2], $[1], call()[1], _private[1], item_1[1], but [1] and [2] link.";

    let linked = linkify_valid_citations(raw, &sources);

    assert_eq!(
        linked.as_ref(),
        "items[1], arr[1], value[2], $[1], call()[1], _private[1], item_1[1], but [1](anvil-cite:1) and [2](anvil-cite:2) link."
    );
}

#[test]
fn backslash_escaped_markers_stay_literal() {
    let sources = sample_sources();
    let raw = r"Escaped \[1], \[2] and escaped slash \\[1], triple \\\[2], plus [1].";
    let expected = r"Escaped \[1], \[2] and escaped slash \\[1](anvil-cite:1), triple \\\[2], plus [1](anvil-cite:1).";

    assert_eq!(linkify_valid_citations(raw, &sources).as_ref(), expected);
}

#[test]
fn fenced_code_blocks_are_protected() {
    let sources = sample_sources();
    let raw = [
        "Before [1].",
        "```ts",
        "const first = list[1];",
        "const cite = \"[2]\";",
        "```",
        "Between [2].",
        "~~~md",
        "[1]",
        "~~~",
        "After [1] [2].",
        "````md",
        "```",
        "[1]",
        "```",
        "````",
        "Final [1].",
    ]
    .join("\n");
    let expected = [
        "Before [1](anvil-cite:1).",
        "```ts",
        "const first = list[1];",
        "const cite = \"[2]\";",
        "```",
        "Between [2](anvil-cite:2).",
        "~~~md",
        "[1]",
        "~~~",
        "After [1](anvil-cite:1) [2](anvil-cite:2).",
        "````md",
        "```",
        "[1]",
        "```",
        "````",
        "Final [1](anvil-cite:1).",
    ]
    .join("\n");

    assert_eq!(linkify_valid_citations(&raw, &sources).as_ref(), expected);
}

#[test]
fn inline_code_spans_are_protected() {
    let sources = sample_sources();
    let raw = "Keep `arr[1]` and `[1]` and ``[2] `code` [1]`` literal; cite [1] and [2].";
    let expected = "Keep `arr[1]` and `[1]` and ``[2] `code` [1]`` literal; cite [1](anvil-cite:1) and [2](anvil-cite:2).";

    assert_eq!(linkify_valid_citations(raw, &sources).as_ref(), expected);
    assert_eq!(
        linkify_valid_citations("Unclosed `code [1]", &sources).as_ref(),
        "Unclosed `code [1]"
    );
}

#[test]
fn partial_markers_convert_only_after_split_chunks_complete() {
    let sources = sample_sources();
    let mut raw = String::new();
    let mut outputs = Vec::new();
    for chunk in ["See [", "1", "] and [2", "] now."] {
        raw.push_str(chunk);
        outputs.push(linkify_valid_citations(&raw, &sources).into_owned());
    }

    assert_eq!(raw, "See [1] and [2] now.");
    assert_eq!(outputs[0], "See [");
    assert_eq!(outputs[1], "See [1");
    assert_eq!(outputs[2], "See [1](anvil-cite:1) and [2");
    assert_eq!(
        outputs[3],
        "See [1](anvil-cite:1) and [2](anvil-cite:2) now."
    );

    let mut indexed = String::new();
    for chunk in ["items[", "1", "]", " [", "1", "]"] {
        indexed.push_str(chunk);
        if indexed == "items[1]" {
            assert_eq!(
                linkify_valid_citations(&indexed, &sources).as_ref(),
                "items[1]"
            );
        }
    }
    assert_eq!(
        linkify_valid_citations(&indexed, &sources).as_ref(),
        "items[1] [1](anvil-cite:1)"
    );
    assert_eq!(
        linkify_valid_citations("See [1", &sources).as_ref(),
        "See [1"
    );
    assert_eq!(
        linkify_valid_citations("See [1]", &sources).as_ref(),
        "See [1](anvil-cite:1)"
    );
    assert_eq!(
        linkify_valid_citations("See [1](https://example.com)", &sources).as_ref(),
        "See [1](https://example.com)"
    );
}

#[test]
fn existing_markdown_links_are_untouched() {
    let sources = sample_sources();
    let raw = "Existing [1](https://example.com) and [2](https://tc39.es/ecma262/2026/ \"title\") and [1](anvil-cite:1) and ![1](image.png); new [1].";

    let linked = linkify_valid_citations(raw, &sources);

    assert_eq!(
        linked.as_ref(),
        "Existing [1](https://example.com) and [2](https://tc39.es/ecma262/2026/ \"title\") and [1](anvil-cite:1) and ![1](image.png); new [1](anvil-cite:1)."
    );
}

#[test]
fn markers_inside_existing_link_labels_destinations_and_titles_stay_unchanged() {
    let sources = sample_sources();
    let raw = String::from(
        r#"Docs [site](https://example.com/path/[1]) and [guide](https://example.com/a?ref=[2] "title [1] (draft)") plus ![diagram [1]](https://example.com/img[1].png) and [wiki](<https://example.com/[2](x)>) but new [1]."#,
    );
    let before = raw.clone();
    let expected = r#"Docs [site](https://example.com/path/[1]) and [guide](https://example.com/a?ref=[2] "title [1] (draft)") plus ![diagram [1]](https://example.com/img[1].png) and [wiki](<https://example.com/[2](x)>) but new [1](anvil-cite:1)."#;

    let linked = linkify_valid_citations(&raw, &sources);

    assert_eq!(linked.as_ref(), expected);
    assert_eq!(
        raw, before,
        "existing link syntax must stay byte-for-byte unchanged"
    );
}

#[test]
fn click_time_recheck_uses_current_turn_source_map_and_rejects_forged_destinations() {
    let turn_a = vec![
        source(1, "https://a.example/one", "Turn A One"),
        source(2, "https://a.example/two", "Turn A Two"),
    ];
    let turn_b = vec![source(1, "https://b.example/one", "Turn B One")];

    let linked_from_a = linkify_valid_citations("See [1] [2] [3] [01].", &turn_a);
    assert_eq!(
        linked_from_a.as_ref(),
        "See [1](anvil-cite:1) [2](anvil-cite:2) [3] [01]."
    );

    let present = resolve_citation_destination("anvil-cite:1", &turn_a).expect("present id");
    assert_eq!(present.id, 1);
    assert_eq!(present.url, "https://a.example/one");
    assert_eq!(
        resolve_citation_destination("anvil-cite:2", &turn_a)
            .expect("second id")
            .id,
        2
    );

    // Turn change: id 1 now points at the new turn's source, and stale id 2 is gone.
    let replaced = resolve_citation_destination("anvil-cite:1", &turn_b).expect("turn B id");
    assert_eq!(replaced.id, 1);
    assert_eq!(replaced.url, "https://b.example/one");
    assert_eq!(replaced.title, "Turn B One");
    assert!(resolve_citation_destination("anvil-cite:2", &turn_b).is_none());
    assert!(resolve_citation_destination("anvil-cite:1", &[]).is_none());

    for forged in [
        "anvil-cite:3",
        "anvil-cite:99",
        "anvil-cite:0",
        "anvil-cite:01",
        "anvil-cite:+1",
        "anvil-cite:-1",
        "anvil-cite: 1",
        "anvil-cite:1 ",
        "anvil-cite:1?source=2",
        "anvil-cite:1#fragment",
        "anvil-cite:",
        "anvil-cite:4294967296",
        "ANVIL-CITE:1",
        "https://a.example/one",
        "javascript:alert(1)",
    ] {
        assert!(
            resolve_citation_destination(forged, &turn_a).is_none(),
            "forged destination {forged:?} must be rejected"
        );
    }
}

#[test]
fn empty_or_unchanged_input_borrows_without_sources() {
    assert!(matches!(
        linkify_valid_citations("[1] text", &[]),
        Cow::Borrowed("[1] text")
    ));
    let sources = sample_sources();
    assert!(matches!(
        linkify_valid_citations("Plain answer without markers.", &sources),
        Cow::Borrowed("Plain answer without markers.")
    ));
    assert!(matches!(
        linkify_valid_citations("", &sources),
        Cow::Borrowed("")
    ));
}
