//! The SQL pane.
//!
//! Two things here are not optional, and Phase 0's S2 spike is why: the
//! layouter's output is memoised on `(text_hash, wrap_width)`, and highlighting
//! comes from the parser's own lexer. Without the cache we would re-highlight
//! and re-lay-out an unchanged document sixty times a second; with a second
//! tokenizer the colours and the diagram would eventually disagree.
//!
//! S2 also measured where the time goes: at 106 KB in a browser, 0.97 ms is
//! ours and 6.48 ms is egui laying out every glyph in the document. So there is
//! nothing to win by making the tokenizer incremental, and the ceiling is
//! egui's: about two hundred bytes for every character laid out. A dump that
//! brought its rows along is past that ceiling, so beyond [`EDITABLE`] the pane
//! lays out only the lines on screen and stops taking keys.

use std::sync::Arc;

use draft_ddl::{Span, Token};
use draft_view::Syntax;
use egui::text::{LayoutJob, TextFormat};
use egui::{FontFamily, FontId, Galley, TextBuffer, TextWrapMode, Ui};

/// How long after the last keystroke the schema is re-parsed.
///
/// Long enough that a burst of typing costs one re-layout rather than thirty,
/// short enough that it reads as "while I type" rather than "when I stop".
pub const DEBOUNCE: f64 = 0.18;

/// The longest script the pane edits. At three thousand tables a browser spends
/// about 90 ms on a letter; five times that text took 2.5 GB, and twenty times
/// ended the page.
pub const EDITABLE: usize = 1_000_000;

/// How much of one line the reading view lays out. A dump writes a table's rows
/// as a single line of up to a megabyte.
const LINE: usize = 2_000;

pub struct Editor {
    cache: Cache,
    long: Option<Long>,
    /// When the text was last touched, in `Context::input(|i| i.time)`.
    /// `None` means everything derived from it is up to date.
    dirty_since: Option<f64>,
    font: FontId,
}

impl Default for Editor {
    fn default() -> Self {
        Self {
            cache: Cache::default(),
            long: None,
            dirty_since: None,
            font: FontId::new(12.5, FontFamily::Monospace),
        }
    }
}

#[derive(Default)]
struct Cache {
    key: Option<(u64, u32, u8)>,
    galley: Option<Arc<Galley>>,
}

/// A script too long to edit, indexed once so that a frame costs only the lines
/// it shows.
struct Long {
    /// Where the text is and how long: enough to notice another document.
    /// Edits in place go through [`Editor::invalidate`].
    key: (usize, usize),
    /// Where each line starts, and where the text ends.
    lines: Vec<usize>,
    tokens: Vec<(Span, Token)>,
}

impl Long {
    fn key(text: &str) -> (usize, usize) {
        (text.as_ptr() as usize, text.len())
    }

    fn new(text: &str) -> Self {
        let breaks = text.bytes().enumerate().filter(|&(_, b)| b == b'\n');
        let mut lines: Vec<usize> = std::iter::once(0)
            .chain(breaks.map(|(i, _)| i + 1))
            .collect();
        lines.push(text.len());
        Self {
            key: Self::key(text),
            lines,
            tokens: draft_ddl::highlight(text),
        }
    }

    fn rows(&self) -> usize {
        self.lines.len() - 1
    }

    /// One line, coloured, and cut where it stops being something to read.
    fn line(&self, row: usize, text: &str, font: &FontId, syntax: &Syntax) -> LayoutJob {
        let start = self.lines[row];
        let whole = text[start..self.lines[row + 1]].trim_end_matches(['\n', '\r']);
        let shown = whole.floor_char_boundary(LINE);
        let end = start + shown;

        let mut job = LayoutJob::default();
        let mut put = |part: &str, token| {
            let color = syntax.of(token);
            job.append(part, 0.0, TextFormat::simple(font.clone(), color));
        };
        let first = self.tokens.partition_point(|(span, _)| span.end <= start);
        for (span, token) in &self.tokens[first..] {
            if span.start >= end {
                break;
            }
            put(&text[span.start.max(start)..span.end.min(end)], *token);
        }
        if shown < whole.len() {
            put(" …", Token::Comment);
        }
        job
    }
}

fn hash(s: &str) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

impl Cache {
    fn layout(
        &mut self,
        ui: &Ui,
        text: &str,
        wrap_width: f32,
        font: &FontId,
        syntax: &Syntax,
        theme_key: u8,
    ) -> Arc<Galley> {
        let key = (hash(text), wrap_width.to_bits(), theme_key);
        if self.key == Some(key)
            && let Some(galley) = &self.galley
        {
            return galley.clone();
        }

        // Pasted into the pane this frame. The next one shows it as a [`Long`],
        // so nothing here has to be drawn, only survived.
        let text = if text.len() > EDITABLE { "" } else { text };

        let mut job = LayoutJob::default();
        for (span, token) in draft_ddl::highlight(text) {
            job.append(
                span.text(text),
                0.0,
                TextFormat {
                    font_id: font.clone(),
                    color: syntax.of(token),
                    ..Default::default()
                },
            );
        }
        // A SQL editor does not soft-wrap: long lines scroll sideways, as in
        // every code editor. S2 measured this as performance-neutral (2.12 ms
        // vs 2.10 ms), so it is a behaviour choice, not an optimisation.
        job.wrap.max_width = f32::INFINITY;

        let galley = ui.ctx().fonts_mut(|fonts| fonts.layout_job(job));
        self.key = Some(key);
        self.galley = Some(galley.clone());
        galley
    }
}

