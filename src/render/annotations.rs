//! Folio annotations drawn over the rendered document (`--annotations`).
//!
//! Folio's engine anchors each pending annotation to a byte range of the raw
//! markdown; comrak's source positions say which bytes a text node came from.
//! Where the two meet, the text is styled the way the Folio app shows it, and
//! the annotation's comment and replies are printed after its paragraph.
//! Read-only: accepting and rejecting stay with `folio accept` / `folio reject`.

use crate::ansi::{styled, BOLD, DEFAULT_FG, DIM};
use crate::render::markdown::sanitize_control_chars;
use crate::render::{render_document, Config};
use folio::sidecar::{Annotation, AnnotationKind, Sidecar};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::Path;

const STRIKE_RED: &str = "\x1b[9;31m";
const GREEN: &str = "\x1b[32m";
const PURPLE_BG: &str = "\x1b[48;5;54m";
const PURPLE_BG_OFF: &str = "\x1b[49m";
const PURPLE: &str = "\x1b[38;5;141m";

/// A pending annotation and where it sits in the raw markdown.
pub struct Mark {
    pub number: usize,
    pub annotation: Annotation,
    /// Byte range in the markdown; `None` when it no longer anchors.
    pub range: Option<(usize, usize)>,
}

/// The annotations of one document, and which of them have been drawn so far.
pub struct Overlay {
    pub marks: Vec<Mark>,
    markdown: String,
    line_starts: Vec<usize>,
    /// Marks drawn inline whose notes are waiting for the end of the paragraph.
    pending_notes: RefCell<BTreeSet<usize>>,
    /// Marks drawn inline anywhere (so a point mark is drawn once).
    drawn: RefCell<BTreeSet<usize>>,
    /// Marks in a heading or table: not drawn, so their notes show the change.
    in_block: RefCell<BTreeSet<usize>>,
}

impl Overlay {
    /// The pending annotations in `file`'s sidecar, or `None` when it has none.
    pub fn load(file: &Path, markdown: &str) -> anyhow::Result<Option<Self>> {
        let sidecar_path = folio::location::folio_path(file);
        if !sidecar_path.exists() {
            return Ok(None);
        }
        // The error quotes the line of the sidecar that can't be read.
        let sidecar = Sidecar::load(&sidecar_path)
            .map_err(|e| anyhow::anyhow!(sanitize_control_chars(&e.to_string())))?;
        Ok(Self::new(markdown, sidecar.annotations))
    }

