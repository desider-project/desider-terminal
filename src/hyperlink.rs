//! Terminal hyperlink detection and opening.

use gtk4 as gtk;

/// Find a `http://` or `https://` URL at `(row, col)` on `screen`.
pub fn url_at(screen: &vt100::Screen, row: u16, col: u16) -> Option<String> {
    url_span_at(screen, row, col).map(|(_, _, _, url)| url)
}

/// Find a `http://` or `https://` URL and its `(row, start_col, end_col_exclusive, url)` at `(row, col)`.
pub fn url_span_at(screen: &vt100::Screen, row: u16, col: u16) -> Option<(u16, u16, u16, String)> {
    let (rows, cols) = screen.size();
    if row >= rows || col >= cols {
        return None;
    }

    let mut line = String::new();
    let mut cell_ranges: Vec<(usize, usize)> = Vec::with_capacity(usize::from(cols));
    for c in 0..cols {
        let start = line.len();
        if let Some(cell) = screen.cell(row, c) {
            let text = cell.contents();
            if text.is_empty() {
                line.push(' ');
            } else {
                line.push_str(text);
            }
        } else {
            line.push(' ');
        }
        cell_ranges.push((start, line.len()));
    }

    let target_byte = cell_ranges.get(usize::from(col))?.0;
    let url = find_url_in_line(&line, target_byte)?;
    let url_start = url.as_ptr() as usize - line.as_ptr() as usize;
    let url_end = url_start + url.len();

    let start_col = cell_ranges
        .iter()
        .position(|&(s, e)| e > url_start && s < url_end)
        .unwrap_or(usize::from(col)) as u16;
    let end_col = cell_ranges
        .iter()
        .rposition(|&(s, e)| e > url_start && s < url_end)
        .map(|i| i + 1)
        .unwrap_or(usize::from(start_col) + 1) as u16;

    Some((row, start_col, end_col, url.to_string()))
}

fn find_url_in_line(line: &str, target_byte: usize) -> Option<&str> {
    let mut search_from = 0;
    while let Some(rel) = find_scheme(&line[search_from..]) {
        let start = search_from + rel;
        let rest = &line[start..];
        let end_rel = rest
            .char_indices()
            .find(|&(_, ch)| is_url_terminator(ch))
            .map(|(idx, _)| idx)
            .unwrap_or(rest.len());

        let mut end = start + end_rel;
        while end > start && is_trailing_punct(line[start..end].chars().next_back()?) {
            end -= 1;
        }

        if target_byte >= start && target_byte < end {
            return Some(&line[start..end]);
        }
        search_from = (start + 1).max(end);
    }
    None
}

fn find_scheme(s: &str) -> Option<usize> {
    match (s.find("https://"), s.find("http://")) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn is_url_terminator(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '<' | '>' | '"' | '\'' | '`' | '{' | '}' | '|' | '\\' | '^' | '[' | ']'
        )
}

fn is_trailing_punct(ch: char) -> bool {
    matches!(ch, '.' | ',' | ';' | ':' | '!' | '?' | ')')
}

/// Open a URL with the system default handler.
pub fn open_url(url: &str) {
    if let Err(err) = gtk::gio::AppInfo::launch_default_for_uri(url, gtk::gio::AppLaunchContext::NONE) {
        eprintln!("desider-terminal: failed to open URL {url}: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_url_at_target_byte() {
        let line = "visit https://example.com/path?a=1&b=2, please";
        let start = line.find("https://").unwrap();
        assert_eq!(
            find_url_in_line(line, start + 5),
            Some("https://example.com/path?a=1&b=2")
        );
        assert_eq!(find_url_in_line(line, 0), None);
        assert_eq!(find_url_in_line(line, line.len() - 1), None);
    }
}
