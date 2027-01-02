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

//! Two-letter labels for a collapsed connection rail.
//!
//! The first two alphanumeric ASCII letters of a name collide as soon as
//! several connections share a prefix (`prod-users` / `prod-orders` both start
//! with `PR`, and IPv4 `host:port` entries like `10.0.1.15:6379` / `10.0.1.22:6379`
//! share both `10` and `63`). [`unique_monograms`] analyses shared prefixes and
//! endpoints across the whole list before greedily picking the first free
//! distinguishing candidate per name, keeping the rail tellable apart at a
//! glance. CJK names stay a single glyph.

use std::collections::{HashMap, HashSet};

struct NameStats {
    leading_counts: HashMap<String, usize>,
    host_counts: HashMap<String, usize>,
    ipv4_last_octet_counts: HashMap<String, usize>,
}

struct ParsedEndpoint<'a> {
    host: &'a str,
    octets: Vec<&'a str>,
    port: Option<&'a str>,
    is_ipv4: bool,
}

/// One label per name, unique within the list, in the same order.
///
/// Latin names prefer two uppercase ASCII letters; IPv4 / `host:port` entries
/// prefer distinguishing host-octet or port-suffix digits; shared-prefix
/// entries prefer distinguishing suffix segments; and a CJK name whose first
/// alphanumeric character is non-ASCII keeps a single glyph. An empty name
/// (or one with no alphanumeric characters) is `"?"`.
pub fn unique_monograms<'a, I>(names: I) -> Vec<String>
where
    I: IntoIterator<Item = &'a str>,
{
    let names: Vec<&str> = names.into_iter().collect();
    let stats = collect_stats(&names);
    let mut taken = HashSet::with_capacity(names.len());
    let mut out = Vec::with_capacity(names.len());
    for name in names {
        let label = assign(name, &stats, &taken);
        taken.insert(label.clone());
        out.push(label);
    }
    out
}

fn collect_stats(names: &[&str]) -> NameStats {
    let mut leading_counts = HashMap::new();
    let mut host_counts = HashMap::new();
    let mut ipv4_last_octet_counts = HashMap::new();
    for &name in names {
        if let Some(first) = split_segments(name).first() {
            *leading_counts.entry(first.to_ascii_lowercase()).or_insert(0) += 1;
        }
        if let Some(ep) = parse_endpoint(name) {
            *host_counts.entry(ep.host.to_ascii_lowercase()).or_insert(0) += 1;
            if ep.is_ipv4
                && let Some(last) = ep.octets.last()
            {
                *ipv4_last_octet_counts.entry((*last).to_string()).or_insert(0) += 1;
            }
        }
    }
    NameStats {
        leading_counts,
        host_counts,
        ipv4_last_octet_counts,
    }
}

fn split_segments(name: &str) -> Vec<&str> {
    name.split(['-', '_', ':', '.'])
        .filter(|segment| !segment.is_empty())
        .collect()
}

fn parse_endpoint(name: &str) -> Option<ParsedEndpoint<'_>> {
    let trimmed = name.trim();
    let (host, port) = if let Some(rest) = trimmed.strip_prefix('[')
        && let Some((host, after)) = rest.split_once("]:")
    {
        let port = (!after.is_empty() && after.chars().all(|c| c.is_ascii_digit())).then_some(after)?;
        (host, Some(port))
    } else if let Some((left, right)) = trimmed.rsplit_once(':')
        && !left.contains(':')
        && !right.is_empty()
        && right.len() <= 5
        && right.chars().all(|c| c.is_ascii_digit())
    {
        (left, Some(right))
    } else {
        (trimmed, None)
    };

    let dot_parts: Vec<&str> = host.split('.').collect();
    let is_ipv4 = dot_parts.len() == 4
        && dot_parts
            .iter()
            .all(|part| !part.is_empty() && part.len() <= 3 && part.chars().all(|c| c.is_ascii_digit()));
    if !is_ipv4 && (port.is_none() || host.is_empty()) {
        return None;
    }
    Some(ParsedEndpoint {
        host,
        octets: if is_ipv4 { dot_parts } else { Vec::new() },
        port,
        is_ipv4,
    })
}

