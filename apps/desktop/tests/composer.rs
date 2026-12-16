use anvil_desktop::drafts::{
    APP_DIR_ID, DRAFTS_FILE_NAME, DraftMap, clear_sent_draft, compact_drafts, decode_drafts,
    drafts_path_for_dirs, encode_drafts,
};
use rune::dirs::AppDirs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "anvil-composer-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[test]
fn draft_helpers_round_trip_compact_and_reject_corruption() {
    let temp = TempDir::new("helpers");
    let dirs = AppDirs::rooted(temp.path.clone(), APP_DIR_ID);
    assert_eq!(
        drafts_path_for_dirs(&dirs),
        temp.path
            .join("data")
            .join(APP_DIR_ID)
            .join(DRAFTS_FILE_NAME)
    );

    let compacted = compact_drafts([
        (
            "keep".to_owned(),
            " value \nwith\ttabs\\and unicode 日本語".to_owned(),
        ),
        ("empty".to_owned(), String::new()),
        ("spaces".to_owned(), "   \n\t ".to_owned()),
        (String::new(), "dropped".to_owned()),
    ]);
    assert_eq!(compacted.len(), 1);
    assert!(compacted.contains_key("keep"));

    let encoded = encode_drafts(&compacted);
    assert!(encoded.starts_with("ANVIL-DRAFTS-V1\n"));
    assert_eq!(decode_drafts(&encoded), compacted);

    for corrupt in [
        "",
        "{not json",
        "ANVIL-DRAFTS-V1\nmissing-tab",
        "ANVIL-DRAFTS-V1\nkey\tbad\\",
        "ANVIL-DRAFTS-V1\nkey\tvalue\textra",
        "ANVIL-DRAFTS-V1\n\tvalue",
        "OTHER\nkey\tvalue",
    ] {
        assert!(
            decode_drafts(corrupt).is_empty(),
            "corrupt payload must decode empty: {corrupt:?}"
        );
    }

    let mut drafts = DraftMap::from([("a".to_owned(), "sent text".to_owned())]);
    assert!(!clear_sent_draft(&mut drafts, "a", "different"));
    assert_eq!(drafts.get("a").map(String::as_str), Some("sent text"));
    assert!(clear_sent_draft(&mut drafts, "a", "  sent text  "));
    assert!(drafts.is_empty());
    assert!(!clear_sent_draft(&mut drafts, "missing", "sent text"));
}
