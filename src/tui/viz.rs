//! The activity visualiser at the foot of the objectives panel: what narsil
//! is doing across its channels (the model provider, files, the shell, the
//! Obsidian vault, MCP servers). On top, an analyser in the manner of Winamp:
//! a band of bars per channel, the centre bar the present second and the outer
//! ones the seconds before, rising at once and falling back under their peak
//! caps, over a slow wave that keeps it breathing when nothing happens. Below,
//! a strip per channel in the manner of GitHub's contribution graph: calls in
//! each of the last minutes.

use std::time::{Duration, Instant};

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::activity::{Lane, Snapshot};
use crate::proto::Command;

/// The most bars a channel has. The centre one is now; each step out is a second earlier.
pub const BARS: usize = 7;

/// Rows the analyser has, and the most it takes when the panel has nothing else.
pub const ROWS: usize = 4;
pub const ROWS_ALONE: usize = 8;

/// How much of the recent past the analyser asks for, in one-second buckets,
/// and how much history the strips ask for, in one-minute buckets.
const LIVE_MS: i64 = 12_000;
const LIVE_BUCKETS: usize = 12;
const LIVE_EVERY: Duration = Duration::from_millis(400);
const HISTORY_MS: i64 = 3_600_000;
const HISTORY_BUCKETS: usize = 60;
const HISTORY_EVERY: Duration = Duration::from_secs(5);
/// After the daemon could not answer (an older one), ask again only now and then.
const AFTER_ERROR: Duration = Duration::from_secs(10);

/// How fast bars and peak caps fall, per tick (a tenth of a second), and how
/// long a cap stays put first.
const FALL: f32 = 0.08;
const PEAK_FALL: f32 = 0.04;
const PEAK_HOLD: u8 = 6;

/// What the channels are called under their bands: roomy and tight.
const NAMES: [&str; 5] = ["model", "files", "shell", "vault", "mcp"];
const SHORT: [&str; 5] = ["llm", "fs", "sh", "vlt", "mcp"];

/// Each channel's colour, in the order of `activity::LANES`.
pub fn lane_colour(lane: usize) -> Color {
    match lane {
        0 => Color::Cyan,
        1 => Color::Green,
        2 => Color::Yellow,
        3 => super::render::VAULT,
        _ => Color::Magenta,
    }
}

pub struct Viz {
    live: Option<Snapshot>,
    history: Option<Snapshot>,
    /// What went wrong asking the daemon, if the last answer was an error.
    error: Option<String>,
    live_asked: Option<Instant>,
    live_waiting: bool,
    history_asked: Option<Instant>,
    history_waiting: bool,
    bars: Vec<[f32; BARS]>,
    peaks: Vec<[(f32, u8); BARS]>,
    tick: u64,
}

impl Viz {
    pub fn new() -> Viz {
        let lanes = crate::activity::LANES.len();
        Viz {
            live: None,
            history: None,
            error: None,
            live_asked: None,
            live_waiting: false,
            history_asked: None,
            history_waiting: false,
            bars: vec![[0.0; BARS]; lanes],
            peaks: vec![[(0.0, 0); BARS]; lanes],
            tick: 0,
        }
    }

    /// What to ask the daemon now, if anything: `true` marks the live question.
    /// Neither is asked again while its answer is still to come.
    pub fn due(&mut self) -> Vec<(bool, Command)> {
        let (live_every, history_every) = if self.error.is_some() { (AFTER_ERROR, AFTER_ERROR) } else { (LIVE_EVERY, HISTORY_EVERY) };
        let mut out = Vec::new();
        if !self.live_waiting && self.live_asked.is_none_or(|t| t.elapsed() >= live_every) {
            self.live_waiting = true;
            self.live_asked = Some(Instant::now());
            out.push((true, Command::Activity { span_ms: LIVE_MS, buckets: LIVE_BUCKETS }));
        }
        if !self.history_waiting && self.history_asked.is_none_or(|t| t.elapsed() >= history_every) {
            self.history_waiting = true;
            self.history_asked = Some(Instant::now());
            out.push((false, Command::Activity { span_ms: HISTORY_MS, buckets: HISTORY_BUCKETS }));
        }
        out
    }

