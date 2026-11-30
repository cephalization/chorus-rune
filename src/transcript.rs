//! The rolling transcript: the last few lines, newest at the bottom. Each new line pushes the
//! others up and fainter; while anyone is speaking, all of them dim further, so what's being
//! said now has the screen.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    Me,
    Agent,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub id: u64,
    pub who: Who,
    pub speaker: String,
    pub text: String,
    /// Shown here before Chorus sent it back (a typed line, before the feed was known).
    pub local: bool,
}

/// How many lines are on screen at once.
pub const SHOWN: usize = 6;
/// Opacity by age: the newest line first.
const FADE: [f32; SHOWN] = [1.0, 0.62, 0.4, 0.25, 0.14, 0.07];
/// While someone speaks, lines already on screen dim to this much of their opacity.
pub const SPEAKING_DIM: f32 = 0.5;

#[derive(Debug, Default, Clone)]
pub struct Transcript {
    lines: Vec<Line>,
    next: u64,
}

impl Transcript {
    pub fn push(&mut self, who: Who, speaker: impl Into<String>, text: impl Into<String>) -> u64 {
        let text = text.into();
        let id = self.next;
        self.next += 1;
        let text = text.trim().to_string();
        if text.is_empty() {
            return id;
        }
        self.lines.push(Line { id, who, speaker: speaker.into(), text, local: false });
        // Kept a little past what shows, so a line leaving has something to leave from.
        let keep = SHOWN + 2;
        if self.lines.len() > keep {
            self.lines.drain(..self.lines.len() - keep);
        }
        id
    }

    /// A line typed here, shown at once.
    pub fn push_local(&mut self, speaker: impl Into<String>, text: impl Into<String>) {
        self.push(Who::Me, speaker, text);
        if let Some(last) = self.lines.last_mut() {
            last.local = true;
        }
    }

    /// A line from Chorus. One of yours already shown as typed is confirmed, not repeated.
    pub fn push_from_feed(&mut self, who: Who, speaker: impl Into<String>, text: impl Into<String>) {
        let text = text.into();
        if who == Who::Me
            && let Some(mine) = self.lines.iter_mut().find(|l| l.local && l.text == text.trim())
        {
            mine.local = false;
            return;
        }
        self.push(who, speaker, text);
    }

    /// The lines on screen, oldest first, each with its opacity.
    pub fn shown(&self, someone_speaking: bool) -> Vec<(&Line, f32)> {
        let start = self.lines.len().saturating_sub(SHOWN);
        let visible = &self.lines[start..];
        let n = visible.len();
        visible
            .iter()
            .enumerate()
            .map(|(i, line)| {
                let age = n - 1 - i;
                let dim = if someone_speaking { SPEAKING_DIM } else { 1.0 };
                (line, FADE[age] * dim)
            })
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_lines_push_older_ones_up_and_out() {
        let mut t = Transcript::default();
        for i in 0..10 {
            t.push(if i % 2 == 0 { Who::Me } else { Who::Agent }, "x", format!("line {i}"));
        }
        let shown = t.shown(false);
        assert_eq!(shown.len(), SHOWN);
        assert_eq!(shown.first().unwrap().0.text, "line 4");
        assert_eq!(shown.last().unwrap().0.text, "line 9");
        let opacities: Vec<f32> = shown.iter().map(|(_, o)| *o).collect();
        assert!(opacities.windows(2).all(|w| w[0] < w[1]), "older is fainter: {opacities:?}");
        assert_eq!(*opacities.last().unwrap(), 1.0);
    }

    #[test]
    fn speaking_dims_what_is_on_screen() {
        let mut t = Transcript::default();
        t.push(Who::Agent, "Coral", "Hello");
        assert_eq!(t.shown(false)[0].1, 1.0);
        assert_eq!(t.shown(true)[0].1, SPEAKING_DIM);
    }

    #[test]
    fn a_typed_line_coming_back_from_chorus_shows_once() {
        let mut t = Transcript::default();
        t.push_local("Tony", "hello");
        t.push_from_feed(Who::Me, "Tony", "hello");
        t.push_from_feed(Who::Agent, "Coral", "hi");
        t.push_from_feed(Who::Me, "Tony", "hello");
        let texts: Vec<&str> = t.shown(false).iter().map(|(l, _)| l.text.as_str()).collect();
        assert_eq!(texts, vec!["hello", "hi", "hello"], "the second hello was said again");
    }

    #[test]
    fn blank_lines_are_dropped() {
        let mut t = Transcript::default();
        t.push(Who::Me, "Tony", "   ");
        assert!(t.is_empty());
    }
}
