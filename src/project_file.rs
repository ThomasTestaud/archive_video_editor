//! The project file (`*.ave`): a small, human-editable list of per-video settings.
//!
//! ```text
//! video "folder_one/clip.mov" from 3.4s to 3m45s
//! video "folder_two/other.mkv" from 7s to 4m24s excluded
//! video "folder_two/long.mp4" from 0s to 1m from 1m30s to 4m10s from 5m to 9m
//! ```
//!
//! Each line names a video (relative to the project folder, or absolute) with
//! the sections of it that play (a `from` and a `to` each, in order) and an
//! optional `excluded` flag. The first `from` and the last `to` may be left
//! out: from the start, to the end of the video. A video may be listed
//! several times: each line is one read of it.
//! Hand-written lists are accepted as typed: quotes are only needed for paths
//! containing a keyword or a `#`, and a leading `-` is allowed
//! (`-video folder/clip.mp4 from 7s to 4m24s`). The `mask <start>-<end>` of
//! earlier versions is read too: that part is cut out of the sections.

use std::fmt::Write as _;
use std::time::Duration;

use crate::scan::Subfolders;
use crate::timecode;

/// File extension of project files.
pub const EXTENSION: &str = "ave";

/// Paths longer than this are not padded when aligning the columns of the file.
const ALIGN_LIMIT: usize = 60;

const HEADER: &str = "\
# Archive Video Editor project.
#
# Every video in this folder and its sub-folders belongs to the project, even
# when it is not listed below. Videos play from the oldest to the newest.
#
# One line per video:
#   video \"<path>\" from <start> to <end>
#   video \"<path>\" from <start> to <end> excluded
#   video \"<path>\" from <start> to <end> from <start> to <end>
# Several from/to pairs keep several sections of the video, played in order:
# what lies between them is skipped, and left out of the export.
# A video listed on several lines is played several times, one part each.
#
# \"subfolders 2\" opens the videos down to two levels of sub-folders
# (\"subfolders all\": every level). Videos listed below always stay.
#
# Paths are relative to this file (absolute paths work too).
# Times look like 7s, 3.4s, 3m45s, 1h02m03.5s or 01:02:03.5.
# The editor rewrites this file when clips are trimmed or excluded: only this
# header is kept from the comments.

";

/// A part of a video that plays: `from <start> to <end>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Section {
    pub start: Duration,
    /// `None`: until the end of the video.
    pub end: Option<Duration>,
}

impl Section {
    /// The whole video.
    pub const WHOLE: Self = Self {
        start: Duration::ZERO,
        end: None,
    };
}

/// One video's settings, as stored in the project file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The video's path: relative to the project folder (with `/`), or absolute.
    pub path: String,
    /// The sections that play, in order (never none). Only the last one may
    /// have no end.
    pub sections: Vec<Section>,
    /// Excluded videos are skipped during playback.
    pub excluded: bool,
}

impl Entry {
    /// An entry playing the whole video.
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            sections: vec![Section::WHOLE],
            excluded: false,
        }
    }
}

/// A line of the project file that could not be understood.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("line {line}: {message}")]
pub struct ParseError {
    pub line: usize,
    pub message: String,
}

/// What a project file says.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Document {
    /// How deep the videos are looked for; `None` when the file does not say.
    pub subfolders: Option<Subfolders>,
    pub entries: Vec<Entry>,
}

/// Reads the entries of a project file.
pub fn parse(text: &str) -> Result<Vec<Entry>, ParseError> {
    parse_document(text).map(|document| document.entries)
}

/// Reads a whole project file.
pub fn parse_document(text: &str) -> Result<Document, ParseError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut document = Document::default();
    for (index, line) in text.lines().enumerate() {
        let line_number = index + 1;
        let fail = |message: String| ParseError {
            line: line_number,
            message,
        };
        let tokens = tokenize(line).map_err(fail)?;
        if tokens.is_empty() {
            continue;
        }
        if tokens[0].is_word("subfolders") {
            if document.subfolders.is_some() {
                return Err(fail("`subfolders` is given twice".to_string()));
            }
            document.subfolders = Some(parse_subfolders(&tokens[1..]).map_err(fail)?);
            continue;
        }
        document.entries.push(parse_entry(&tokens).map_err(fail)?);
    }
    Ok(document)
}