    /// The daemon's answer to a question from `due`.
    pub fn got(&mut self, live: bool, result: Result<serde_json::Value, String>) {
        if live {
            self.live_waiting = false;
        } else {
            self.history_waiting = false;
        }
        match result.and_then(|v| serde_json::from_value::<Snapshot>(v).map_err(|e| e.to_string())) {
            Ok(snap) => {
                self.error = None;
                if live {
                    self.live = Some(snap);
                } else {
                    self.history = Some(snap);
                }
            }
            Err(e) => {
                if self.error.is_none() {
                    tracing::info!("the activity visualiser could not read the daemon's counts: {e}");
                }
                self.error = Some(e);
            }
        }
    }

    /// One tick of the analyser: bars rise to what is going on and fall back.
    pub fn step(&mut self) {
        self.tick += 1;
        let lanes = self.bars.len();
        for i in 0..lanes {
            let target = match self.live.as_ref().and_then(|s| s.lanes.get(i).map(|l| (l, s.bucket_ms))) {
                Some((lane, bucket_ms)) => {
                    let mut t = targets(lane, bucket_ms);
                    if lane.running > 0 {
                        for (b, v) in t.iter_mut().enumerate() {
                            *v *= 0.65 + 0.35 * noise(self.tick, i, b);
                        }
                    }
                    t
                }
                // Nothing heard yet: everything falls back.
                None => [0.0; BARS],
            };
            fall(&mut self.bars[i], &mut self.peaks[i], &target);
        }
    }

    /// The lines to show in `width` columns: a rule, the analyser in `rows`
    /// rows, the channels' names, and the strips if `strips`.
    pub fn lines(&self, width: usize, rows: usize, strips: bool) -> Vec<Line<'static>> {
        let dim = Style::new().fg(Color::DarkGray);
        let lanes = crate::activity::LANES.len();
        let band = (width / lanes).max(2);
        // An odd number of bars, centred on now, and a column between bands.
        let shown = (band - 1).min(BARS) | 1;
        let shown = if shown >= band { shown.saturating_sub(2).max(1) } else { shown };
        let skip = (BARS - shown) / 2;
        let left = width.saturating_sub(band * lanes) / 2;
        let strip_w = width.saturating_sub(5);
        let mut out = Vec::new();

        let say = if strips {
            vec![format!(" activity · last {strip_w} min "), format!(" activity · {strip_w} min "), format!(" {strip_w} min ")]
        } else {
            vec![" activity ".to_string()]
        };
        let what = say.iter().find(|w| w.chars().count() + 2 <= width).cloned().unwrap_or_default();
        let rest = width.saturating_sub(what.chars().count() + 1);
        out.push(Line::styled(format!("╌{what}{}", "╌".repeat(rest)), dim));
        if self.error.is_some() {
            // Most likely a daemon from before this was there: the whole error is in the logs.
            out.push(Line::styled(first("the daemon says nothing", width), Style::new().fg(Color::LightRed)));
            out.push(Line::styled(first("of activity: /daemonrestart", width), dim));
            return out;
        }