fn assign(name: &str, stats: &NameStats, taken: &HashSet<String>) -> String {
    for candidate in candidates(name, stats) {
        if !taken.contains(&candidate) {
            return candidate;
        }
    }
    let first = first_mark(name);
    for n in 2u32..100 {
        let fallback = format!("{first}{n}");
        if !taken.contains(&fallback) {
            return fallback;
        }
    }
    format!("?{}", taken.len())
}

fn candidates(name: &str, stats: &NameStats) -> Vec<String> {
    let alnum: Vec<char> = name.chars().filter(|c| c.is_alphanumeric()).collect();
    if alnum.first().is_some_and(|c| !c.is_ascii()) {
        return cjk_candidates(&alnum);
    }

    if let Some(ep) = parse_endpoint(name) {
        if ep.is_ipv4 {
            return ipv4_candidates(&ep, stats);
        }
        if ep.port.is_some() {
            return domain_port_candidates(&ep, stats);
        }
    }

    let ascii: Vec<char> = alnum
        .iter()
        .copied()
        .filter(char::is_ascii)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    segment_candidates(name, &ascii, stats)
}

fn ipv4_candidates(ep: &ParsedEndpoint<'_>, stats: &NameStats) -> Vec<String> {
    let mut out = Vec::new();
    let shared_host = stats
        .host_counts
        .get(&ep.host.to_ascii_lowercase())
        .is_some_and(|&c| c > 1);
    let port_tail = ep.port.and_then(last_two_chars);
    let port_head = ep.port.and_then(pair_upper);

    if shared_host {
        push_unique(&mut out, port_tail.clone());
    }

    let last = ep.octets.last().copied().unwrap_or_default();
    let prev = ep
        .octets
        .get(ep.octets.len().saturating_sub(2))
        .copied()
        .unwrap_or_default();
    let shared_last_octet = stats.ipv4_last_octet_counts.get(last).is_some_and(|&c| c > 1);
    if (last.len() == 1 || shared_last_octet)
        && let (Some(p), Some(l)) = (prev.chars().last(), last.chars().last())
    {
        push_unique(&mut out, Some(format!("{p}{l}")));
    }
    push_unique(&mut out, last_two_chars(last));

    if !shared_host {
        push_unique(&mut out, port_tail);
    }
    for octet in ep.octets.iter().rev() {
        push_unique(&mut out, last_two_chars(octet));
    }
    push_unique(&mut out, port_head);
    if out.is_empty() {
        out.push("?".to_string());
    }
    out
}

fn domain_port_candidates(ep: &ParsedEndpoint<'_>, stats: &NameStats) -> Vec<String> {
    let mut out = Vec::new();
    let shared_host = stats
        .host_counts
        .get(&ep.host.to_ascii_lowercase())
        .is_some_and(|&c| c > 1);
    if shared_host && let Some(port) = ep.port {
        push_unique(&mut out, last_two_chars(port));
    }
    let ascii: Vec<char> = ep
        .host
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    for cand in segment_candidates(ep.host, &ascii, stats) {
        push_unique(&mut out, Some(cand));
    }
    if let Some(port) = ep.port {
        push_unique(&mut out, last_two_chars(port));
        push_unique(&mut out, pair_upper(port));
    }
    out
}

fn segment_candidates(name: &str, ascii: &[char], stats: &NameStats) -> Vec<String> {
    let mut out = Vec::new();
    let segments = split_segments(name);
    let shared_leading = segments.len() >= 2
        && segments
            .first()
            .and_then(|first| stats.leading_counts.get(&first.to_ascii_lowercase()))
            .is_some_and(|&c| c > 1);

    if shared_leading {
        for segment in segments[1..].iter().rev() {
            push_unique(&mut out, pair_upper(segment));
        }
        if let (Some(a), Some(b)) = (first_ascii_upper(segments[0]), first_ascii_upper(segments[1])) {
            push_unique(&mut out, Some(format!("{a}{b}")));
        }
        push_unique(&mut out, pair(ascii));
    } else {
        push_unique(&mut out, pair(ascii));
        for segment in segments.iter().rev() {
            push_unique(&mut out, pair_upper(segment));
        }
        if segments.len() >= 2
            && let (Some(a), Some(b)) = (first_ascii_upper(segments[0]), first_ascii_upper(segments[1]))
        {
            push_unique(&mut out, Some(format!("{a}{b}")));
        }
    }

    if ascii.len() >= 2 {
        push_unique(&mut out, Some(format!("{}{}", ascii[0], ascii[ascii.len() - 1])));
    }

    for skip in 1..ascii.len() {
        push_unique(&mut out, pair(&ascii[skip..]));
    }

    if out.is_empty() {
        out.push(first_mark(name).to_string());
    }
    out
}