impl Editor {
    /// Draw the pane. `sql` is edited in place; the caller decides when to act
    /// on the change.
    pub fn show(&mut self, ui: &mut egui::Ui, sql: &mut String, syntax: &Syntax, dark: bool) {
        if sql.len() > EDITABLE {
            self.cache = Cache::default();
            return self.read(ui, sql, syntax);
        }
        self.long = None;
        let font = self.font.clone();
        let theme_key = u8::from(dark);
        let cache = &mut self.cache;
        let mut layouter = |ui: &Ui, buffer: &dyn TextBuffer, wrap_width: f32| {
            cache.layout(ui, buffer.as_str(), wrap_width, &font, syntax, theme_key)
        };

        let response = egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(sql)
                        .code_editor()
                        // The panel already paints the background; a second
                        // frame inside it would draw a box around the text.
                        .frame(egui::Frame::NONE)
                        .desired_width(f32::INFINITY)
                        .desired_rows(1)
                        .layouter(&mut layouter),
                )
            })
            .inner;

        if response.changed() {
            // The text edit keeps up to a hundred copies of the script for an
            // undo that `App::intercept` never lets it perform.
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), response.id) {
                state.clear_undoer();
            }
            self.dirty_since = Some(ui.ctx().input(|i| i.time));
        }
    }

    /// The script as something to look at: the lines on screen and no others.
    fn read(&mut self, ui: &mut egui::Ui, sql: &str, syntax: &Syntax) {
        if self.long.as_ref().is_none_or(|l| l.key != Long::key(sql)) {
            self.long = Some(Long::new(sql));
        }
        let Some(long) = &self.long else { return };

        egui::Panel::top("read-only")
            .frame(egui::Frame::new().inner_margin(8.0))
            .show(ui, |ui| {
                ui.label(
                    "Read-only: this script is over 1 MB. Double-click a name on the \
                     diagram to change it here.",
                );
            });
        let height = ui.fonts_mut(|f| f.row_height(&self.font));
        egui::Frame::new().inner_margin(4.0).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::both().auto_shrink(false).show_rows(
                ui,
                height,
                long.rows(),
                |ui, rows| {
                    ui.style_mut().wrap_mode = Some(TextWrapMode::Extend);
                    for row in rows {
                        ui.label(long.line(row, sql, &self.font, syntax));
                    }
                },
            );
        });
    }

    /// True once the text has settled for [`DEBOUNCE`]. Clears the flag, so a
    /// caller that asks is expected to act.
    pub fn take_settled(&mut self, now: f64) -> bool {
        match self.dirty_since {
            Some(at) if now - at >= DEBOUNCE => {
                self.dirty_since = None;
                true
            }
            _ => false,
        }
    }

    /// Whether a re-parse is still owed, so the app can keep asking for frames
    /// rather than waiting for the next stray input event.
    pub fn is_pending(&self) -> bool {
        self.dirty_since.is_some()
    }

    /// Report a change made to the text from outside the `TextEdit`. The
    /// measurement run types without a keyboard, and the debounce has to treat
    /// that exactly as it treats a real keystroke or it would be measuring a
    /// different code path than the one that ships.
    pub fn mark_dirty(&mut self, now: f64) {
        self.dirty_since = Some(now);
    }

    /// Forget everything derived from the text or its colours.
    pub fn invalidate(&mut self) {
        self.cache = Cache::default();
        self.long = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reading view colours a line from the tokens of the whole script, so
    /// every line has to come back as it was written, the ones inside a string
    /// that spans several included.
    #[test]
    fn the_reading_view_shows_every_line_as_written() {
        let text = "-- 註解\r\nINSERT INTO t VALUES ('one\ntwo', 3);\n\nEND";
        let long = Long::new(text);
        let (font, syntax) = (FontId::monospace(12.0), Syntax::dark());
        let shown: Vec<String> = (0..long.rows())
            .map(|row| long.line(row, text, &font, &syntax).text)
            .collect();
        assert_eq!(shown, text.lines().collect::<Vec<_>>());

        let literal = long.line(2, text, &font, &syntax).sections[0].format.color;
        assert_eq!(literal, syntax.literal, "the string was forgotten");
    }

    #[test]
    fn a_line_of_a_megabyte_is_cut_between_characters() {
        let text = "表".repeat(400_000);
        let long = Long::new(&text);
        let line = long.line(0, &text, &FontId::monospace(12.0), &Syntax::dark());
        assert!(line.text.len() <= LINE + 4, "{} bytes", line.text.len());
        assert!(line.text.ends_with('…'));
    }

    /// A burst of typing must cost one re-parse, not one per keystroke, and the
    /// re-parse must actually arrive once the burst ends.
    #[test]
    fn the_debounce_fires_once_after_typing_stops() {
        let mut editor = Editor::default();
        let mut now = 100.0;

        for _ in 0..20 {
            editor.dirty_since = Some(now);
            now += 0.03;
            assert!(!editor.take_settled(now), "fired mid-burst at {now}");
        }
        assert!(editor.is_pending());

        now += DEBOUNCE;
        assert!(editor.take_settled(now), "never fired after the burst");
        assert!(!editor.is_pending());
        assert!(
            !editor.take_settled(now + 10.0),
            "fired twice for one burst"
        );
    }
}
