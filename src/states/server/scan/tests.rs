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

use std::time::Duration;

use ahash::AHashSet;
use gpui::SharedString;

use super::{
    FolderPageResult, FolderScanAction, FolderScanEnv, KeyQuerySpec, KeyScan, KeywordMatch, RootPageOutcome,
    RootPageResult, SCAN_FILTERED_MAX_PAGES,
};
use crate::states::{KeyType, QueryMode};

fn sample_keys(names: &[(&str, &str)]) -> Vec<(String, String, i64)> {
    names
        .iter()
        .map(|(k, t)| ((*k).to_string(), (*t).to_string(), -1))
        .collect()
}

fn sorted_loaded_names(scan: &KeyScan) -> Vec<String> {
    let mut names: Vec<String> = scan.keys().keys().map(|k| k.to_string()).collect();
    names.sort();
    names
}

#[test]
fn query_spec_escapes_globs_overrides_regex_and_caches_compiled_regex() {
    let sub = KeyQuerySpec::new("cache[v2]".into(), QueryMode::All, false, None);
    assert_eq!(sub.scan_pattern(), r"*cache\[v2\]*");
    assert_eq!(sub.effective_mode(), QueryMode::All);
    assert!(sub.compiled_regex().is_none());
    assert!(sub.is_filtered());
    assert!(sub.keyword_match().matches("cache[v2]:x"));
    assert!(!sub.keyword_match().matches("cache2:x"));

    let prefix = KeyQuerySpec::new("user[1]:".into(), QueryMode::Prefix, false, None);
    assert_eq!(prefix.scan_pattern(), r"user\[1\]:*");
    assert_eq!(prefix.effective_mode(), QueryMode::Prefix);
    assert!(matches!(prefix.keyword_match(), KeywordMatch::StartsWith(_)));
    assert!(prefix.keyword_match().matches("user[1]:42"));
    assert!(!prefix.keyword_match().matches("pre:user[1]:42"));

    for mode in [QueryMode::All, QueryMode::Prefix, QueryMode::Exact] {
        let regex = KeyQuerySpec::new("^zedis:fn:session".into(), mode, true, None);
        assert_eq!(regex.effective_mode(), QueryMode::All);
        assert_eq!(regex.scan_pattern(), "*");
        assert!(regex.regex_error().is_none());
        let compiled = regex.compiled_regex().expect("valid regex compiles");
        assert!(compiled.is_match("zedis:fn:session:1001"));
        assert!(!compiled.is_match("other:zedis:fn:session:1001"));
    }

    let invalid = KeyQuerySpec::new("user:(".into(), QueryMode::Prefix, true, None);
    assert!(invalid.compiled_regex().is_none());
    assert!(invalid.regex_error().is_some());
    assert!(matches!(invalid.keyword_match(), KeywordMatch::All));
}

#[test]
fn filtered_root_prefix_scan_caps_empty_pages_and_resumes_from_cursor() {
    let mut scan = KeyScan::default();
    scan.set_query_mode(QueryMode::Prefix);
    scan.start_root_scan("user:".into(), false);

    let first_req = scan.plan_root_page(100, 1, Some(10_000), 0);
    assert_eq!(first_req.pattern, "user:*");
    assert!(first_req.filtered);
    assert!(first_req.scan_arg.contains("match=user:*"));

    // Walk up through 15 empty pages without hitting cursor 0.
    let mut req = first_req;
    let mut final_outcome = None;
    for page_index in 0..SCAN_FILTERED_MAX_PAGES {
        req.page_index = page_index;
        let prev_scanned = scan.scanned_estimate();
        let outcome = scan
            .apply_root_page(
                &req,
                Ok(RootPageResult {
                    cursors: vec![42 + page_index as u64],
                    keys: Vec::new(),
                    elapsed: Duration::from_millis(2),
                    baseline_rtt: None,
                }),
            )
            .expect("matching epoch");
        assert!(
            scan.scanned_estimate() > prev_scanned,
            "empty filtered SCAN page {page_index} must still advance scanned_estimate"
        );
        if let Some(next_page) = outcome.next_page_index {
            req = scan.plan_root_page(100, 1, Some(10_000), next_page);
        } else {
            final_outcome = Some(outcome);
            break;
        }
    }

    assert!(scan.scanned_estimate() > 0);
    assert_eq!(scan.keys().len(), 0);

    let stopped = final_outcome.expect("must stop at page cap");
    assert_eq!(
        stopped,
        RootPageOutcome {
            finished: false,
            has_more_cursors: true,
            next_page_index: None,
            matched_exact_key: false,
            single_key: None,
        }
    );
    assert!(!scan.scanning());
    assert!(!scan.scan_completed());

    // Clicking "Load more" resumes on the same prefix query with the saved cursor.
    assert!(scan.begin_next_batch());
    let resumed_req = scan.plan_root_page(100, 1, Some(10_000), 0);
    assert_eq!(resumed_req.pattern, "user:*");
    assert_eq!(
        resumed_req.cursors,
        Some(vec![42 + (SCAN_FILTERED_MAX_PAGES - 1) as u64])
    );

    let resumed_outcome = scan
        .apply_root_page(
            &resumed_req,
            Ok(RootPageResult {
                cursors: vec![0],
                keys: sample_keys(&[("user:1", "string"), ("user:2", "hash")]),
                elapsed: Duration::from_millis(3),
                baseline_rtt: None,
            }),
        )
        .expect("matching epoch");
    assert!(resumed_outcome.finished);
    assert!(!resumed_outcome.has_more_cursors);
    assert!(scan.scan_completed());
    assert_eq!(sorted_loaded_names(&scan), vec!["user:1", "user:2"]);
}

