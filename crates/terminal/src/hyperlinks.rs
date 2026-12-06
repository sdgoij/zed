use log::warn;
use regex::Regex;
use std::{
    ops::Range as StdRange,
    time::{Duration, Instant},
};
use url::Url;
use util::paths::{PathStyle, UrlExt};

use crate::Range;

const URL_REGEX: &str = r#"(ipfs:|ipns:|magnet:|mailto:|gemini://|gopher://|https://|http://|news:|file://|git://|ssh:|ftp://|zed://)[^\u{0000}-\u{001F}\u{007F}-\u{009F}<>"\s{-}\^⟨⟩`']+"#;
pub(crate) struct RegexSearches {
    path_hyperlink_regexes: Vec<Regex>,
    path_hyperlink_timeout: Duration,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct HyperlinkMatch {
    pub(crate) text: String,
    pub(crate) is_url: bool,
    pub(crate) range: Range,
}

impl Default for RegexSearches {
    fn default() -> Self {
        Self::new(Vec::<String>::new(), Duration::ZERO)
    }
}

impl RegexSearches {
    pub(crate) fn new(
        path_hyperlink_regexes: impl IntoIterator<Item: AsRef<str>>,
        path_hyperlink_timeout: Duration,
    ) -> Self {
        Self {
            path_hyperlink_regexes: Self::path_hyperlink_regexes(path_hyperlink_regexes),
            path_hyperlink_timeout,
        }
    }

    fn path_hyperlink_regexes(
        path_hyperlink_regexes: impl IntoIterator<Item: AsRef<str>>,
    ) -> Vec<Regex> {
        path_hyperlink_regexes
            .into_iter()
            .filter_map(|regex| {
                Regex::new(regex.as_ref())
                    .inspect_err(|error| {
                        warn!(
                            concat!(
                                "Ignoring path hyperlink regex specified in ",
                                "`terminal.path_hyperlink_regexes`:\n\n\t{}\n\nError: {}",
                            ),
                            regex.as_ref(),
                            error
                        );
                    })
                    .ok()
            })
            .collect()
    }
}
impl RegexSearches {
    /// The link at `hovered_byte` in `line`, found the way an editor does:
    /// a URL first, then the configured path regexes.
    ///
    /// Returns the link's byte range, the text to open and whether it is a URL.
    /// This is the host matcher `Engine::link_at_with` calls; the terminal owns
    /// the text and the coordinate mapping.
    pub(crate) fn find_link_in_line(
        &mut self,
        line: &str,
        hovered_byte: usize,
    ) -> Option<(StdRange<usize>, String, bool)> {
        if let Some(url_regex) = url_matcher() {
            if let Some((range, url)) = url_in_line(line, hovered_byte, url_regex) {
                return Some((range, url, true));
            }
        }
        let timeout = self.path_hyperlink_timeout;
        let (range, path) = path_in_line(
            line,
            hovered_byte,
            &mut self.path_hyperlink_regexes,
            timeout,
        )?;
        Some((range, path, false))
    }
}

fn url_matcher() -> Option<&'static Regex> {
    static URL_MATCHER: std::sync::OnceLock<Option<Regex>> = std::sync::OnceLock::new();
    URL_MATCHER
        .get_or_init(|| {
            regex::RegexBuilder::new(URL_REGEX)
                .case_insensitive(true)
                .build()
                .ok()
        })
        .as_ref()
}

fn url_in_line(line: &str, hovered: usize, regex: &Regex) -> Option<(StdRange<usize>, String)> {
    let found = regex
        .find_iter(line)
        .find(|found| found.start() <= hovered && hovered < found.end())?;
    let mut url = found.as_str().to_string();
    trim_url(&mut url);
    let range = found.start()..found.start() + url.len();
    (range.end > range.start).then_some((range, url))
}

/// Drops the sentence punctuation a URL does not own at its end.
fn trim_url(url: &mut String) {
    let (open, mut close) = url
        .chars()
        .fold((0, 0), |(open, close), character| match character {
            '(' => (open + 1, close),
            ')' => (open, close + 1),
            _ => (open, close),
        });
    while let Some(last) = url.chars().last() {
        let remove = match last {
            '.' | ',' | ':' | ';' | '(' => true,
            ')' if close > open => {
                close -= 1;
                true
            }
            _ => false,
        };
        if remove {
            url.pop();
        } else {
            break;
        }
    }
}

fn path_in_line(
    line: &str,
    hovered: usize,
    regexes: &mut [Regex],
    timeout: Duration,
) -> Option<(StdRange<usize>, String)> {
    if regexes.is_empty() || timeout.as_millis() == 0 {
        return None;
    }
    let started = Instant::now();
    for regex in regexes {
        let mut path_found = false;
        for captures in regex.captures_iter(line) {
            path_found = true;
            let match_range = captures.get(0).unwrap().range();
            let (mut path_range, position) = if let Some(path) = captures.name("path") {
                let parse = |name: &str| -> Option<u32> {
                    captures
                        .name(name)
                        .and_then(|capture| capture.as_str().parse().ok())
                };
                (
                    path.range(),
                    parse("line").map(|line| (line, parse("column"))),
                )
            } else {
                (match_range.clone(), None)
            };
            let mut link_range = captures
                .name("link")
                .map_or_else(|| match_range.clone(), |link| link.range());

            if let Some(trim) = first_unbalanced_open_paren(&line[path_range.clone()]) {
                path_range.start += trim;
                link_range.start = link_range.start.max(path_range.start);
            }

            if !(link_range.start <= hovered && hovered < link_range.end) {
                continue;
            }

            let mut path = line[path_range].to_string();
            if let Some((line_number, column)) = position {
                path += &format!(":{line_number}");
                if let Some(column) = column {
                    path += &format!(":{column}");
                }
            }
            return Some((link_range, path));
        }
        if path_found {
            return None;
        }
        if Instant::now().saturating_duration_since(started) > timeout {
            warn!("Timed out processing path hyperlink regexes");
            return None;
        }
    }
    None
}