/// `all`, or a number of levels.
fn parse_subfolders(tokens: &[Token]) -> Result<Subfolders, String> {
    match tokens {
        [value] if value.is_word("all") => Ok(Subfolders::All),
        [value] => value.text().parse().map(Subfolders::Levels).map_err(|_| {
            format!(
                "expected `all` or a number after `subfolders`, not `{}`",
                value.text()
            )
        }),
        _ => Err("expected a line like: subfolders 2 (or: subfolders all)".to_string()),
    }
}

/// Writes a project file listing `entries`, with an explanatory header.
pub fn serialize(entries: &[Entry]) -> String {
    serialize_document(&Document {
        subfolders: None,
        entries: entries.to_vec(),
    })
}

/// Writes a whole project file, with an explanatory header.
pub fn serialize_document(document: &Document) -> String {
    let entries = &document.entries;
    let quoted: Vec<String> = entries.iter().map(|entry| quote(&entry.path)).collect();
    let column = quoted
        .iter()
        .map(|path| path.chars().count())
        .max()
        .unwrap_or(0)
        .min(ALIGN_LIMIT);
    let mut out = String::from(HEADER);
    match document.subfolders {
        Some(Subfolders::All) => out.push_str("subfolders all\n\n"),
        Some(Subfolders::Levels(levels)) => {
            let _ = write!(out, "subfolders {levels}\n\n");
        }
        None => {}
    }
    for (entry, path) in entries.iter().zip(&quoted) {
        let padding = column.saturating_sub(path.chars().count());
        // Writing to a String cannot fail.
        let _ = write!(out, "video {path}{:padding$}", "");
        for section in &entry.sections {
            let _ = write!(out, " from {}", timecode::format_compact(section.start));
            if let Some(end) = section.end {
                let _ = write!(out, " to {}", timecode::format_compact(end));
            }
        }
        if entry.excluded {
            out.push_str(" excluded");
        }
        out.push('\n');
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Word(String),
    Quoted(String),
}

impl Token {
    fn text(&self) -> &str {
        match self {
            Token::Word(text) | Token::Quoted(text) => text,
        }
    }

    fn is_word(&self, keyword: &str) -> bool {
        matches!(self, Token::Word(word) if word.eq_ignore_ascii_case(keyword))
    }

    fn is_option(&self) -> bool {
        ["from", "to", "mask", "excluded"]
            .iter()
            .any(|keyword| self.is_word(keyword))
    }
}

/// Splits a line into words and quoted strings; a word starting with `#` begins a comment.
fn tokenize(line: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let mut chars = line.chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        match chars.peek() {
            None | Some('#') => return Ok(tokens),
            Some('"') => {
                chars.next();
                tokens.push(Token::Quoted(read_quoted(&mut chars)?));
            }
            Some(_) => {
                let mut word = String::new();
                while let Some(c) = chars.next_if(|c| !c.is_whitespace()) {
                    word.push(c);
                }
                tokens.push(Token::Word(word));
            }
        }
    }
}

/// Reads up to the closing quote. `\"` and `\\` are escapes; any other
/// backslash is kept as is, so Windows paths can be pasted unchanged.
fn read_quoted(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Result<String, String> {
    let mut text = String::new();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Ok(text),
            '\\' => match chars.next_if(|next| matches!(next, '"' | '\\')) {
                Some(escaped) => text.push(escaped),
                None => text.push('\\'),
            },
            other => text.push(other),
        }
    }
    Err("missing closing quote `\"`".to_string())
}

/// A `from` or a `to` of a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bound {
    From(Duration),
    To(Duration),
}