#[test]
fn refresh_retains_rows_through_empty_pages_and_clears_if_batch_ends_empty() {
    let mut scan = KeyScan::default();
    scan.start_root_scan("user:".into(), false);
    let init_req = scan.plan_root_page(100, 1, Some(10_000), 0);
    scan.apply_root_page(
        &init_req,
        Ok(RootPageResult {
            cursors: vec![0],
            keys: sample_keys(&[("user:a", "string"), ("user:b", "hash")]),
            elapsed: Duration::from_millis(1),
            baseline_rtt: None,
        }),
    );
    let before_id = scan.key_tree_id().to_string();

    // Start filtered refresh keeping existing rows until either a match or batch end.
    scan.set_type_filter(Some(KeyType::Hash));
    scan.start_root_scan("user:".into(), true);
    let mut req = scan.plan_root_page(100, 1, Some(10_000), 0);

    for page_index in 0..(SCAN_FILTERED_MAX_PAGES - 1) {
        req.page_index = page_index;
        let outcome = scan
            .apply_root_page(
                &req,
                Ok(RootPageResult {
                    cursors: vec![99],
                    keys: Vec::new(),
                    elapsed: Duration::from_millis(1),
                    baseline_rtt: None,
                }),
            )
            .expect("active epoch");
        assert!(outcome.next_page_index.is_some());
        assert_eq!(sorted_loaded_names(&scan), vec!["user:a", "user:b"]);
        assert_eq!(scan.key_tree_id(), before_id);
        req = scan.plan_root_page(100, 1, Some(10_000), page_index + 1);
    }

    // Final allowed page still finds nothing: rows are now cleared and tree ID changes.
    let last_outcome = scan
        .apply_root_page(
            &req,
            Ok(RootPageResult {
                cursors: vec![99],
                keys: Vec::new(),
                elapsed: Duration::from_millis(1),
                baseline_rtt: None,
            }),
        )
        .expect("active epoch");
    assert_eq!(last_outcome.next_page_index, None);
    assert!(scan.keys().is_empty());
    assert_ne!(scan.key_tree_id(), before_id);
}

#[test]
fn stale_auto_refresh_is_dropped_when_type_filter_or_regex_changes_under_same_keyword() {
    let mut scan = KeyScan::default();
    scan.start_root_scan("session".into(), false);
    let req0 = scan.plan_root_page(100, 1, Some(10_000), 0);
    scan.apply_root_page(
        &req0,
        Ok(RootPageResult {
            cursors: vec![0],
            keys: sample_keys(&[("session:1", "string")]),
            elapsed: Duration::from_millis(1),
            baseline_rtt: None,
        }),
    );

    // Auto-refresh starts while keyword == "session", type_filter == None.
    let ar_before_type_change = scan.begin_auto_refresh(100, 1, Some(10_000));
    // User switches type filter while keyword remains "session".
    scan.set_type_filter(Some(KeyType::Hash));
    scan.start_root_scan("session".into(), false);
    let ar_result = scan.apply_auto_refresh(
        ar_before_type_change.epoch,
        false,
        true,
        sample_keys(&[("session:should_drop", "string")]),
        Duration::from_millis(2),
    );
    assert!(ar_result.is_none());
    assert!(scan.keys().is_empty());

    // Same guard for regex toggle under unchanged keyword.
    scan.set_type_filter(None);
    scan.start_root_scan("session".into(), false);
    let ar_before_regex_toggle = scan.begin_auto_refresh(100, 1, Some(10_000));
    scan.set_regex_mode(true);
    scan.start_root_scan("session".into(), false);
    assert!(
        scan.apply_auto_refresh(
            ar_before_regex_toggle.epoch,
            false,
            true,
            sample_keys(&[("session:2", "string")]),
            Duration::from_millis(2),
        )
        .is_none()
    );
}