        for row in (0..rows).rev() {
            let mut spans = vec![Span::raw(" ".repeat(left))];
            for lane in 0..lanes {
                let colour = if row + 1 == rows && rows > 2 { Color::LightRed } else { lane_colour(lane) };
                let mut text = String::new();
                let mut caps = String::new();
                for b in skip..skip + shown {
                    let bar = self.bars[lane][b];
                    let shown_v = bar.max(self.idle(lane * band + (b - skip)));
                    match glyph(shown_v, row, rows) {
                        ' ' if is_cap(self.peaks[lane][b].0, bar, row, rows) => {
                            text.push('▔');
                            caps.push('c');
                        }
                        g => {
                            text.push(g);
                            caps.push(' ');
                        }
                    }
                }
                // Peak caps in grey, the rest in the band's colour.
                let mut run = String::new();
                let mut run_cap = false;
                for (g, c) in text.chars().zip(caps.chars()) {
                    let is_cap = c == 'c';
                    if is_cap != run_cap && !run.is_empty() {
                        spans.push(Span::styled(std::mem::take(&mut run), if run_cap { Style::new().fg(Color::Gray) } else { Style::new().fg(colour) }));
                    }
                    run_cap = is_cap;
                    run.push(g);
                }
                if !run.is_empty() {
                    spans.push(Span::styled(run, if run_cap { Style::new().fg(Color::Gray) } else { Style::new().fg(colour) }));
                }
                spans.push(Span::raw(" ".repeat(band - shown)));
            }
            out.push(Line::from(spans));
        }

        // The channels' names under their bands, lit while a call is going on.
        let names = if band > NAMES.iter().map(|n| n.len()).max().unwrap_or(0) { NAMES } else { SHORT };
        let mut spans = vec![Span::raw(" ".repeat(left))];
        for (lane, name) in names.iter().enumerate() {
            let busy = self.live.as_ref().and_then(|s| s.lanes.get(lane)).is_some_and(|l| l.running > 0);
            let style = if busy { Style::new().fg(lane_colour(lane)).add_modifier(Modifier::BOLD) } else { dim };
            spans.push(Span::styled(fit(name, band), style));
        }
        out.push(Line::from(spans));

        if strips {
            for lane in 0..lanes {
                let mut spans = vec![Span::styled(format!("{:>3} ", SHORT[lane]), Style::new().fg(lane_colour(lane)))];
                let starts = self.history.as_ref().and_then(|h| h.lanes.get(lane)).map(|l| l.starts.as_slice()).unwrap_or(&[]);
                let cut = &starts[starts.len().saturating_sub(strip_w)..];
                let top = cut.iter().copied().max().unwrap_or(0);
                // Cells not yet heard about are shown empty.
                let mut cells = vec![0u32; strip_w - cut.len()];
                cells.extend_from_slice(cut);
                for n in cells {
                    match shade(n, top) {
                        '·' => spans.push(Span::styled("·", dim)),
                        g => spans.push(Span::styled(g.to_string(), Style::new().fg(lane_colour(lane)))),
                    }
                }
                out.push(Line::from(spans));
            }
        }
        out
    }

    /// The slow wave under the bars that keeps the analyser breathing: column
    /// `x` of the analyser, now.
    fn idle(&self, x: usize) -> f32 {
        let t = self.tick as f32 * 0.22 - x as f32 * 0.45;
        0.07 + 0.06 * t.sin() + 0.03 * (t * 0.37 + 1.3).sin()
    }
}

/// How full each bar of a channel should be: the centre bar the latest
/// second, the bars either side of it the seconds before.
pub fn targets(lane: &Lane, bucket_ms: i64) -> [f32; BARS] {
    let mut out = [0.0; BARS];
    let n = lane.starts.len().min(lane.busy_ms.len());
    let mid = BARS / 2;
    for (b, t) in out.iter_mut().enumerate() {
        let back = b.abs_diff(mid);
        let Some(i) = n.checked_sub(1 + back) else { continue };
        let busy = lane.busy_ms[i] as f32 / bucket_ms.max(1) as f32;
        let v = (busy * 0.85 + lane.starts[i] as f32 * 0.35).min(1.0);
        // Further out is further back: a little lower, so the band peaks in the middle.
        *t = v * (1.0 - back as f32 * 0.12);
    }
    out
}