fn pair_upper(segment: &str) -> Option<String> {
    let chars: Vec<char> = segment
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    pair(&chars)
}

fn first_ascii_upper(segment: &str) -> Option<char> {
    segment
        .chars()
        .find(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
}

fn last_two_chars(segment: &str) -> Option<String> {
    let chars: Vec<char> = segment
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    match chars.len() {
        0 => None,
        1 => Some(chars[0].to_string()),
        n => Some(format!("{}{}", chars[n - 2], chars[n - 1])),
    }
}

fn cjk_candidates(alnum: &[char]) -> Vec<String> {
    let mut out = Vec::new();
    for &c in alnum {
        if !c.is_ascii() {
            push_unique(&mut out, Some(c.to_string()));
        }
    }
    let ascii: Vec<char> = alnum
        .iter()
        .copied()
        .filter(char::is_ascii)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    push_unique(&mut out, pair(&ascii));
    if out.is_empty() {
        out.push("?".to_string());
    }
    out
}

fn pair(chars: &[char]) -> Option<String> {
    match chars {
        [a, b, ..] => Some(format!("{a}{b}")),
        [a] => Some(a.to_string()),
        [] => None,
    }
}

fn first_mark(name: &str) -> char {
    match name.chars().find(|c| c.is_alphanumeric()) {
        Some(c) if c.is_ascii() => c.to_ascii_uppercase(),
        Some(c) => c,
        None => '?',
    }
}

fn push_unique(out: &mut Vec<String>, candidate: Option<String>) {
    if let Some(candidate) = candidate
        && !candidate.is_empty()
        && !out.iter().any(|existing| existing == &candidate)
    {
        out.push(candidate);
    }
}

#[cfg(test)]
mod tests {
    use super::unique_monograms;
    use std::collections::HashSet;

    #[test]
    fn aliyun_family_does_not_collapse_to_al() {
        let names = [
            "aliyun-cluster",
            "aliyun-tls",
            "aliyun-tls-ssh",
            "aliyun-valkey",
            "localhost",
            "local-cluster",
            "redis-cloud",
            "redis3",
        ];
        assert_eq!(
            unique_monograms(names),
            ["CL", "TL", "SS", "VA", "LO", "LC", "RE", "R3"]
        );
    }

    #[test]
    fn shared_prefix_prefers_suffix_segments_over_prefix() {
        assert_eq!(unique_monograms(["prod-users", "prod-orders"]), ["US", "OR"]);
    }

    #[test]
    fn ipv4_and_host_port_use_distinguishing_segments() {
        assert_eq!(unique_monograms(["10.0.1.15:6379", "10.0.1.22:6379"]), ["15", "22"]);
        assert_eq!(unique_monograms(["10.0.1.5:6379", "10.0.2.5:6379"]), ["15", "25"]);
        assert_eq!(
            unique_monograms(["127.0.0.1:6379", "127.0.0.1:6380", "127.0.0.1:6381"]),
            ["79", "80", "81"]
        );
    }

    #[test]
    fn labels_in_one_list_are_unique() {
        let got = unique_monograms(["prod", "prod-2", "prod-3", "prod-replica"]);
        let set: HashSet<&String> = got.iter().collect();
        assert_eq!(set.len(), got.len());
    }

    #[test]
    fn cjk_uses_a_single_glyph() {
        assert_eq!(unique_monograms(["缓存", "中文"]), ["缓", "中"]);
    }

    #[test]
    fn empty_name_is_a_question_mark() {
        assert_eq!(unique_monograms([""]), ["?"]);
    }

    #[test]
    fn identical_names_still_differ() {
        let got = unique_monograms(["alpha", "alpha"]);
        assert_eq!(got.len(), 2);
        assert_ne!(got[0], got[1]);
    }

    #[test]
    fn latin_keeps_the_first_two_letters_when_they_are_free() {
        assert_eq!(unique_monograms(["upstash"]), ["UP"]);
    }
}