fn parse_entry(tokens: &[Token]) -> Result<Entry, String> {
    let rest = strip_video_keyword(tokens).ok_or_else(|| {
        "expected a line like: video \"folder/clip.mp4\" from 3.4s to 3m45s".to_string()
    })?;
    let (path, mut rest) = take_path(rest)?;
    let mut entry = Entry::new(path);
    let (mut bounds, mut masks) = (Vec::new(), Vec::new());
    while let Some((token, tail)) = rest.split_first() {
        rest = tail;
        if token.is_word("from") {
            bounds.push(Bound::From(take_time(&mut rest, "from")?));
        } else if token.is_word("to") {
            bounds.push(Bound::To(take_time(&mut rest, "to")?));
        } else if token.is_word("mask") {
            masks.push(take_mask(&mut rest)?);
        } else if token.is_word("excluded") {
            if std::mem::replace(&mut entry.excluded, true) {
                return Err("`excluded` is given twice".to_string());
            }
        } else {
            return Err(format!("unexpected `{}`", token.text()));
        }
    }
    entry.sections = sections_of(&bounds)?;
    // Earlier versions masked parts inside the video: they are cut out (unless
    // nothing would be left).
    let cut = masks
        .into_iter()
        .fold(entry.sections.clone(), |sections, mask| {
            cut_out(&sections, mask)
        });
    if !cut.is_empty() {
        entry.sections = cut;
    }
    Ok(entry)
}

/// The sections of a line, in the order written: each `from` starts one and
/// each `to` ends it. The first `from` may be left out (from the start of
/// the video), and so may the last `to` (to its end). A single section may
/// also be written the other way round: `to 9s from 1s`.
fn sections_of(bounds: &[Bound]) -> Result<Vec<Section>, String> {
    let compact = timecode::format_compact;
    let bounds = match *bounds {
        [Bound::To(end), Bound::From(start)] if end > start => {
            vec![Bound::From(start), Bound::To(end)]
        }
        _ => bounds.to_vec(),
    };
    let mut sections: Vec<Section> = Vec::new();
    let mut open: Option<Duration> = None;
    for bound in bounds {
        match bound {
            Bound::From(start) => {
                if open.is_some() {
                    return Err("`from` is given twice in a row: \
                                a section needs its `to` before the next `from`"
                        .to_string());
                }
                if let Some(Section { end: Some(end), .. }) = sections.last()
                    && start < *end
                {
                    return Err(format!(
                        "the sections must be in order: `from {}` comes before the end \
                         of the previous one ({})",
                        compact(start),
                        compact(*end)
                    ));
                }
                open = Some(start);
            }
            Bound::To(end) => {
                let start = match open.take() {
                    Some(start) => start,
                    None if sections.is_empty() => Duration::ZERO,
                    None => {
                        return Err("`to` is given twice in a row: \
                                    a section needs its `from` before the next `to`"
                            .to_string());
                    }
                };
                if end <= start {
                    return Err(format!(
                        "the end ({}) must come after the start ({})",
                        compact(end),
                        compact(start)
                    ));
                }
                sections.push(Section {
                    start,
                    end: Some(end),
                });
            }
        }
    }
    if let Some(start) = open {
        sections.push(Section { start, end: None });
    }
    if sections.is_empty() {
        sections.push(Section::WHOLE);
    }
    Ok(sections)
}

/// `sections` without the part from `from` to `to`.
fn cut_out(sections: &[Section], (from, to): (Duration, Duration)) -> Vec<Section> {
    let mut kept = Vec::new();
    for &section in sections {
        if section.start < from {
            let end = section.end.map_or(from, |end| end.min(from));
            kept.push(Section {
                start: section.start,
                end: Some(end),
            });
        }
        let start = section.start.max(to);
        if section.end.is_none_or(|end| start < end) {
            kept.push(Section {
                start,
                end: section.end,
            });
        }
    }
    kept
}

