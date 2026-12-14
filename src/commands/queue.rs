//! Commands that change the queue by place, and the history of played tracks.

use std::collections::HashSet;
use std::ops::RangeInclusive;

use serenity::all::{ButtonStyle, CreateButton};

use super::Invocation;
use crate::ui::{self, Block, Reply};

/// /move "5 2" (or "52"): moves the 5th queued track to the 2nd place
pub async fn move_track(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    let Some((from, to)) = parse_move(invocation.text_option("positions")) else {
        return invocation.refuse("Give two queue positions, such as \"5 2\" to move song 5 to position 2.").await;
    };
    let Some(track) = invocation.player().move_track(from, to) else {
        return invocation.refuse("Both positions must be in the queue.").await;
    };
    let reply = Reply::new(format!("Moved by {}", invocation.user_name())).description(format!(
        "{} is now number {} in the queue",
        track.info().summary(),
        to + 1
    ));
    invocation.responder.send(reply).await;
    Ok(())
}

/// /remove "3" or "1-3": removes queued tracks by place
pub async fn remove(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    let Some(places) = parse_places(invocation.text_option("positions")) else {
        return invocation.refuse("Give a queue position, such as \"3\", or a range, such as \"1-3\".").await;
    };
    let removed = invocation.player().remove(places);
    if removed.is_empty() {
        return invocation.refuse("Those positions are not in the queue.").await;
    }
    let entries: Vec<String> = removed.iter().map(|track| track.info().summary()).collect();
    let title = format!("{} removed {} from the queue", invocation.user_name(), ui::songs(removed.len()));
    invocation.responder.send(Reply::new(title).description(ui::numbered_list(&entries, ""))).await;
    Ok(())
}

/// /history: recently played tracks, each with a download button
pub async fn history(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    let played = invocation.player().history();
    if played.is_empty() {
        return invocation.refuse("Nothing was played yet.").await;
    }
    let mut shown = HashSet::new();
    // A message cannot hold two buttons with one id: a song played twice is listed once
    let rows = played.iter().filter(|track| shown.insert(track.download_id())).zip(1..).map(|(track, number)| {
        let button = CreateButton::new(track.download_id()).emoji(ui::DOWNLOAD_EMOJI).style(ButtonStyle::Secondary);
        Block::WithButton(format!("**{number}.** {}", track.info().summary()), button)
    });
    let reply = Reply::new("Recently played").description("-# The latest first; ⬇ downloads a song");
    invocation.responder.send(rows.fold(reply, Reply::block)).await;
    Ok(())
}

/// Two places from 1, as "5 2" (any separator) or as two digits "52"; from 0
fn parse_move(text: &str) -> Option<(usize, usize)> {
    let numbers = numbers(text)?;
    let (from, to) = match numbers.as_slice() {
        [from, to] => (*from, *to),
        [_] if text.trim().len() == 2 => {
            let digits: Vec<usize> =
                text.trim().chars().filter_map(|digit| digit.to_digit(10)).map(|d| d as usize).collect();
            (digits[0], digits[1])
        }
        _ => return None,
    };
    Some((from.checked_sub(1)?, to.checked_sub(1)?))
}

/// A place from 1 ("3") or a range of them ("1-3"); from 0
fn parse_places(text: &str) -> Option<RangeInclusive<usize>> {
    let (start, end) = match numbers(text)?.as_slice() {
        [place] => (*place, *place),
        [start, end] if start <= end => (*start, *end),
        _ => return None,
    };
    Some(start.checked_sub(1)?..=end.checked_sub(1)?)
}

/// The numbers in the text; `None` when it holds anything but numbers and separators
fn numbers(text: &str) -> Option<Vec<usize>> {
    let separators = |c: char| c.is_whitespace() || matches!(c, '-' | ',' | '.' | '>' | ':' | '/');
    if !text.chars().all(|c| c.is_ascii_digit() || separators(c)) {
        return None;
    }
    text.split(separators).filter(|part| !part.is_empty()).map(|part| part.parse().ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_moves() {
        assert_eq!(parse_move("5 2"), Some((4, 1)));
        assert_eq!(parse_move("52"), Some((4, 1)));
        assert_eq!(parse_move("12 3"), Some((11, 2)));
        assert_eq!(parse_move("123"), None);
        assert_eq!(parse_move("0 2"), None);
        assert_eq!(parse_move("a b"), None);
    }

    #[test]
    fn reads_places() {
        assert_eq!(parse_places("3"), Some(2..=2));
        assert_eq!(parse_places("1-3"), Some(0..=2));
        assert_eq!(parse_places("3-1"), None);
        assert_eq!(parse_places("0"), None);
    }
}