#[test]
fn folder_scan_uses_canonical_ids_and_restores_global_completion_after_refresh() {
    let mut scan = KeyScan::default();
    scan.extend(vec![
        ("user:1".into(), "string".into(), -1),
        ("other:1".into(), "hash".into(), -1),
    ]);
    scan.set_scan_completed_for_test(true);

    let env = FolderScanEnv {
        separator: ":",
        key_scan_count: 100,
        slowlog_threshold_us: Some(10_000),
    };
    let action = scan.prepare_refresh_folder(&SharedString::from("user"), env);
    let FolderScanAction::StartScan(req) = action else {
        panic!("expected folder scan request");
    };
    assert_eq!(req.folder_id.as_ref(), "user");
    assert_eq!(req.pattern, "user:*");
    assert!(!scan.scan_completed());
    assert_eq!(sorted_loaded_names(&scan), vec!["other:1"]);

    let snap = scan.folder_scan_snapshot(":");
    assert!(snap.has_scanning());
    assert!(snap.is_folder_scanning("user"));

    let outcome = scan
        .apply_folder_page(
            &req,
            Ok(FolderPageResult {
                cursors: vec![0],
                keys: sample_keys(&[("user:2", "string")]),
                elapsed: Duration::from_millis(2),
            }),
            env,
        )
        .expect("matching epoch");
    assert!(outcome.finished);
    assert!(
        scan.scan_completed(),
        "global scan_completed restored once folder refresh finishes"
    );
    let snap_done = scan.folder_scan_snapshot(":");
    assert!(!snap_done.has_scanning());
    assert!(snap_done.is_folder_fully_loaded("user"));
    assert!(snap_done.is_folder_fully_loaded("user:sub"));
    assert!(!snap_done.is_folder_fully_loaded("user2"));
}

#[test]
fn expired_value_load_keeps_row_and_type_and_rename_moves_ttl() {
    let mut scan = KeyScan::default();
    scan.extend(vec![("order:1".into(), "hash".into(), 600)]);

    // TTL -2 / expired load preserves the key row and known Hash type in tree.
    let key = SharedString::from("order:1");
    assert_eq!(scan.note_key_selected(&key), KeyType::Hash);
    let changed = scan.note_value_loaded(&key, KeyType::Unknown, true, Some(-2), true);
    assert!(changed, "TTL chip updates from 10m to expired chip while key stays");
    assert_eq!(scan.key_type(&key), Some(KeyType::Hash));
    assert!(scan.keys().contains_key(&key));

    // Rename transfers both type and TTL atomically.
    scan.apply_tree_ttl(&key, 300, true);
    let renamed = SharedString::from("order:2");
    scan.rename_key(&key, renamed.clone());
    assert!(!scan.keys().contains_key(&key));
    assert_eq!(scan.key_type(&renamed), Some(KeyType::Hash));
    assert_eq!(scan.key_ttls().get(&renamed), Some(&300));
    assert_eq!(scan.key_ttls().get(&key), None);
}

#[test]
fn take_expanded_refresh_folders_filters_closed_ancestors_using_canonical_ids() {
    let mut scan = KeyScan::default();
    scan.seed_loaded_folders_for_test(vec![
        "open:sub".into(),
        "closed".into(),
        "collapsed_parent:child".into(),
    ]);
    scan.start_root_scan(SharedString::default(), true);
    assert_eq!(scan.loaded_folder_count_for_test(), 0);
    assert_eq!(scan.refresh_folder_count_for_test(), 3);

    let expanded: AHashSet<SharedString> = ["open".into(), "open:sub".into(), "collapsed_parent:child".into()]
        .into_iter()
        .collect();
    let reload = scan.take_expanded_refresh_folders(&expanded, ":", 5);
    assert_eq!(reload, vec![SharedString::from("open:sub")]);
}

#[test]
fn auto_refresh_applies_diff_only_on_complete_rounds_and_matching_chips() {
    let mut scan = KeyScan::default();
    scan.extend(vec![
        ("a".into(), "string".into(), 600),
        ("b".into(), "string".into(), 600),
        ("d".into(), "string".into(), 30),
    ]);

    let incomplete_req = scan.begin_auto_refresh(100, 1, Some(10_000));
    let incomplete_outcome = scan
        .apply_auto_refresh(
            incomplete_req.epoch,
            false,
            false,
            sample_keys(&[("a", "string"), ("c", "string")]),
            Duration::from_millis(1),
        )
        .expect("matching epoch");
    assert!(
        incomplete_outcome.removed.is_empty(),
        "sample must not remove unseen keys"
    );
    assert!(scan.keys().contains_key("b"));
    assert!(scan.keys().contains_key("c"));

    // Complete round removes `d` (`b` is absent too when omitted), adds nothing if already present,
    // and updates TTL only when the formatted chip changes.
    let complete_req = scan.begin_auto_refresh(100, 1, Some(10_000));
    let complete_outcome = scan
        .apply_auto_refresh(
            complete_req.epoch,
            true,
            true,
            vec![
                ("a".to_string(), "string".to_string(), 540), // 10m -> 9m changes chip
                ("b".to_string(), "string".to_string(), 630), // 10m -> 10m keeps 600s
                ("c".to_string(), "string".to_string(), 30),
            ],
            Duration::from_millis(1),
        )
        .expect("matching epoch");
    assert_eq!(complete_outcome.removed, vec![SharedString::from("d")]);
    assert!(complete_outcome.has_changes);
    assert_eq!(scan.key_ttls().get("a"), Some(&540));
    assert_eq!(
        scan.key_ttls().get("b"),
        Some(&600),
        "same 10m chip leaves 600s untouched"
    );
}