/// Accepts `video`, `-video` and `- video`.
fn strip_video_keyword(tokens: &[Token]) -> Option<&[Token]> {
    match tokens {
        [first, rest @ ..] if first.is_word("video") || first.is_word("-video") => Some(rest),
        [dash, video, rest @ ..] if dash.is_word("-") && video.is_word("video") => Some(rest),
        _ => None,
    }
}

/// A quoted path, or the words up to the first keyword.
fn take_path(tokens: &[Token]) -> Result<(String, &[Token]), String> {
    let missing = || "missing the video's path".to_string();
    match tokens.first() {
        Some(Token::Quoted(path)) if !path.is_empty() => Ok((path.clone(), &tokens[1..])),
        Some(Token::Word(_)) => {
            let count = tokens.iter().take_while(|token| !token.is_option()).count();
            if count == 0 {
                return Err(missing());
            }
            let path = tokens[..count]
                .iter()
                .map(Token::text)
                .collect::<Vec<_>>()
                .join(" ");
            Ok((path, &tokens[count..]))
        }
        _ => Err(missing()),
    }
}

fn take_time(rest: &mut &[Token], keyword: &str) -> Result<Duration, String> {
    let (token, tail) = rest
        .split_first()
        .ok_or_else(|| format!("`{keyword}` needs a time, for example: {keyword} 3m45s"))?;
    *rest = tail;
    timecode::parse(token.text()).map_err(|error| error.to_string())
}

/// `1m-1m30s`: the start and the end of a part masked by an earlier version.
fn take_mask(rest: &mut &[Token]) -> Result<(Duration, Duration), String> {
    let example = "`mask` needs a start and an end, for example: mask 1m-1m30s";
    let (token, tail) = rest.split_first().ok_or_else(|| example.to_string())?;
    *rest = tail;
    let (start, end) = token
        .text()
        .split_once('-')
        .ok_or_else(|| example.to_string())?;
    let start = timecode::parse(start).map_err(|error| error.to_string())?;
    let end = timecode::parse(end).map_err(|error| error.to_string())?;
    if end <= start {
        return Err(format!(
            "a masked part must end after it starts (mask {})",
            token.text()
        ));
    }
    Ok((start, end))
}

