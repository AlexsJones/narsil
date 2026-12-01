//! What the activity visualiser in the TUI panel shows: the calls narsil made to the model and through
//! its tools, by channel, counted into time buckets from the recorded spans.

use serde::{Deserialize, Serialize};

/// The channels, in the order they are shown.
pub const LANES: [&str; 5] = ["provider", "files", "shell", "vault", "mcp"];

/// Which channel a recorded span belongs to, if any. `vault` is what the
/// span recorded about a file tool or command reaching into the vault.
pub fn lane_of(kind: &str, what: &str, vault: bool) -> Option<usize> {
    match (kind, what) {
        ("model_call", _) => Some(0),
        ("tool_call", w) if vault || w.starts_with("vault_") => Some(3),
        ("tool_call", "read_file" | "write_file" | "edit_file" | "list_dir" | "glob" | "grep") => Some(1),
        ("tool_call", "bash") => Some(2),
        ("tool_call", w) if w.starts_with("mcp__") => Some(4),
        _ => None,
    }
}

/// One call, for counting: its channel, when it started, and when it ended
/// (None while it is still going).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Call {
    pub lane: usize,
    pub start_ms: i64,
    pub end_ms: Option<i64>,
}

/// One channel's buckets, oldest first.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Lane {
    pub name: String,
    /// Calls started in each bucket.
    pub starts: Vec<u32>,
    /// Time spent in calls during each bucket, summed over calls at once.
    pub busy_ms: Vec<u64>,
    /// Calls going on now.
    pub running: u32,
}

/// Every channel over the same buckets, which end at `now_ms`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub now_ms: i64,
    pub bucket_ms: i64,
    pub lanes: Vec<Lane>,
}

/// Count `calls` into `buckets` buckets of `bucket_ms`, the last of which ends at `now_ms`.
pub fn bucket(calls: &[Call], now_ms: i64, bucket_ms: i64, buckets: usize) -> Snapshot {
    let bucket_ms = bucket_ms.max(1);
    let since = now_ms - bucket_ms * buckets as i64;
    let mut lanes: Vec<Lane> = LANES
        .iter()
        .map(|name| Lane { name: name.to_string(), starts: vec![0; buckets], busy_ms: vec![0; buckets], running: 0 })
        .collect();
    for c in calls {
        let Some(lane) = lanes.get_mut(c.lane) else { continue };
        if c.end_ms.is_none() {
            lane.running += 1;
        }
        if (since..now_ms).contains(&c.start_ms) {
            lane.starts[((c.start_ms - since) / bucket_ms) as usize] += 1;
        }
        let (from, to) = (c.start_ms.max(since), c.end_ms.unwrap_or(now_ms).min(now_ms));
        if to <= from {
            continue;
        }
        let first = ((from - since) / bucket_ms) as usize;
        let last = (((to - 1 - since) / bucket_ms) as usize).min(buckets.saturating_sub(1));
        for (i, busy) in lane.busy_ms.iter_mut().enumerate().take(last + 1).skip(first) {
            let (b0, b1) = (since + i as i64 * bucket_ms, since + (i as i64 + 1) * bucket_ms);
            *busy += (to.min(b1) - from.max(b0)).max(0) as u64;
        }
    }
    Snapshot { now_ms, bucket_ms, lanes }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_call_is_put_in_its_channel() {
        assert_eq!(lane_of("model_call", "claude-x", false), Some(0));
        assert_eq!(lane_of("tool_call", "read_file", false), Some(1));
        assert_eq!(lane_of("tool_call", "read_file", true), Some(3), "a file tool reaching into the vault is the vault's");
        assert_eq!(lane_of("tool_call", "bash", false), Some(2));
        assert_eq!(lane_of("tool_call", "bash", true), Some(3));
        assert_eq!(lane_of("tool_call", "vault_search", false), Some(3));
        assert_eq!(lane_of("tool_call", "mcp__notion__notion-search", false), Some(4));
        assert_eq!(lane_of("tool_call", "work_plan", false), None);
        assert_eq!(lane_of("session_run", "", false), None);
    }

    #[test]
    fn calls_are_counted_where_they_start_and_timed_where_they_ran() {
        let call = |lane, start_ms, end_ms| Call { lane, start_ms, end_ms };
        // Ten buckets of a second, the last ending at 10 s.
        let calls = [
            call(0, 2_500, Some(4_500)), // two seconds across three buckets
            call(1, 9_900, None),        // still going
            call(2, -5_000, Some(500)),  // began before the window, ran into it
            call(1, 11_000, None),       // after now: not counted
            call(9, 3_000, Some(3_100)), // no such channel
        ];
        let s = bucket(&calls, 10_000, 1_000, 10);
        assert_eq!(s.lanes.len(), LANES.len());
        let provider = &s.lanes[0];
        assert_eq!(provider.starts, vec![0, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(provider.busy_ms, vec![0, 0, 500, 1000, 500, 0, 0, 0, 0, 0]);
        assert_eq!(provider.running, 0);
        let files = &s.lanes[1];
        assert_eq!(files.starts[9], 1);
        assert_eq!(files.busy_ms[9], 100, "a call going on counts up to now");
        assert_eq!(files.running, 2);
        let shell = &s.lanes[2];
        assert_eq!(shell.starts.iter().sum::<u32>(), 0, "it started before the window");
        assert_eq!(shell.busy_ms[0], 500);
    }
}