    pub fn new(markdown: &str, annotations: Vec<Annotation>) -> Option<Self> {
        let mut marks: Vec<Mark> = annotations
            .into_iter()
            .filter(|a| !a.resolved)
            // Anchored as written, as that is what the text is searched for.
            .map(|a| Mark { number: 0, range: a.anchor(markdown), annotation: sanitized(a) })
            .collect();
        if marks.is_empty() {
            return None;
        }
        // Number in document order, unanchored last (as the app parks them).
        marks.sort_by_key(|m| m.range.map_or(usize::MAX, |(from, _)| from));
        for (i, m) in marks.iter_mut().enumerate() {
            m.number = i + 1;
        }
        let line_starts = std::iter::once(0)
            .chain(markdown.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        Some(Self {
            marks,
            markdown: markdown.to_string(),
            line_starts,
            pending_notes: RefCell::new(BTreeSet::new()),
            drawn: RefCell::new(BTreeSet::new()),
            in_block: RefCell::new(BTreeSet::new()),
        })
    }

    /// The byte range of a comrak source position (1-based lines and byte
    /// columns, end inclusive).
    pub fn byte_range(&self, sp: comrak::nodes::Sourcepos) -> Option<(usize, usize)> {
        let start = self.line_starts.get(sp.start.line.checked_sub(1)?)? + sp.start.column.checked_sub(1)?;
        let end = self.line_starts.get(sp.end.line.checked_sub(1)?)? + sp.end.column;
        (start <= end).then_some((start, end))
    }

    /// `text`, which comrak parsed from `markdown[start..end]`, with the
    /// annotations that fall in that range drawn into it. `fg` is the colour
    /// to go back to after a coloured span (a heading's, or `DEFAULT_FG`).
    pub fn style_text(&self, text: &str, start: usize, end: usize, fg: &str) -> String {
        let source = self.markdown.get(start..end).unwrap_or("");
        // Where each source byte lands in `text`; `None` when they can't be
        // lined up, and then the whole node is styled instead.
        let align = align(text, source);
        let to_text = |raw: usize| match &align {
            Some(map) => map.iter().find(|a| a.source >= raw - start).map_or(text.len(), |a| a.text),
            None => 0,
        };
        let mut cuts: Vec<(usize, Event)> = Vec::new();
        for m in &self.marks {
            let Some((from, to)) = m.range else { continue };
            if from == to {
                // A point (insert, or a comment with no target). Drawn once,
                // in the first text node that contains it.
                if from < start || from > end || self.drawn.borrow().contains(&m.number) {
                    continue;
                }
                let at = if align.is_some() { to_text(from) } else { text.len() };
                cuts.push((at, Event::Point(m.number)));
            } else {
                if to <= start || from >= end {
                    continue;
                }
                let (a, b) = if align.is_some() {
                    (to_text(from.max(start)), to_text(to.min(end)))
                } else {
                    (0, text.len())
                };
                cuts.push((a, Event::Open(m.number)));
                // A mark across several nodes (say, into bold) gets its
                // marker and replacement once, where it ends.
                cuts.push((b, Event::Close { number: m.number, marker: if to <= end { Marker::Here } else { Marker::Later } }));
            }
            self.drawn.borrow_mut().insert(m.number);
            self.pending_notes.borrow_mut().insert(m.number);
        }
        if cuts.is_empty() {
            return text.to_string();
        }
        // Closes before points before opens at the same offset.
        cuts.sort_by_key(|(at, e)| (*at, e.order()));

        let mut out = String::new();
        let mut pos = 0;
        for (at, event) in cuts {
            let at = floor_char_boundary(text, at);
            out.push_str(&text[pos.min(at)..at]);
            pos = pos.max(at);
            let mark = &self.marks[event.number() - 1];
            match event {
                Event::Open(_) => out.push_str(open_style(&mark.annotation.kind)),
                Event::Close { marker: place, .. } => {
                    out.push_str(&close_style(&mark.annotation.kind, fg));
                    if place == Marker::Later {
                        continue;
                    }
                    if let (AnnotationKind::Replace, Some(r)) = (&mark.annotation.kind, &mark.annotation.replacement) {
                        out.push_str(&format!("{GREEN}{r}{fg}"));
                    }
                    out.push_str(&marker(mark.number, fg));
                }
                Event::Point(_) => {
                    if let (AnnotationKind::Insert, Some(r)) = (&mark.annotation.kind, &mark.annotation.replacement) {
                        out.push_str(&format!("{GREEN}{r}{fg}"));
                    }
                    out.push_str(&marker(mark.number, fg));
                }
            }
        }
        out.push_str(&text[pos..]);
        out
    }

    /// Claim the marks inside a heading or table that its text didn't draw
    /// (one across two cells, say), so their notes follow it, not the end.
    pub fn claim_block(&self, start: usize, end: usize) {
        for m in &self.marks {
            let Some((from, to)) = m.range else { continue };
            if from >= start && to <= end && self.drawn.borrow_mut().insert(m.number) {
                self.pending_notes.borrow_mut().insert(m.number);
                self.in_block.borrow_mut().insert(m.number);
            }
        }
    }

    /// The notes of the marks drawn since the last call, for after a paragraph.
    pub fn take_notes(&self, indent: usize, config: &Config) -> String {
        let numbers = std::mem::take(&mut *self.pending_notes.borrow_mut());
        let in_block = self.in_block.borrow();
        numbers.iter().map(|n| note(&self.marks[n - 1], in_block.contains(n), indent, config)).collect()
    }

    /// Annotations that were never drawn inline: they no longer anchor, or
    /// they sit in text that isn't rendered (code blocks, raw HTML).
    pub fn leftovers(&self, config: &Config) -> String {
        let width = usize::from(config.width);
        let drawn = self.drawn.borrow();
        let rest: Vec<&Mark> = self.marks.iter().filter(|m| !drawn.contains(&m.number)).collect();
        if rest.is_empty() {
            return String::new();
        }
        let mut out = format!("{}\n", styled(DIM, "─".repeat(width.min(40))));
        for m in rest {
            let why = if m.range.is_none() { "not found in document" } else { "not shown inline" };
            out.push_str(&format!("{} {}\n", number_label(m.number), styled(DIM, why)));
            out.push_str(&note(m, true, 0, config));
        }
        out
    }
}

/// `a` with no control characters in its text, all of which can end up in the
/// terminal: a sidecar is no more trusted than the document it belongs to.
fn sanitized(mut a: Annotation) -> Annotation {
    let own = [&mut a.id, &mut a.author, &mut a.context_before];
    let optional = [&mut a.target, &mut a.replacement, &mut a.comment].into_iter().flatten();
    let replies = a.replies.iter_mut().flat_map(|r| [&mut r.author, &mut r.body]);
    for text in own.into_iter().chain(optional).chain(replies) {
        *text = sanitize_control_chars(text);
    }
    a
}

/// Where a mark's number and replacement go, for a mark that ends a text node.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Marker {
    /// The mark ends here too.
    Here,
    /// The mark goes on in a later node.
    Later,
}

