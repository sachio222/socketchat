//! Reading the command stream: stdin, a line at a time, with a cap on how
//! long a line may be.

use std::io::BufRead;

/// The longest command line read, in bytes. A longer line is discarded as it
/// arrives and answered with `bad-json`, so memory stays bounded.
pub(super) const MAX_LINE: usize = 2 * 1024 * 1024;

/// What the reader thread hands the loop.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Input {
    /// One line, without its newline.
    Line(Vec<u8>),
    /// A line over the cap, which was dropped.
    TooLong,
}

/// Reads `r` a line at a time and gives each to `give`, which says whether
/// to go on. A line over `cap` bytes is dropped as it is read, never held.
pub(super) fn split_lines<R: BufRead>(mut r: R, cap: usize, mut give: impl FnMut(Input) -> bool) {
    let mut line = Vec::new();
    let mut over = false;
    loop {
        let chunk = match r.fill_buf() {
            Ok(chunk) => chunk,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        };
        if chunk.is_empty() {
            // The input ended; a last line may have had no newline.
            if over {
                give(Input::TooLong);
            } else if !line.is_empty() {
                give(Input::Line(line));
            }
            return;
        }
        let end = chunk.iter().position(|&b| b == b'\n');
        let take = end.unwrap_or(chunk.len());
        if !over {
            if line.len() + take > cap {
                over = true;
                line = Vec::new();
            } else {
                line.extend_from_slice(&chunk[..take]);
            }
        }
        r.consume(take + usize::from(end.is_some()));
        if end.is_some() {
            let item = if over {
                Input::TooLong
            } else {
                Input::Line(std::mem::take(&mut line))
            };
            over = false;
            if !give(item) {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn lines(bytes: &[u8], cap: usize) -> Vec<Input> {
        let mut got = Vec::new();
        split_lines(Cursor::new(bytes.to_vec()), cap, |i| {
            got.push(i);
            true
        });
        got
    }

    #[test]
    fn lines_split_at_newlines_and_a_last_line_needs_no_newline() {
        assert_eq!(
            lines(b"ab\n\ncd", 10),
            vec![
                Input::Line(b"ab".to_vec()),
                Input::Line(Vec::new()),
                Input::Line(b"cd".to_vec())
            ]
        );
    }

    #[test]
    fn a_line_over_the_cap_is_dropped_and_the_next_still_reads() {
        assert_eq!(
            lines(b"abcdefgh\nok\nzzzzzzzzzzzz", 4),
            vec![Input::TooLong, Input::Line(b"ok".to_vec()), Input::TooLong]
        );
    }
}
