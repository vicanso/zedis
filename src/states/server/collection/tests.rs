// Copyright 2026 Tree xie.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use super::{AUTO_CONTINUE_MIN_ROWS, COLLECTION_PAGE_SIZE, PagedCollection};
use bytes::Bytes;
use gpui::SharedString;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    key: &'static str,
    val: &'static str,
}

fn row(key: &'static str, val: &'static str) -> Row {
    Row { key, val }
}

fn row_key(r: &Row) -> Bytes {
    Bytes::copy_from_slice(r.key.as_bytes())
}

#[test]
fn scan_pages_deduplicate_repeated_and_optimistically_added_keys() {
    let mut page = PagedCollection::from_scan_page(
        vec![row("f1", "v1"), row("f2", "v2"), row("f1", "dup")],
        4,
        12,
        Some("f".into()),
        row_key,
    );
    assert_eq!(page.scan_cursor(), 12);
    assert!(!page.is_done());
    assert_eq!(page.loaded_len(), 2);
    assert!(page.contains_key(b"f1"));

    // Next SCAN page re-emits f2 across hash rehash alongside f3 and f4, ending at cursor 0.
    page.append_scan_page(
        vec![row("f2", "v2"), row("f3", "v3"), row("f4", "v4")],
        0,
        row_key,
        None,
    );
    assert!(page.is_done());
    assert_eq!(page.scan_cursor(), 0);
    assert_eq!(
        page.rows(),
        &[row("f1", "v1"), row("f2", "v2"), row("f3", "v3"), row("f4", "v4")]
    );
}

#[test]
fn range_pages_terminate_on_short_page_or_reaching_target_size() {
    // List allows duplicate items and terminates immediately when LRANGE returns fewer rows than page_limit.
    let short_list = PagedCollection::from_range_page(
        vec![row("item", "a"), row("item", "a")],
        150,
        COLLECTION_PAGE_SIZE,
        None,
    );
    assert!(short_list.is_done());
    assert_eq!(short_list.loaded_len(), 2);

    // Full page with higher server cardinality stays open until a short follow-up page arrives.
    let full_first: Vec<Row> = (0..COLLECTION_PAGE_SIZE).map(|_| row("dup", "x")).collect();
    let mut paged_list = PagedCollection::from_range_page(full_first, 150, COLLECTION_PAGE_SIZE, None);
    assert!(!paged_list.is_done());
    assert_eq!(paged_list.loaded_len(), COLLECTION_PAGE_SIZE);

    paged_list.append_range_page(vec![row("dup", "y")], COLLECTION_PAGE_SIZE, 150, None, None);
    assert!(paged_list.is_done());
    assert_eq!(paged_list.loaded_len(), COLLECTION_PAGE_SIZE + 1);
}

#[test]
fn stream_pages_deduplicate_entry_ids_and_terminate_on_empty_cursor_or_xlen() {
    let mut stream = PagedCollection::from_stream_page(
        vec![row("100-0", "a"), row("100-1", "b")],
        3,
        "100-1".to_string(),
        row_key,
    );
    assert!(!stream.is_done());
    assert_eq!(stream.stream_cursor(), "100-1");

    stream.append_stream_page(
        vec![row("100-1", "b"), row("100-2", "c")],
        "100-2".to_string(),
        row_key,
        None,
    );
    assert!(stream.is_done());
    assert_eq!(stream.loaded_len(), 3);
}

#[test]
fn client_side_filter_projects_indices_and_incrementally_extends_on_page_append() {
    let mut page = PagedCollection::from_scan_page(
        vec![row("alpha", "1"), row("beta", "2"), row("alpine", "3")],
        10,
        5,
        None,
        row_key,
    );
    assert!(!page.is_client_filtered());
    assert_eq!(page.visible_len(), 3);
    assert_eq!(page.real_index(1), Some(1));

    let al_pred = |r: &Row| r.key.starts_with("al");
    page.set_client_filter(Some("al".into()), Some(&al_pred));
    assert!(page.is_client_filtered());
    assert_eq!(page.loaded_len(), 3);
    assert_eq!(page.visible_len(), 2);
    assert_eq!(page.real_index(0), Some(0));
    assert_eq!(page.real_index(1), Some(2));
    assert_eq!(page.visible_row(1), Some(&row("alpine", "3")));

    // Appending a new page updates visible_indexes incrementally without dropping filter state.
    page.append_scan_page(vec![row("gamma", "4"), row("alps", "5")], 0, row_key, Some(&al_pred));
    assert!(page.is_done());
    assert_eq!(page.visible_len(), 3);
    assert_eq!(page.real_index(2), Some(4));
    assert_eq!(page.visible_row(2), Some(&row("alps", "5")));

    // Clearing with an empty keyword normalizes keyword to None and drops client projection.
    page.set_client_filter(Some(SharedString::default()), None);
    assert_eq!(page.keyword(), None);
    assert!(!page.is_client_filtered());
    assert_eq!(page.visible_len(), 5);
}

#[test]
fn needs_auto_continue_checks_visible_rows_against_threshold() {
    let rows: Vec<Row> = (0..60).map(|_| row("k", "v")).collect();
    let mut page = PagedCollection::from_range_page(rows, 200, 10, None);
    assert!(!page.is_done());
    assert_eq!(page.visible_len(), 60);
    // 60 visible rows >= AUTO_CONTINUE_MIN_ROWS -> no auto-continue even when not done.
    assert!(!page.needs_auto_continue(true));

    // When a client filter leaves only 1 match out of 60 loaded rows, auto-continue asks for more.
    let never = |r: &Row| r.val == "needle";
    page.reproject_filter(Some(&never));
    assert!(page.visible_len() < AUTO_CONTINUE_MIN_ROWS);
    assert!(page.needs_auto_continue(true));
    assert!(!page.needs_auto_continue(false));
}
