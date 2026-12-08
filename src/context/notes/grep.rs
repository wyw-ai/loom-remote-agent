use super::invalid;
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};

/// Offset is relative to the body. Line and UTF-8 byte column are 1-based.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub(super) struct Position {
    pub(super) offset: u64,
    pub(super) line: usize,
    pub(super) column_bytes: u64,
}

impl Position {
    pub(super) fn advance(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.offset = self
            .offset
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| invalid("invalid Note offset"))?;
        if let Some(newline) = bytes.iter().rposition(|b| *b == b'\n') {
            let count = bytes[..=newline].iter().filter(|b| **b == b'\n').count();
            self.line = self
                .line
                .checked_add(count)
                .ok_or_else(|| invalid("invalid Note line"))?;
            self.column_bytes = (bytes.len() - newline) as u64;
        } else {
            self.column_bytes = self
                .column_bytes
                .checked_add(bytes.len() as u64)
                .ok_or_else(|| invalid("invalid Note column"))?;
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub(super) struct Hit {
    line: usize,
    column_bytes: u64,
    snippet: String,
}

struct Literal<'a> {
    bytes: &'a [u8],
    /// Prefix lengths for linear-time matching across file buffers.
    prefix: Vec<usize>,
}

impl<'a> Literal<'a> {
    fn new(query: &'a str) -> Self {
        let bytes = query.as_bytes();
        let mut prefix = vec![0; bytes.len()];
        let mut matched = 0;
        for i in 1..bytes.len() {
            while matched > 0 && bytes[matched] != bytes[i] {
                matched = prefix[matched - 1];
            }
            if bytes[matched] == bytes[i] {
                matched += 1;
            }
            prefix[i] = matched;
        }
        Self { bytes, prefix }
    }