/// Bars jump up to their target and fall back slowly; caps hold, then fall.
fn fall(bars: &mut [f32; BARS], peaks: &mut [(f32, u8); BARS], target: &[f32; BARS]) {
    for b in 0..BARS {
        bars[b] = if target[b] >= bars[b] { target[b] } else { (bars[b] - FALL).max(target[b]) };
        let (peak, hold) = &mut peaks[b];
        if bars[b] >= *peak {
            *peak = bars[b];
            *hold = PEAK_HOLD;
        } else if *hold > 0 {
            *hold -= 1;
        } else {
            *peak = (*peak - PEAK_FALL).max(bars[b]);
        }
    }
}

/// A wobble between 0 and 1 that is the same for the same tick, channel and bar.
fn noise(tick: u64, lane: usize, bar: usize) -> f32 {
    let mut x = tick.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ ((lane as u64) << 32) ^ (bar as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 31;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 29;
    (x % 1000) as f32 / 999.0
}

/// What a bar `v` full shows in row `row` (0 at the bottom) of `rows`.
pub fn glyph(v: f32, row: usize, rows: usize) -> char {
    const PART: [char; 7] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇'];
    let eighths = (v.clamp(0.0, 1.0) * (rows * 8) as f32).round() as usize;
    match eighths.saturating_sub(row * 8).min(8) {
        0 => ' ',
        8 => '█',
        k => PART[k - 1],
    }
}

/// Whether the peak cap of a bar sits in this (empty) row.
fn is_cap(peak: f32, bar: f32, row: usize, rows: usize) -> bool {
    if peak < 0.15 || peak <= bar + 0.01 {
        return false;
    }
    ((peak * rows as f32) as usize).min(rows - 1) == row
}

/// A cell of a strip: nothing, or a quarter to all of the busiest cell.
pub fn shade(n: u32, top: u32) -> char {
    if n == 0 || top == 0 {
        return '·';
    }
    match (n * 4).div_ceil(top) {
        0 | 1 => '░',
        2 => '▒',
        3 => '▓',
        _ => '█',
    }
}

/// `text` centred in `width` columns, cut if it is longer.
fn fit(text: &str, width: usize) -> String {
    let len = text.chars().count();
    if len >= width {
        return text.chars().take(width).collect();
    }
    let left = (width - len) / 2;
    format!("{}{text}{}", " ".repeat(left), " ".repeat(width - len - left))
}

fn first(text: &str, width: usize) -> String {
    text.chars().take(width).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lane(starts: &[u32], busy: &[u64], running: u32) -> Lane {
        Lane { name: "x".into(), starts: starts.to_vec(), busy_ms: busy.to_vec(), running }
    }

    fn text(lines: &[Line]) -> Vec<String> {
        lines.iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect()).collect()
    }

    #[test]
    fn a_bar_is_drawn_in_eighths_from_the_bottom() {
        let col: Vec<char> = (0..4).map(|r| glyph(0.5, r, 4)).collect();
        assert_eq!(col, vec!['█', '█', ' ', ' ']);
        assert_eq!(glyph(0.3, 1, 4), '▂');
        assert_eq!(glyph(0.0, 0, 4), ' ');
        assert_eq!(glyph(1.0, 3, 4), '█');
    }

    #[test]
    fn the_centre_bar_is_now_and_the_outer_bars_are_earlier() {
        // Twelve one-second buckets: a call is running through the last second,
        // and one started three seconds before that.
        let mut starts = vec![0; 12];
        let mut busy = vec![0; 12];
        starts[8] = 1;
        busy[11] = 1000;
        let t = targets(&lane(&starts, &busy, 1), 1000);
        assert!(t[3] > 0.8, "centre is the second just gone: {t:?}");
        assert_eq!((t[2], t[4]), (0.0, 0.0));
        assert!(t[0] > 0.0 && t[0] == t[6] && t[0] < 0.35, "{t:?}");
    }

    #[test]
    fn bars_jump_up_fall_back_and_leave_their_peak_for_a_while() {
        let mut v = Viz::new();
        let snap = |b: u64| {
            let mut busy = vec![0; 12];
            busy[11] = b;
            Snapshot { now_ms: 0, bucket_ms: 1000, lanes: vec![lane(&[0; 12], &busy, 0)] }
        };
        v.live = Some(snap(1000));
        v.step();
        let top = v.bars[0][3];
        assert!(top > 0.8);
        v.live = Some(snap(0));
        v.step();
        assert!((v.bars[0][3] - (top - FALL)).abs() < 1e-6, "falls a step at a time");
        assert_eq!(v.peaks[0][3].0, top, "the cap stays up");
        for _ in 0..30 {
            v.step();
        }
        assert_eq!(v.bars[0][3], 0.0);
        assert_eq!(v.peaks[0][3].0, 0.0, "and comes down in the end");
    }

    #[test]
    fn with_nothing_going_on_it_still_breathes() {
        let mut v = Viz::new();
        let frames: Vec<Vec<String>> = (0..12)
            .map(|_| {
                v.step();
                text(&v.lines(30, ROWS, false))
            })
            .collect();
        // The bottom row of the analyser is never empty, and it moves.
        assert!(frames.iter().all(|f| f[ROWS].trim() != ""), "{frames:#?}");
        assert!(frames.windows(2).any(|w| w[0][ROWS] != w[1][ROWS]));
        // But the wave stays low: the rows above it are empty.
        assert!(frames.iter().all(|f| f[1].trim().is_empty()));
    }

    #[test]
    fn a_strip_shades_each_cell_against_the_busiest() {
        let s: String = [0, 1, 2, 3, 4, 8].iter().map(|&n| shade(n, 8)).collect();
        assert_eq!(s, "·░░▒▒█");
        assert_eq!(shade(5, 0), '·');
    }

    #[test]
    fn it_fits_the_panel_at_any_width() {
        let mut v = Viz::new();
        let mut starts = vec![0; 60];
        starts[59] = 4;
        starts[58] = 1;
        let history = Snapshot {
            now_ms: 0,
            bucket_ms: 60_000,
            lanes: crate::activity::LANES
                .iter()
                .enumerate()
                .map(|(i, n)| Lane { name: n.to_string(), starts: if i == 1 { starts.clone() } else { vec![0; 60] }, busy_ms: vec![0; 60], running: u32::from(i == 2) })
                .collect(),
        };
        v.got(false, Ok(serde_json::to_value(&history).unwrap()));
        v.got(true, Ok(serde_json::to_value(&history).unwrap()));
        for _ in 0..5 {
            v.step();
        }
        for width in [22, 24, 30, 37, 44] {
            let t = text(&v.lines(width, ROWS, true));
            assert_eq!(t.len(), 1 + ROWS + 1 + 5, "{t:#?}");
            assert_eq!(t[0].chars().count(), width, "the rule spans the panel");
            for line in &t {
                assert!(line.chars().count() <= width, "{width}: {line:?} is too wide");
            }
            assert!(t[0].starts_with("╌ ") && t[0].ends_with("╌") && t[0].contains(&format!(" {} min ", width - 5)), "{}", t[0]);
            let names = &t[ROWS + 1];
            assert!(names.contains("vlt") || names.contains("vault"), "{names}");
            // Files: the two busiest minutes at the right, the busier darker.
            assert!(t[ROWS + 3].starts_with(" fs ") && t[ROWS + 3].ends_with("░█"), "{}", t[ROWS + 3]);
        }
    }

    #[test]
    fn an_error_from_the_daemon_is_shown() {
        let mut v = Viz::new();
        assert_eq!(v.due().len(), 2, "the live and the history questions");
        assert!(v.due().is_empty(), "not again while they are out");
        v.got(true, Err("unknown variant `activity`".into()));
        v.got(false, Err("unknown variant `activity`".into()));
        let t = text(&v.lines(30, ROWS, true));
        assert!(t[1].contains("daemon") && t[2].contains("/daemonrestart"), "{t:?}");
        // And it is asked again only now and then.
        assert!(v.due().is_empty());
    }
}