#[test]
fn unknown_keys_at_level_seeks_only_direct_children_in_canonical_folder() {
    let mut scan = KeyScan::default();
    scan.extend(vec![
        ("alpha:1".into(), "".into(), -1),
        ("user:1".into(), "".into(), -1),
        ("user:2".into(), "string".into(), -1),
        ("user:3".into(), "none".into(), -1),
        ("user:nested:9".into(), "".into(), -1),
        ("zebra:1".into(), "".into(), -1),
    ]);

    let hits = scan.unknown_keys_at_level(Some(&SharedString::from("user")), ":");
    assert_eq!(hits, vec![SharedString::from("user:1"), SharedString::from("user:3")]);
}

#[test]
fn folder_scan_completion_and_error_do_not_clobber_active_root_scan() {
    let mut scan = KeyScan::default();
    scan.extend(vec![("user:1".into(), "string".into(), -1)]);
    scan.seed_loaded_folders_for_test(vec!["user".into()]);
    // Start a root refresh (`keep_rows = true`, preserving `refresh_folders`).
    scan.start_root_scan(SharedString::default(), true);
    assert!(scan.scanning());
    assert!(scan.supersede_pending_for_test());
    assert_eq!(scan.refresh_folder_count_for_test(), 1);

    let env = FolderScanEnv {
        separator: ":",
        key_scan_count: 100,
        slowlog_threshold_us: Some(10_000),
    };

    // An error on a concurrent folder scan only drops that folder from `scanning_folders`.
    let FolderScanAction::StartScan(err_req) = scan.begin_folder_scan("alpha".into(), env) else {
        panic!("expected folder scan start");
    };
    let err_outcome = scan.apply_folder_page(&err_req, Err(()), env).expect("matching epoch");
    assert!(err_outcome.finished);
    assert!(scan.scanning(), "root scan stays active after folder error");
    assert!(scan.supersede_pending_for_test(), "refresh rows stay pending");
    assert_eq!(scan.refresh_folder_count_for_test(), 1);
    assert!(!scan.folder_scan_snapshot(":").is_folder_scanning("alpha"));

    // Completing another concurrent folder scan also leaves root `scanning` intact.
    let FolderScanAction::StartScan(ok_req) = scan.begin_folder_scan("cart".into(), env) else {
        panic!("expected folder scan start");
    };
    let ok_outcome = scan
        .apply_folder_page(
            &ok_req,
            Ok(FolderPageResult {
                cursors: vec![0],
                keys: sample_keys(&[("cart:1", "hash")]),
                elapsed: Duration::from_millis(2),
            }),
            env,
        )
        .expect("matching epoch");
    assert!(ok_outcome.finished);
    assert!(scan.scanning(), "root scan stays active after folder completion");
    let snap = scan.folder_scan_snapshot(":");
    assert!(!snap.is_folder_scanning("cart"));
    assert!(snap.is_folder_fully_loaded("cart"));
}

#[test]
fn take_expanded_refresh_folders_preserves_folders_in_prefix_mode() {
    let mut scan = KeyScan::default();
    scan.set_query_mode(QueryMode::Prefix);
    scan.seed_loaded_folders_for_test(vec!["user:active".into(), "user:closed".into()]);
    scan.start_root_scan("user:".into(), true);
    let root_req = scan.plan_root_page(100, 1, Some(10_000), 0);
    scan.apply_root_page(
        &root_req,
        Ok(RootPageResult {
            cursors: vec![5],
            keys: sample_keys(&[("user:active:1", "string")]),
            elapsed: Duration::from_millis(1),
            baseline_rtt: None,
        }),
    );
    assert!(!scan.scan_completed());

    let expanded: AHashSet<SharedString> = ["user".into(), "user:active".into()].into_iter().collect();
    let reload = scan.take_expanded_refresh_folders(&expanded, ":", 5);
    assert_eq!(reload, vec![SharedString::from("user:active")]);
}