/// What is drawn at a place in the text, for the mark with this number.
#[derive(Clone, Copy)]
enum Event {
    Close { number: usize, marker: Marker },
    Point(usize),
    Open(usize),
}

impl Event {
    fn number(self) -> usize {
        match self {
            Event::Open(number) | Event::Close { number, .. } | Event::Point(number) => number,
        }
    }

    /// Which of the events at one offset goes first.
    fn order(self) -> u8 {
        match self {
            Event::Close { .. } => 0,
            Event::Point(_) => 1,
            Event::Open(_) => 2,
        }
    }
}

// Each style is switched off with its own code, never a full reset, so the
// bold or italic of the text around the annotation survives it.
fn open_style(kind: &AnnotationKind) -> &'static str {
    match kind {
        AnnotationKind::Replace | AnnotationKind::Delete => STRIKE_RED,
        AnnotationKind::Highlight | AnnotationKind::Comment => PURPLE_BG,
        AnnotationKind::Insert => "",
    }
}

fn close_style(kind: &AnnotationKind, fg: &str) -> String {
    match kind {
        AnnotationKind::Replace | AnnotationKind::Delete => format!("\x1b[29m{fg}"),
        AnnotationKind::Highlight | AnnotationKind::Comment => PURPLE_BG_OFF.to_string(),
        AnnotationKind::Insert => String::new(),
    }
}

fn marker(number: usize, fg: &str) -> String {
    format!("{PURPLE}[{number}]{fg}")
}

/// `[n]` ahead of a note, outside the text.
fn number_label(number: usize) -> String {
    styled(PURPLE, format!("[{number}]"))
}

/// `[n] kind · source/author`, the change itself when it isn't drawn in the
/// text (`show_change`), the comment, then its replies, in a purple bar.
fn note(mark: &Mark, show_change: bool, indent: usize, config: &Config) -> String {
    let a = &mark.annotation;
    let prefix = format!("{}{} ", " ".repeat(indent), styled(PURPLE, "┃"));
    let wrap_width = usize::from(config.width).saturating_sub(indent + 2);
    let mut lines = vec![format!(
        "{} {} {}",
        number_label(mark.number),
        styled(BOLD, &a.kind),
        styled(DIM, format!("· {}/{} · {}", a.source, a.author, a.id))
    )];
    if show_change {
        lines.push(change(a));
    }
    if let Some(c) = &a.comment {
        lines.push(markdown(c, wrap_width, config));
    }
    for r in &a.replies {
        lines.push(format!("{} {}", styled(DIM, format!("↳ {}/{}:", r.source, r.author)), markdown(&r.body, wrap_width, config)));
    }
    let mut out = String::new();
    for line in lines.join("\n").lines() {
        out.push_str(&format!("{prefix}{line}\n"));
    }
    out.push('\n');
    out
}

/// What the annotation does, styled as it would be in the text: “old” → “new”.
fn change(a: &Annotation) -> String {
    let target = a.target.as_deref().unwrap_or("");
    let replacement = a.replacement.as_deref().unwrap_or("");
    let marked = format!("{}{target}{}", open_style(&a.kind), close_style(&a.kind, DEFAULT_FG));
    match a.kind {
        AnnotationKind::Replace => format!("{marked} → {GREEN}{replacement}{DEFAULT_FG}"),
        AnnotationKind::Insert => {
            format!("{} {GREEN}+ {replacement}{DEFAULT_FG}", styled(DIM, format!("after “{}”", a.context_before)))
        }
        AnnotationKind::Delete | AnnotationKind::Highlight | AnnotationKind::Comment => marked,
    }
}