pub(crate) fn normalize_hyperlink_match(
    maybe_url_or_path: String,
    is_url: bool,
    range: Range,
    path_style: PathStyle,
) -> HyperlinkMatch {
    if is_url {
        // Treat "file://" IRIs like file paths to ensure
        // that line numbers at the end of the path are
        // handled correctly.
        // Use Url::to_file_path() to properly handle Windows drive letters
        // (e.g., file:///C:/path -> C:\path)
        if maybe_url_or_path.starts_with("file://") {
            if let Ok(url) = Url::parse(&maybe_url_or_path) {
                if let Ok(path) = url.to_file_path_ext(path_style) {
                    return HyperlinkMatch {
                        text: path.to_string_lossy().into_owned(),
                        is_url: false,
                        range,
                    };
                } else if let Some(path) = try_osc8_url_to_path(url)
                    && path_style.is_posix()
                {
                    return HyperlinkMatch {
                        text: path,
                        is_url: false,
                        range,
                    };
                }
            }
            // Fallback: strip file:// prefix if URL parsing fails
            let path = maybe_url_or_path.trim_prefix("file://");
            HyperlinkMatch {
                text: path.to_string(),
                is_url: false,
                range,
            }
        } else {
            HyperlinkMatch {
                text: maybe_url_or_path,
                is_url: true,
                range,
            }
        }
    } else {
        HyperlinkMatch {
            text: maybe_url_or_path,
            is_url: false,
            range,
        }
    }
}

// OSC 8 mandates that file:// URIs must be encoded as file://{host}{path}
// We need to skip the {host} part if it's set
fn try_osc8_url_to_path(url: url::Url) -> Option<String> {
    use percent_encoding::percent_decode;
    if url.scheme() != "file" {
        return None;
    }

    let bytes = url
        .path_segments()?
        .skip(1)
        .flat_map(|segment| percent_decode(segment.as_bytes()))
        .collect::<Vec<u8>>();
    bytes.try_into().ok()
}
/// Returns the byte offset just past the first unbalanced `(` in `s`, or `None`
/// if all parentheses are balanced. Used to strip prefixes like `Update(` from
/// path matches while preserving balanced parens in filenames like `file(copy).txt`.
fn first_unbalanced_open_paren(s: &str) -> Option<usize> {
    let mut balance: i32 = 0;
    let mut first_unmatched = None;
    for (i, c) in s.char_indices() {
        match c {
            '(' => {
                if balance == 0 {
                    first_unmatched = Some(i + c.len_utf8());
                }
                balance += 1;
            }
            ')' => {
                balance -= 1;
                if balance <= 0 {
                    balance = 0;
                    first_unmatched = None;
                }
            }
            _ => {}
        }
    }
    first_unmatched.filter(|_| balance > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Point;

    fn searches(regexes: &[&str]) -> RegexSearches {
        RegexSearches::new(
            regexes.iter().map(|regex| regex.to_string()),
            Duration::from_secs(1),
        )
    }

    #[test]
    fn a_url_is_found_under_the_hovered_character() {
        let mut searches = searches(&[]);
        let line = "see https://example.com now";

        let (range, text, is_url) = searches.find_link_in_line(line, 6).expect("a url");
        assert!(is_url);
        assert_eq!(text, "https://example.com");
        assert_eq!(&line[range], "https://example.com");

        assert!(searches.find_link_in_line(line, 0).is_none());
    }

    #[test]
    fn trailing_sentence_punctuation_is_trimmed() {
        let mut searches = searches(&[]);
        let line = "(see https://example.com).";

        let (range, text, _) = searches.find_link_in_line(line, 8).expect("a url");
        assert_eq!(text, "https://example.com");
        assert_eq!(&line[range], "https://example.com");
    }

    #[test]
    fn a_configured_path_and_position_are_found() {
        let mut searches = searches(&[r"(?P<path>[^\s:]+):(?P<line>\d+):(?P<column>\d+)"]);
        let line = "src/main.rs:42:7 done";

        let (range, text, is_url) = searches.find_link_in_line(line, 5).expect("a path");
        assert!(!is_url);
        assert_eq!(text, "src/main.rs:42:7");
        assert_eq!(&line[range], "src/main.rs:42:7");
    }

    #[test]
    fn a_path_needs_a_configured_regex() {
        let mut searches = searches(&[]);
        assert!(
            searches
                .find_link_in_line("src/main.rs:42 done", 5)
                .is_none()
        );
    }

    #[test]
    fn an_unbalanced_open_paren_is_stripped_from_a_path() {
        let mut searches = searches(&[r"(?P<path>[^\s]+\.md)"]);
        let line = "Update(.claude/SKILL.md)";

        let (range, text, _) = searches.find_link_in_line(line, 10).expect("a path");
        assert_eq!(text, ".claude/SKILL.md");
        assert_eq!(&line[range], ".claude/SKILL.md");
    }

    #[test]
    fn a_file_url_normalizes_to_a_path() {
        let link = normalize_hyperlink_match(
            "file:///tmp/thing".to_string(),
            true,
            Range::new(Point::new(0, 0), Point::new(0, 4)),
            PathStyle::local(),
        );

        assert!(!link.is_url);
        assert!(link.text.contains("tmp"));
        assert!(link.text.contains("thing"));
    }
}