    fn next(&self, reader: &mut impl BufRead, pos: &mut Position) -> io::Result<Option<Position>> {
        let mut matched = 0;
        loop {
            let buf = reader.fill_buf()?;
            if buf.is_empty() {
                return Ok(None);
            }
            let end = buf.iter().position(|&ch| {
                while matched > 0 && self.bytes[matched] != ch {
                    matched = self.prefix[matched - 1];
                }
                if self.bytes[matched] == ch {
                    matched += 1;
                }
                matched == self.bytes.len()
            });
            let consumed = end.map_or(buf.len(), |i| i + 1);
            pos.advance(&buf[..consumed])?;
            reader.consume(consumed);
            if end.is_some() {
                // The pattern cannot contain a newline, so the start is on this line.
                let len = self.bytes.len() as u64;
                return Ok(Some(Position {
                    offset: pos.offset - len,
                    line: pos.line,
                    column_bytes: pos.column_bytes - len,
                }));
            }
        }
    }
}

fn seek_body(reader: &mut impl Seek, body_start: u64, offset: u64) -> io::Result<()> {
    let absolute = body_start
        .checked_add(offset)
        .ok_or_else(|| invalid("invalid Note offset"))?;
    reader.seek(SeekFrom::Start(absolute))?;
    Ok(())
}

/// Read a local window, even for a match at the end of a multi-megabyte line.
fn snippet(
    reader: &mut (impl Read + Seek),
    body_start: u64,
    hit: Position,
    query_len: usize,
    budget: usize,
) -> io::Result<String> {
    const CONTEXT_BYTES: usize = 96;
    let spare = budget - query_len;
    let before = (hit.column_bytes - 1).min(CONTEXT_BYTES.min(spare / 2) as u64);
    let after = CONTEXT_BYTES.min(spare - before as usize);
    seek_body(reader, body_start, hit.offset - before)?;
    let mut bytes = Vec::new();
    reader
        .take(before + (query_len + after) as u64)
        .read_to_end(&mut bytes)?;
    if let Some(end) = bytes.iter().position(|b| *b == b'\n') {
        bytes.truncate(end);
    }
    if bytes.last() == Some(&b'\r') {
        bytes.pop();
    }
    // Trim only the potentially partial UTF-8 characters at the window's edges.
    let start = bytes
        .iter()
        .position(|b| b & 0xc0 != 0x80)
        .unwrap_or(bytes.len());
    let window = &bytes[start..];
    match std::str::from_utf8(window) {
        Ok(text) => Ok(text.to_owned()),
        Err(e) if e.error_len().is_none() => {
            Ok(String::from_utf8(window[..e.valid_up_to()].to_vec())
                .expect("validated UTF-8 prefix"))
        }
        Err(_) => Err(invalid("Note body is not UTF-8")),
    }
}

pub(super) fn search(
    reader: &mut BufReader<impl Read + Seek>,
    body_start: u64,
    mut pos: Position,
    query: &str,
    limit: usize,
    max_bytes: usize,
) -> io::Result<(Vec<Hit>, Option<Position>)> {
    if query.is_empty() || query.contains(['\r', '\n']) || query.len() > max_bytes || limit == 0 {
        return Err(invalid(
            "grep must be a nonempty single-line literal that fits the page budget; limit must be positive",
        ));
    }
    if pos.line == 0 || pos.column_bytes == 0 || pos.column_bytes - 1 > pos.offset {
        return Err(invalid("invalid Note search position"));
    }
    let pattern = Literal::new(query);
    let mut hits = Vec::new();
    let mut remaining = max_bytes;
    seek_body(reader, body_start, pos.offset)?;
    while let Some(hit) = pattern.next(reader, &mut pos)? {
        if hits.len() == limit || remaining < query.len() {
            return Ok((hits, Some(hit)));
        }
        let text = snippet(reader, body_start, hit, query.len(), remaining)?;
        remaining -= text.len();
        hits.push(Hit {
            line: hit.line,
            column_bytes: hit.column_bytes,
            snippet: text,
        });
        seek_body(reader, body_start, pos.offset)?;
    }
    Ok((hits, None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn start() -> Position {
        Position {
            offset: 0,
            line: 1,
            column_bytes: 1,
        }
    }

    #[test]
    fn finds_late_and_cross_buffer_matches_without_splitting_utf8() {
        let prefix = "片".repeat(10_000);
        let body = format!("metadata\nfirst\r\n{prefix}超时{prefix}超时！\ntrailer");
        let mut reader = BufReader::with_capacity(5, Cursor::new(body.as_bytes()));
        let (first, next) = search(&mut reader, 9, start(), "超时", 1, 103).unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].line, 2);
        assert_eq!(first[0].column_bytes, 30_001);
        assert!(first[0].snippet.contains("超时"));
        assert!(first[0].snippet.len() <= 103);
        let (last, next) = search(&mut reader, 9, next.unwrap(), "超时", 1, 103).unwrap();
        assert_eq!(last[0].column_bytes, 60_007);
        assert!(last[0].snippet.ends_with("超时！"));
        assert!(next.is_none());
    }

    #[test]
    fn respects_snippet_budget_and_finds_only_nonoverlapping_matches() {
        let mut reader = BufReader::with_capacity(2, Cursor::new("aaaab\naaaab"));
        let (page, next) = search(&mut reader, 0, start(), "aaab", 10, 4).unwrap();
        assert_eq!(page[0].snippet, "aaab");
        assert_eq!(page[0].column_bytes, 2);
        let (page, end) = search(&mut reader, 0, next.unwrap(), "aaab", 10, 4).unwrap();
        assert_eq!((page[0].line, page[0].column_bytes), (2, 2));
        assert!(end.is_none());
        let (hits, end) = search(&mut reader, 0, start(), "aa", 4, 100).unwrap();
        assert_eq!(
            hits.iter().map(|h| h.column_bytes).collect::<Vec<_>>(),
            [1, 3, 1, 3]
        );
        assert!(end.is_none());
        let (empty, end) = search(&mut reader, 0, start(), "absent", 10, 100).unwrap();
        assert!(empty.is_empty() && end.is_none());
    }
}