/// A comment or reply body, which is markdown, rendered to `width` columns
/// with the document's theme and background (`doc`), so its code and colours
/// match the text around it.
fn markdown(text: &str, width: usize, doc: &Config) -> String {
    let config = Config {
        width: width.max(20) as u16,
        images: false,
        mermaid: None,
        plantuml: None,
        annotations: false,
        overlay: None,
        ..doc.clone()
    };
    render_document(text, None, &config).trim().to_string()
}

/// A place in a text node, as a byte offset in its text and in its source.
#[derive(Debug, PartialEq, Eq)]
struct Aligned {
    text: usize,
    source: usize,
}

/// The places at each char of `text` and at its end, walking
/// `text` and the markdown it was parsed from in step: entities (`&amp;`) and
/// backslash escapes are where the two differ.
fn align(text: &str, source: &str) -> Option<Vec<Aligned>> {
    let mut map = Vec::with_capacity(text.len() + 1);
    let mut src = 0;
    for (t, ch) in text.char_indices() {
        let rest = &source[src..];
        let width = if let Some(n) = entity_len(rest) {
            n
        } else if rest.starts_with(ch) {
            ch.len_utf8()
        } else if rest.starts_with('\\') && rest[1..].starts_with(ch) {
            1 + ch.len_utf8()
        } else {
            return None;
        };
        map.push(Aligned { text: t, source: src });
        src += width;
    }
    map.push(Aligned { text: text.len(), source: src });
    Some(map)
}

/// The length of the entity (`&amp;`, `&#38;`) `s` starts with, if any.
fn entity_len(s: &str) -> Option<usize> {
    let body = s.strip_prefix('&')?;
    let n = body.find(';').filter(|&n| n > 0 && n <= 32)?;
    body[..n].chars().all(|c| c.is_ascii_alphanumeric() || c == '#').then_some(n + 2)
}

