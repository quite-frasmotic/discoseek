//! The LRC format of synced lyrics: lines such as "[01:23.45]A line", with one or more times before each

use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;

use super::Line;

static TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\[(\d+):(\d+(?:\.\d+)?)\]").unwrap());

/// The timed lines, in the order they are sung; tags such as "[ar:Artist]" are skipped
pub fn parse(text: &str) -> Vec<Line> {
    let mut lines: Vec<Line> = text.lines().flat_map(parse_line).collect();
    lines.sort_by_key(|line| line.start);
    lines
}

fn parse_line(line: &str) -> Vec<Line> {
    let mut rest = line.trim();
    let mut starts = Vec::new();
    while let Some(captures) = TIME.captures(rest) {
        let minutes: u64 = captures[1].parse().unwrap_or(0);
        let seconds: f64 = captures[2].parse().unwrap_or(0.0);
        starts.push(Duration::from_secs(minutes * 60) + Duration::from_secs_f64(seconds));
        rest = &rest[captures[0].len()..];
    }
    let text = rest.trim();
    starts.into_iter().map(|start| Line { start, text: text.to_owned() }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(millis: u64, text: &str) -> Line {
        Line { start: Duration::from_millis(millis), text: text.into() }
    }

    #[test]
    fn reads_timed_lines_in_order() {
        let text = "[ar:Someone]\n[00:12.50]Second\n[00:01.00][01:02.25]Chorus\n[00:20.00]\nno time";
        let expected = vec![line(1000, "Chorus"), line(12500, "Second"), line(20000, ""), line(62250, "Chorus")];
        assert_eq!(parse(text), expected);
    }
}
