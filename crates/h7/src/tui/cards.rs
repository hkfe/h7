//! What Claude is waiting for: an approval or answers to its questions.

use std::collections::{BTreeMap, BTreeSet};

use h7_core::Question;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum Card {
    Approval {
        request_id: String,
        tool: String,
        input: Value,
    },
    Questions(Questions),
}

impl Card {
    pub fn request_id(&self) -> &str {
        match self {
            Card::Approval { request_id, .. } => request_id,
            Card::Questions(q) => &q.request_id,
        }
    }
}

/// An AskUserQuestion call being answered, one question at a time.
#[derive(Debug, Clone, PartialEq)]
pub struct Questions {
    pub request_id: String,
    pub questions: Vec<Question>,
    /// The question shown.
    pub index: usize,
    /// The highlighted option.
    pub cursor: usize,
    /// Ticked options of a multi-select question.
    pub ticked: BTreeSet<usize>,
    pub answers: BTreeMap<String, String>,
}

impl Questions {
    pub fn new(request_id: String, questions: Vec<Question>) -> Questions {
        Questions {
            request_id,
            questions,
            index: 0,
            cursor: 0,
            ticked: BTreeSet::new(),
            answers: BTreeMap::new(),
        }
    }

    pub fn current(&self) -> Option<&Question> {
        self.questions.get(self.index)
    }

    pub fn move_by(&mut self, step: isize) {
        let count = self.current().map_or(0, |q| q.options.len());
        if count > 0 {
            self.cursor = self.cursor.saturating_add_signed(step).min(count - 1);
        }
    }

    /// Space: ticks or unticks the highlighted option of a multi-select.
    pub fn toggle(&mut self) {
        if self.current().is_some_and(|q| q.multi_select) && !self.ticked.remove(&self.cursor) {
            self.ticked.insert(self.cursor);
        }
    }

    /// Enter: records the answer and moves on. True when all are answered.
    pub fn choose(&mut self) -> bool {
        let Some(question) = self.current() else {
            return true;
        };
        let picked: Vec<usize> = if question.multi_select && !self.ticked.is_empty() {
            self.ticked.iter().copied().collect()
        } else {
            vec![self.cursor]
        };
        let labels: Vec<&str> = picked
            .iter()
            .filter_map(|&i| question.options.get(i).map(|o| o.label.as_str()))
            .collect();
        self.answers
            .insert(question.question.clone(), labels.join(", "));
        self.index += 1;
        self.cursor = 0;
        self.ticked.clear();
        self.index >= self.questions.len()
    }
}

#[cfg(test)]
mod tests {
    use h7_core::QuestionOption;

    use super::*;

    fn question(text: &str, multi: bool) -> Question {
        Question {
            question: text.into(),
            header: "H".into(),
            multi_select: multi,
            options: ["A", "B", "C"]
                .map(|l| QuestionOption {
                    label: l.into(),
                    description: String::new(),
                })
                .into(),
        }
    }

    #[test]
    fn single_and_multi_select_answers() {
        let mut q = Questions::new(
            "r".into(),
            vec![question("One?", false), question("Many?", true)],
        );
        q.move_by(1);
        assert!(!q.choose());
        q.toggle();
        q.move_by(2);
        q.toggle();
        assert!(q.choose());
        assert_eq!(q.answers["One?"], "B");
        assert_eq!(q.answers["Many?"], "A, C");
    }
}
