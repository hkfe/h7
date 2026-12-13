//! An agent's questions (Claude Code's `AskUserQuestion`): what they ask,
//! the inline picker that answers them one at a time, and how the answered
//! call reads in the transcript.

use std::collections::BTreeMap;

use serde_json::Value;

use super::glyphs::Glyphs;
use super::popup::{Entry, Lead, LeadStyle};
use super::theme::Tone;
use super::transcript::sanitize;

pub use h7_protocol::event::QUESTION_TOOL;

/// One question the agent asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub text: String,
    /// A short label for the question (`Project`).
    pub header: String,
    /// Several options may be picked.
    pub multi: bool,
    pub options: Vec<Choice>,
}

/// One option of a question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub label: String,
    pub description: String,
}

/// The questions of a question tool's input; `None` unless it has at least
/// one question, each with its text and at least one option.
pub fn parse(input: &Value) -> Option<Vec<Question>> {
    let text = |value: &Value| value.as_str().map(sanitize);
    let questions = input["questions"]
        .as_array()?
        .iter()
        .map(|q| {
            let options = q["options"]
                .as_array()?
                .iter()
                .map(|o| {
                    Some(Choice {
                        label: text(&o["label"])?,
                        description: text(&o["description"]).unwrap_or_default(),
                    })
                })
                .collect::<Option<Vec<_>>>()?;
            if options.is_empty() {
                return None;
            }
            Some(Question {
                text: text(&q["question"])?,
                header: text(&q["header"]).unwrap_or_default(),
                multi: q["multiSelect"].as_bool().unwrap_or(false),
                options,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    (!questions.is_empty()).then_some(questions)
}

/// What the transcript row says the call does: `2 questions`.
pub fn subject(count: usize) -> String {
    format!("{count} question{}", if count == 1 { "" } else { "s" })
}

/// The answers of an answered call, `Project: Generative art · Stack: plain
/// JS`, read from the tool's result as Claude Code words it (`"<question>"=
/// "<answer>"`, comma separated). A result in another shape stands as it is.
pub fn summary(questions: &[Question], output: &str, g: &Glyphs) -> String {
    let mut found: Vec<(usize, usize, &Question)> = questions
        .iter()
        .filter_map(|q| {
            let pattern = format!("\"{}\"=\"", q.text);
            output
                .find(&pattern)
                .map(|start| (start, start + pattern.len(), q))
        })
        .collect();
    if found.is_empty() {
        return output.lines().next().unwrap_or_default().trim().to_owned();
    }
    found.sort_by_key(|(start, _, _)| *start);
    let parts: Vec<String> = found
        .iter()
        .enumerate()
        .map(|(i, (_, after, q))| {
            let end = found.get(i + 1).map_or(output.len(), |(next, _, _)| *next);
            let mut answer = output[*after..end].trim_end();
            answer = answer.strip_suffix(',').unwrap_or(answer);
            if let Some(quote) = answer.rfind('"') {
                answer = &answer[..quote];
            }
            let name = if q.header.is_empty() {
                &q.text
            } else {
                &q.header
            };
            format!("{name}: {answer}")
        })
        .collect();
    parts.join(&format!(" {} ", g.sep))
}

/// Answering the questions of one pending approval, one question at a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionFlow {
    pub session_id: String,
    pub approval_id: String,
    pub questions: Vec<Question>,
    /// The question on screen.
    pub at: usize,
    /// The highlighted row: an option, or `Other…` after them.
    pub selected: usize,
    /// The options ticked so far, for a multiple-choice question.
    pub ticked: Vec<bool>,
    /// The user's own answer while it is being typed (`Other…`).
    pub typing: Option<String>,
    /// The answers given, by question text.
    pub answers: BTreeMap<String, String>,
}

/// What a key did to the flow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Stay,
    /// Every question is answered: the answers by question text.
    Done(BTreeMap<String, String>),
    /// The user dismissed the questions.
    Cancel,
}

impl QuestionFlow {
    pub fn new(session_id: &str, approval_id: &str, questions: Vec<Question>) -> Self {
        let ticked = vec![false; questions.first().map_or(0, |q| q.options.len())];
        QuestionFlow {
            session_id: session_id.to_owned(),
            approval_id: approval_id.to_owned(),
            questions,
            at: 0,
            selected: 0,
            ticked,
            typing: None,
            answers: BTreeMap::new(),
        }
    }

    pub fn current(&self) -> &Question {
        &self.questions[self.at]
    }

    /// The row of `Other…`, after the options.
    fn other_row(&self) -> usize {
        self.current().options.len()
    }

    pub fn up(&mut self) {
        if self.typing.is_none() {
            let rows = self.other_row() + 1;
            self.selected = self.selected.checked_sub(1).unwrap_or(rows - 1);
        }
    }

    pub fn down(&mut self) {
        if self.typing.is_none() {
            self.selected = (self.selected + 1) % (self.other_row() + 1);
        }
    }

    /// Space: ticks or unticks the highlighted option of a multiple-choice
    /// question; on `Other…`, starts typing.
    pub fn toggle(&mut self) {
        if self.typing.is_some() {
            self.type_char(' ');
        } else if self.selected == self.other_row() {
            self.typing = Some(String::new());
        } else if self.current().multi
            && let Some(tick) = self.ticked.get_mut(self.selected)
        {
            *tick = !*tick;
        }
    }

    pub fn type_char(&mut self, c: char) {
        if let Some(text) = &mut self.typing
            && !c.is_control()
        {
            text.push(c);
        }
    }

    /// Pasted text joins the answer being typed, on one line.
    pub fn paste(&mut self, pasted: &str) {
        for c in pasted.chars() {
            self.type_char(if c.is_control() { ' ' } else { c });
        }
    }

    pub fn backspace(&mut self) {
        if let Some(text) = &mut self.typing {
            text.pop();
        }
    }

    /// Enter: answers the question on screen (the highlighted option, the
    /// ticked ones, or what was typed) and moves to the next one.
    pub fn enter(&mut self) -> Step {
        let question = self.current();
        let mut picked: Vec<String> = if question.multi {
            question
                .options
                .iter()
                .zip(&self.ticked)
                .filter(|(_, ticked)| **ticked)
                .map(|(o, _)| o.label.clone())
                .collect()
        } else {
            Vec::new()
        };
        match &self.typing {
            Some(text) if text.trim().is_empty() => return Step::Stay,
            Some(text) => picked.push(text.trim().to_owned()),
            None if self.selected == self.other_row() => {
                self.typing = Some(String::new());
                return Step::Stay;
            }
            None if picked.is_empty() => {
                picked.push(question.options[self.selected].label.clone());
            }
            None => {}
        }
        let text = question.text.clone();
        self.answers.insert(text, picked.join(", "));
        self.at += 1;
        if self.at == self.questions.len() {
            return Step::Done(std::mem::take(&mut self.answers));
        }
        self.selected = 0;
        self.typing = None;
        self.ticked = vec![false; self.current().options.len()];
        Step::Stay
    }

    /// Esc: leaves the typed answer for the list, or dismisses the questions.
    pub fn escape(&mut self) -> Step {
        if self.typing.take().is_some() {
            Step::Stay
        } else {
            Step::Cancel
        }
    }

    /// The picker rows of the question on screen: its options, ticked or
    /// not when several may be picked, then `Other…` (the typed answer).
    pub fn entries(&self, g: &Glyphs) -> Vec<Entry> {
        let question = self.current();
        let entry = |label: String, detail: String, lead: Vec<Lead>| Entry {
            label,
            detail,
            tag: String::new(),
            current: false,
            disabled: None,
            danger: false,
            lead,
            tag_tone: None,
        };
        let tick = |on: bool| {
            vec![Lead {
                text: if on { "[x] " } else { "[ ] " }.to_owned(),
                style: LeadStyle::Tone(if on { Tone::Accent } else { Tone::Dim }),
            }]
        };
        let mut rows: Vec<Entry> = question
            .options
            .iter()
            .enumerate()
            .map(|(i, o)| {
                let lead = if question.multi {
                    tick(self.ticked.get(i).copied().unwrap_or(false))
                } else {
                    Vec::new()
                };
                entry(o.label.clone(), o.description.clone(), lead)
            })
            .collect();
        let other = match &self.typing {
            Some(text) => entry(
                format!("{text}{}", g.cursor),
                "your answer".to_owned(),
                Vec::new(),
            ),
            None => entry(
                format!("Other{}", g.ellipsis),
                "type your own answer".to_owned(),
                Vec::new(),
            ),
        };
        rows.push(other);
        rows
    }

    /// The keys of the picker, for its note.
    pub fn note(&self, g: &Glyphs) -> String {
        let sep = g.sep;
        if self.typing.is_some() {
            format!("type your answer {sep} enter sends {sep} esc back to the list")
        } else if self.current().multi {
            format!("space ticks {sep} enter confirms {sep} esc dismisses")
        } else {
            format!("{} choose {sep} enter picks {sep} esc dismisses", g.updown)
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::glyphs::{ASCII, UNICODE};
    use super::*;

    fn input() -> Value {
        json!({"questions": [
            {
                "question": "What should the project be?",
                "header": "Project",
                "multiSelect": false,
                "options": [
                    {"label": "Generative art", "description": "Patterns drawn in a canvas"},
                    {"label": "A game", "description": "Something small to play"},
                ],
            },
            {
                "question": "Which tools?",
                "header": "Stack",
                "multiSelect": true,
                "options": [
                    {"label": "plain JS", "description": "No build step"},
                    {"label": "TypeScript", "description": "Types and a compiler"},
                ],
            },
        ]})
    }

    fn flow() -> QuestionFlow {
        QuestionFlow::new("s1", "q1", parse(&input()).unwrap())
    }

    #[test]
    fn questions_are_read_from_the_input() {
        let questions = parse(&input()).unwrap();
        assert_eq!(questions.len(), 2);
        assert_eq!(questions[0].header, "Project");
        assert!(!questions[0].multi && questions[1].multi);
        assert_eq!(questions[1].options[1].description, "Types and a compiler");
        assert_eq!(parse(&json!({"questions": []})), None);
        assert_eq!(
            parse(&json!({"questions": [{"question": "q", "options": []}]})),
            None
        );
        assert_eq!(parse(&json!("text")), None);
        assert_eq!(subject(1), "1 question");
        assert_eq!(subject(2), "2 questions");
    }

    #[test]
    fn one_pick_per_question_then_the_answers() {
        let mut f = flow();
        f.down();
        assert_eq!(f.enter(), Step::Stay);
        assert_eq!(f.at, 1);
        // Several ticked: joined in their order.
        f.toggle();
        f.down();
        f.toggle();
        let Step::Done(answers) = f.enter() else {
            panic!()
        };
        assert_eq!(
            answers,
            BTreeMap::from([
                (
                    "What should the project be?".to_owned(),
                    "A game".to_owned()
                ),
                ("Which tools?".to_owned(), "plain JS, TypeScript".to_owned()),
            ])
        );
    }

    #[test]
    fn a_multiple_choice_with_nothing_ticked_takes_the_highlighted_one() {
        let mut f = flow();
        f.enter();
        f.down();
        let Step::Done(answers) = f.enter() else {
            panic!()
        };
        assert_eq!(answers["Which tools?"], "TypeScript");
    }

    #[test]
    fn other_takes_a_typed_answer_and_esc_goes_back_to_the_list() {
        let mut f = flow();
        f.up(); // wraps to Other…
        assert_eq!(f.selected, 2);
        assert_eq!(f.enter(), Step::Stay);
        assert_eq!(f.typing.as_deref(), Some(""));
        // Nothing typed: Enter waits.
        assert_eq!(f.enter(), Step::Stay);
        for c in "a zine".chars() {
            f.type_char(c);
        }
        f.backspace();
        f.type_char('e');
        assert_eq!(f.escape(), Step::Stay);
        assert_eq!(f.typing, None);
        f.toggle();
        f.paste("my\nzine");
        assert_eq!(f.enter(), Step::Stay);
        assert_eq!(f.answers["What should the project be?"], "my zine");
        // Ticked options and a typed answer together.
        f.toggle();
        f.down();
        f.down();
        f.toggle();
        for c in "Rust".chars() {
            f.type_char(c);
        }
        let Step::Done(answers) = f.enter() else {
            panic!()
        };
        assert_eq!(answers["Which tools?"], "plain JS, Rust");
    }

    #[test]
    fn esc_on_the_list_dismisses() {
        let mut f = flow();
        assert_eq!(f.escape(), Step::Cancel);
    }

    #[test]
    fn rows_have_descriptions_ticks_and_other_last() {
        let mut f = flow();
        let rows = f.entries(&UNICODE);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].detail, "Patterns drawn in a canvas");
        assert!(rows[0].lead.is_empty());
        assert_eq!(rows[2].label, "Other…");
        assert_eq!(f.entries(&ASCII)[2].label, "Other...");
        f.enter();
        f.toggle();
        let rows = f.entries(&UNICODE);
        assert_eq!(rows[0].lead[0].text, "[x] ");
        assert_eq!(rows[1].lead[0].text, "[ ] ");
        assert!(f.note(&UNICODE).contains("space ticks"));
    }

    #[test]
    fn the_summary_reads_the_answers_from_the_result() {
        let questions = parse(&input()).unwrap();
        let output = r#"User has answered your questions: "What should the project be?"="Generative art", "Which tools?"="plain JS, "TS"". You can now continue with the user's answers in mind."#;
        assert_eq!(
            summary(&questions, output, &UNICODE),
            r#"Project: Generative art · Stack: plain JS, "TS""#
        );
        assert_eq!(
            summary(&questions, "no answers\nsecond", &ASCII),
            "no answers"
        );
    }
}