fn floor_char_boundary(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::Background;
    use folio::sidecar::AnnotationSource;
    use std::rc::Rc;

    const STRIKE_RED_OFF: &str = "\x1b[29m\x1b[39m";
    const GREEN_OFF: &str = DEFAULT_FG;

    fn ann(kind: AnnotationKind, context_before: &str, target: Option<&str>, replacement: Option<&str>) -> Annotation {
        Annotation {
            id: format!("ann_{context_before}"),
            kind,
            source: AnnotationSource::Agent,
            author: "claude".into(),
            context_before: context_before.into(),
            target: target.map(Into::into),
            replacement: replacement.map(Into::into),
            comment: Some("why".into()),
            created: String::new(),
            resolved: false,
            resolved_as: None,
            resolved_at: None,
            replies: Vec::new(),
        }
    }

    fn render(md: &str, annotations: Vec<Annotation>) -> String {
        render_on(md, annotations, "", Background::Dark)
    }

    fn render_on(md: &str, annotations: Vec<Annotation>, theme: &str, background: Background) -> String {
        let config = Config {
            theme: theme.into(),
            background,
            annotations: true,
            overlay: Overlay::new(md, annotations).map(Rc::new),
            ..Config::text_only(200)
        };
        render_document(md, None, &config)
    }

    #[test]
    fn comments_and_replies_are_rendered_as_markdown() {
        let mut a = ann(AnnotationKind::Comment, "Body", None, None);
        a.comment = Some("Use **bold** and `code`.\n\n- one\n- two".into());
        a.replies.push(folio::sidecar::ThreadReply {
            id: "r1".into(),
            author: "me".into(),
            source: AnnotationSource::Local,
            body: "*thanks*".into(),
            created: String::new(),
        });
        let out = render("Body.\n", vec![a]);
        assert!(!out.contains("**bold**") && !out.contains("`code`") && !out.contains("*thanks*"), "{out:?}");
        assert!(out.contains("\x1b[1mbold"), "{out:?}");
        assert!(out.contains("one") && out.contains("two"), "{out:?}");
        let list = out.lines().filter(|l| l.contains("one") || l.contains("two")).count();
        assert_eq!(list, 2, "{out:?}");
    }

    #[test]
    fn comments_follow_the_documents_theme() {
        // A light terminal gets the light theme in the document; a comment's code
        // must not stay on the dark one, or it is unreadable beside the text.
        let code = "```rust\nlet x = 1;\n```";
        let highlighted = |theme: &str, background| {
            let mut a = ann(AnnotationKind::Comment, "Body", None, None);
            a.comment = Some(code.into());
            let out = render_on("Body.\n", vec![a], theme, background);
            let doc = render_on(&format!("{code}\n"), Vec::new(), theme, background);
            let row = |s: &str| s.lines().find(|l| l.contains("let")).map(|l| l[l.find('│').unwrap()..].to_string());
            (row(&out), row(&doc))
        };
        let (light_note, light_doc) = highlighted("base16-ocean.light", Background::Light);
        let (dark_note, _) = highlighted("base16-ocean.dark", Background::Dark);
        assert!(light_note.is_some(), "no code row in the note");
        assert_eq!(light_note, light_doc, "the note's code is not highlighted like the document's");
        assert_ne!(light_note, dark_note, "the note ignores the theme");
    }

    #[test]
    fn align_steps_over_entities_and_escapes() {
        let map = align("a & b*", "a &amp; b\\*").unwrap();
        let map: Vec<(usize, usize)> = map.iter().map(|a| (a.text, a.source)).collect();
        assert_eq!(map, vec![(0, 0), (1, 1), (2, 2), (3, 7), (4, 8), (5, 9), (6, 11)]);
    }

    #[test]
    fn align_gives_up_when_text_and_source_differ() {
        assert!(align("abc", "xyz").is_none());
    }

    #[test]
    fn replace_strikes_the_target_and_shows_the_replacement() {
        let out = render("Ship it today.\n", vec![ann(AnnotationKind::Replace, "Ship it ", Some("today"), Some("tomorrow"))]);
        assert!(out.contains(&format!("Ship it {STRIKE_RED}today{STRIKE_RED_OFF}{GREEN}tomorrow{GREEN_OFF}{}", marker(1, DEFAULT_FG))), "{out:?}");
        assert!(out.contains("[1]\x1b[0m \x1b[1mreplace"), "note follows the paragraph: {out:?}");
    }

    #[test]
    fn a_mark_into_bold_keeps_the_bold_and_is_numbered_once() {
        let out = render("A **bold** word.\n", vec![ann(AnnotationKind::Delete, "A ", Some("bold word"), None)]);
        assert!(out.contains(&format!("\x1b[1m{STRIKE_RED}bold{STRIKE_RED_OFF}\x1b[22m{STRIKE_RED} word{STRIKE_RED_OFF}{}", marker(1, DEFAULT_FG))), "{out:?}");
        assert_eq!(out.matches(&marker(1, DEFAULT_FG)).count(), 1, "{out:?}");
    }

    #[test]
    fn a_mark_after_an_entity_lands_on_its_words() {
        let out = render("Fish &amp; chips here.\n", vec![ann(AnnotationKind::Highlight, "Fish & ", Some("chips"), None)]);
        assert!(out.contains(&format!("Fish & {PURPLE_BG}chips{PURPLE_BG_OFF}")), "{out:?}");
    }

    #[test]
    fn an_insert_is_drawn_once_at_its_point() {
        let out = render("Back up the tables first.\n", vec![ann(AnnotationKind::Insert, "the tables", None, Some(" and logs"))]);
        assert!(out.contains(&format!("the tables{GREEN} and logs{GREEN_OFF}{} first.", marker(1, DEFAULT_FG))), "{out:?}");
        assert_eq!(out.matches(" and logs").count(), 1, "{out:?}");
    }

    #[test]
    fn unanchored_annotations_are_listed_at_the_end() {
        let out = render("Body.\n", vec![ann(AnnotationKind::Delete, "Gone ", Some("text"), None)]);
        assert!(out.contains("not found in document"), "{out:?}");
        assert!(out.contains(&format!("{STRIKE_RED}text{STRIKE_RED_OFF}")), "{out:?}");
    }

    #[test]
    fn a_heading_annotation_is_drawn_in_it_and_noted_under_it() {
        let out = render("## Old title\n\nBody.\n", vec![ann(AnnotationKind::Replace, "", Some("Old"), Some("New"))]);
        // The heading's cyan comes back after the replacement and the marker.
        let cyan = "\x1b[36m";
        assert!(out.contains(&format!("{STRIKE_RED}Old\x1b[29m{cyan}{GREEN}New{cyan}{} title", marker(1, cyan))), "{out:?}");
        // "OldNew[1] title" is 15 columns; a level-2 underline is 2 longer.
        assert!(out.contains(&"─".repeat(17)) && !out.contains(&"─".repeat(18)), "underline fits the heading: {out:?}");
        let note = out.find("[1]\x1b[0m \x1b[1mreplace").expect("note");
        assert!(note < out.find("Body.").unwrap(), "{out:?}");
        assert!(!out.contains(" → "), "drawn in the heading, so not repeated in the note: {out:?}");
    }

    #[test]
    fn a_table_annotation_is_noted_under_the_table() {
        let md = "| Step | Owner |\n|---|---|\n| Migrate | Ann |\n\nAfter.\n";
        let out = render(md, vec![ann(AnnotationKind::Replace, "StepOwnerMigrate", Some("Ann"), Some("Bo"))]);
        assert!(out.contains(&format!("{STRIKE_RED}Ann{STRIKE_RED_OFF}{GREEN}Bo{GREEN_OFF}{}", marker(1, DEFAULT_FG))), "drawn in the cell: {out:?}");
        let note = out.find("[1]\x1b[0m \x1b[1mreplace").expect("note");
        assert!(out.find('└').unwrap() < note && note < out.find("After.").unwrap(), "{out:?}");
        // The borders still line up around the wider cell.
        let rows: Vec<usize> = out.lines().filter(|l| l.contains('│') || l.contains('┌')).map(crate::ansi::visible_len).collect();
        assert!(rows.windows(2).all(|w| w[0] == w[1]), "{rows:?} in {out:?}");
    }

    #[test]
    fn a_table_keeps_its_line_breaks_and_footnotes_beside_an_annotation() {
        let md = "| Step |\n|---|\n| one<br>two[^n] |\n\n[^n]: note\n";
        let out = render(md, vec![ann(AnnotationKind::Highlight, "", Some("one"), None)]);
        assert!(out.contains(&format!("{PURPLE_BG}one{PURPLE_BG_OFF}{} two[n]", marker(1, DEFAULT_FG))), "{out:?}");
    }

    const PAYLOAD: &str = "\x1b]0;pwned\x07\u{9b}2J";

    #[test]
    fn a_sidecar_cannot_send_escape_sequences() {
        let evil = |field: &str| format!("{field}{PAYLOAD}");
        for kind in [
            AnnotationKind::Replace,
            AnnotationKind::Delete,
            AnnotationKind::Insert,
            AnnotationKind::Highlight,
            AnnotationKind::Comment,
        ] {
            // Drawn in the text, where it anchors, and listed at the end.
            let inline = ann(kind.clone(), "Ship it ", Some("today"), Some(&evil("replacement")));
            let mut leftover = ann(kind.clone(), &evil("before"), Some(&evil("target")), Some(&evil("replacement")));
            leftover.id = evil("id");
            leftover.author = evil("author");
            leftover.comment = Some(evil("comment"));
            leftover.replies.push(folio::sidecar::ThreadReply {
                id: "r1".into(),
                author: evil("replier"),
                source: AnnotationSource::Local,
                body: evil("reply"),
                created: String::new(),
            });
            let out = render("Ship it today.\n", vec![inline, leftover]);
            assert!(out.contains("not found in document"), "{kind}: {out:?}");
            for field in ["id", "author", "comment", "replier", "reply"] {
                assert!(out.contains(&format!("{field}\u{FFFD}]0;pwned")), "{kind}: no {field} in {out:?}");
            }
            assert!(!out.contains("\x1b]") && !out.contains(['\x07', '\u{9b}']), "{kind}: {out:?}");
        }
    }

    #[test]
    fn an_annotation_on_text_with_control_characters_still_anchors() {
        let a = ann(AnnotationKind::Delete, "Ship ", Some("i\x07t"), None);
        let overlay = Overlay::new("Ship i\x07t today.\n", vec![a]).unwrap();
        assert_eq!(overlay.marks[0].range, Some((5, 8)));
    }

    #[test]
    fn an_unreadable_sidecar_is_reported_without_its_escape_sequences() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.md");
        let sidecar = folio::location::folio_path(&file);
        std::fs::create_dir_all(sidecar.parent().unwrap()).unwrap();
        std::fs::write(&sidecar, format!("{{\"version\": {PAYLOAD}}}")).unwrap();
        let error = Overlay::load(&file, "x\n").err().expect("the sidecar is invalid").to_string();
        assert!(error.contains("\u{FFFD}]0;pwned"), "{error:?}");
        assert!(!error.contains(['\x1b', '\x07', '\u{9b}']), "{error:?}");
    }

    #[test]
    fn resolved_annotations_are_not_shown() {
        let mut a = ann(AnnotationKind::Delete, "Ship it ", Some("today"), None);
        a.resolved = true;
        assert!(Overlay::new("Ship it today.\n", vec![a]).is_none());
    }
}