fn quote(path: &str) -> String {
    let mut quoted = String::with_capacity(path.len() + 2);
    quoted.push('"');
    for c in path.chars() {
        if matches!(c, '"' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(seconds: f64) -> Duration {
        Duration::from_secs_f64(seconds)
    }

    fn entry(path: &str, start: f64, end: Option<f64>, excluded: bool) -> Entry {
        Entry {
            path: path.to_string(),
            sections: vec![section(start, end)],
            excluded,
        }
    }

    fn section(start: f64, end: Option<f64>) -> Section {
        Section {
            start: secs(start),
            end: end.map(secs),
        }
    }

    #[test]
    fn reads_and_writes_several_sections() {
        let entries = parse("video a.mp4 from 2s to 1m from 1m30s to 9m from 10m\n").unwrap();
        assert_eq!(
            entries[0].sections,
            [
                section(2.0, Some(60.0)),
                section(90.0, Some(540.0)),
                section(600.0, None)
            ]
        );
        let text = serialize(&entries);
        assert!(
            text.contains("video \"a.mp4\" from 2s to 1m00s from 1m30s to 9m00s from 10m00s\n"),
            "{text}"
        );
        assert_eq!(parse(&text).unwrap(), entries, "read back the same");
        assert_eq!(
            parse("video a.mp4 to 2s from 5s").unwrap()[0].sections,
            [section(0.0, Some(2.0)), section(5.0, None)],
            "from the start, and to the end"
        );
        assert_eq!(
            parse("video a.mp4 from 1s to 2s from 2s to 3s").unwrap()[0].sections,
            [section(1.0, Some(2.0)), section(2.0, Some(3.0))],
            "touching sections are allowed (the editor joins them)"
        );
    }

    #[test]
    fn masks_of_earlier_versions_are_cut_out_of_the_sections() {
        let sections = |line: &str| parse(line).unwrap().remove(0).sections;
        assert_eq!(
            sections("video a.mp4 from 2s to 9m mask 1m-1m30s mask 10s-12.5s"),
            [
                section(2.0, Some(10.0)),
                section(12.5, Some(60.0)),
                section(90.0, Some(540.0))
            ]
        );
        assert_eq!(
            sections("video a.mp4 mask 0s-3s mask 5s-6s"),
            [section(3.0, Some(5.0)), section(6.0, None)],
            "to the end of the video"
        );
        assert_eq!(
            sections("video a.mp4 from 5s to 8s mask 1s-2s mask 7s-9s"),
            [section(5.0, Some(7.0))],
            "outside of the section, or across its end"
        );
        assert_eq!(
            sections("video a.mp4 from 5s to 8s mask 4s-9s"),
            [section(5.0, Some(8.0))],
            "a mask hiding everything is ignored"
        );
        assert!(!serialize(&parse("video a.mp4 mask 1s-2s").unwrap()).contains("mask"));
        for wrong in ["mask", "mask 10s", "mask 12s-10s", "mask a-b"] {
            assert!(parse(&format!("video a.mp4 {wrong}")).is_err(), "{wrong}");
        }
    }

    #[test]
    fn accepts_the_lines_of_the_specification_as_typed() {
        let text = "-video folder_one/video.something_else from 3.40s to 3m45s\n\
                    -video folder_two/video.other from 7s to 4m24s\n";
        assert_eq!(
            parse(text).unwrap(),
            [
                entry("folder_one/video.something_else", 3.4, Some(225.0), false),
                entry("folder_two/video.other", 7.0, Some(264.0), false),
            ]
        );
    }

    #[test]
    fn reads_quoted_paths_with_spaces_and_escapes() {
        let text = r#"video "Summer 2003/day \"one\".mov" from 1m to 2m excluded"#;
        assert_eq!(
            parse(text).unwrap(),
            [entry(
                r#"Summer 2003/day "one".mov"#,
                60.0,
                Some(120.0),
                true
            )]
        );
    }

    #[test]
    fn keeps_windows_backslashes_in_quoted_paths() {
        let text = r#"video "C:\videos\a.mp4""#;
        assert_eq!(parse(text).unwrap(), [Entry::new(r"C:\videos\a.mp4")]);
    }

    #[test]
    fn joins_unquoted_words_up_to_the_first_keyword() {
        assert_eq!(
            parse("video My Clip.mov to 10s").unwrap(),
            [entry("My Clip.mov", 0.0, Some(10.0), false)]
        );
        assert_eq!(parse("- video a.mp4").unwrap(), [Entry::new("a.mp4")]);
        assert_eq!(
            parse("VIDEO a.mp4 FROM 2s").unwrap(),
            [entry("a.mp4", 2.0, None, false)]
        );
    }

    #[test]
    fn options_may_come_in_any_order() {
        assert_eq!(
            parse("video a.mp4 excluded to 9s from 1s").unwrap(),
            [entry("a.mp4", 1.0, Some(9.0), true)]
        );
    }

    #[test]
    fn skips_comments_blank_lines_bom_and_crlf() {
        let text = "\u{feff}# header\r\n\r\n   \r\nvideo a.mp4 # trailing comment\r\nvideo \"b#1.mp4\"\r\n";
        assert_eq!(
            parse(text).unwrap(),
            [Entry::new("a.mp4"), Entry::new("b#1.mp4")]
        );
    }

    #[test]
    fn a_video_may_be_listed_several_times() {
        let entries = parse("video a.mp4 from 1s to 5s\nvideo a.mp4 from 20s to 30s\n").unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].sections[0].start, Duration::from_secs(20));
        assert_eq!(parse(&serialize(&entries)).unwrap(), entries);
    }

    #[test]
    fn remembers_how_deep_the_videos_are_looked_for() {
        let text = "subfolders 2\nvideo a.mp4 from 1s to 5s\n";
        let document = parse_document(text).unwrap();
        assert_eq!(document.subfolders, Some(Subfolders::Levels(2)));
        assert_eq!(document.entries.len(), 1);
        assert_eq!(parse_document(&serialize_document(&document)), Ok(document));
        let all = parse_document("Subfolders ALL").unwrap();
        assert_eq!(all.subfolders, Some(Subfolders::All));
        assert!(serialize_document(&all).contains("\nsubfolders all\n"));
        assert_eq!(parse_document("video a.mp4").unwrap().subfolders, None);
        for (text, message) in [
            ("subfolders", "expected a line like"),
            ("subfolders some", "expected `all` or a number"),
            ("subfolders 1\nsubfolders 2", "given twice"),
        ] {
            let error = parse_document(text).unwrap_err();
            assert!(error.message.contains(message), "{text:?} gave {error}");
        }
    }

    #[test]
    fn reports_errors_with_their_line_number() {
        let cases = [
            ("video a.mp4\nclip b.mp4", 2, "expected a line like"),
            ("video", 1, "missing the video's path"),
            ("video from 3s", 1, "missing the video's path"),
            ("video \"\"", 1, "missing the video's path"),
            ("video a.mp4 from", 1, "`from` needs a time"),
            ("video a.mp4 from 3x", 1, "invalid time `3x`"),
            ("video a.mp4 from 1s from 2s", 1, "`from` is given twice"),
            ("video a.mp4 to 5s to 6s", 1, "`to` is given twice"),
            (
                "video a.mp4 from 1s to 2s to 3s",
                1,
                "`to` is given twice in a row",
            ),
            (
                "video a.mp4 from 5s to 8s from 6s to 9s",
                1,
                "the sections must be in order: `from 6s`",
            ),
            (
                "video a.mp4 from 0s to 2s from 5s to 4s",
                1,
                "the end (4s) must come after the start (5s)",
            ),
            (
                "video a.mp4 excluded excluded",
                1,
                "`excluded` is given twice",
            ),
            ("video a.mp4 from 5s to 5s", 1, "must come after the start"),
            ("video \"a.mp4\" twice", 1, "unexpected `twice`"),
            ("video \"a.mp4", 1, "missing closing quote"),
        ];
        for (text, line, message) in cases {
            let error = parse(text).unwrap_err();
            assert_eq!(error.line, line, "{text:?}");
            assert!(error.message.contains(message), "{text:?} gave {error}");
        }
    }

    #[test]
    fn serializes_aligned_quoted_lines_after_a_header() {
        let text = serialize(&[
            entry("a.mp4", 0.0, Some(64.933), false),
            entry("folder/b.mov", 3.4, Some(225.0), true),
            entry("c.mkv", 1.0, None, false),
        ]);
        let lines: Vec<&str> = text
            .lines()
            .filter(|line| !line.starts_with('#') && !line.is_empty())
            .collect();
        assert_eq!(
            lines,
            [
                "video \"a.mp4\"        from 0s to 1m04.933s",
                "video \"folder/b.mov\" from 3.4s to 3m45s excluded",
                "video \"c.mkv\"        from 1s",
            ]
        );
        assert!(text.starts_with("# Archive Video Editor project."));
    }

    #[test]
    fn serialized_files_read_back_identically() {
        let entries = vec![
            entry("plain.mp4", 0.0, None, false),
            entry(
                "with space/and \"quotes\" and \\.avi",
                1.25,
                Some(3723.5),
                true,
            ),
            entry("/Volumes/Drive/abs.mov", 0.001, Some(0.002), false),
            entry("été/vidéo.mts", 59.999, Some(60.0), false),
        ];
        assert_eq!(parse(&serialize(&entries)).unwrap(), entries);
    }

    #[test]
    fn empty_project_serializes_to_the_header_only() {
        assert_eq!(parse(&serialize(&[])).unwrap(), []);
    }
}
