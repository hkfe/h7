//! The chat picker (Ctrl+R, /resume): Claude Code's chats and H7's alike.

use std::time::SystemTime;

use h7_core::ChatSummary;

#[derive(Debug)]
pub struct Picker {
    pub chats: Vec<ChatSummary>,
    pub filter: String,
    pub selected: usize,
}

impl Picker {
    pub fn new(chats: Vec<ChatSummary>) -> Picker {
        Picker {
            chats,
            filter: String::new(),
            selected: 0,
        }
    }

    /// The chats matching the filter (in title, id or folder).
    pub fn visible(&self) -> Vec<&ChatSummary> {
        let filter = self.filter.to_lowercase();
        self.chats
            .iter()
            .filter(|c| {
                filter.is_empty()
                    || c.title.to_lowercase().contains(&filter)
                    || c.id.starts_with(&filter)
                    || c.cwd
                        .as_ref()
                        .is_some_and(|d| d.to_string_lossy().to_lowercase().contains(&filter))
            })
            .collect()
    }

    pub fn chosen(&self) -> Option<&ChatSummary> {
        self.visible().get(self.selected).copied()
    }

    pub fn type_char(&mut self, c: char) {
        self.filter.push(c);
        self.selected = 0;
    }

    pub fn backspace(&mut self) {
        self.filter.pop();
        self.selected = 0;
    }

    pub fn move_by(&mut self, step: isize) {
        let count = self.visible().len();
        if count > 0 {
            self.selected = self.selected.saturating_add_signed(step).min(count - 1);
        }
    }
}

/// How long ago, shortly: 40s, 5m, 3h, 2d.
pub fn age(time: SystemTime) -> String {
    let secs = SystemTime::now()
        .duration_since(time)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m", secs / 60),
        3600..86400 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86400),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use super::*;

    fn chat(id: &str, title: &str) -> ChatSummary {
        ChatSummary {
            id: id.into(),
            title: title.into(),
            cwd: Some(PathBuf::from("/work/demo")),
            modified: SystemTime::now(),
            path: PathBuf::new(),
            here: true,
        }
    }

    #[test]
    fn typing_filters_and_resets_the_selection() {
        let mut picker = Picker::new(vec![
            chat("a1", "Fix login"),
            chat("b2", "Plan release"),
            chat("c3", "Login page"),
        ]);
        picker.move_by(2);
        assert_eq!(picker.chosen().unwrap().id, "c3");
        picker.move_by(5);
        assert_eq!(picker.chosen().unwrap().id, "c3");
        for c in "login".chars() {
            picker.type_char(c);
        }
        let ids: Vec<_> = picker.visible().iter().map(|c| c.id.clone()).collect();
        assert_eq!(ids, ["a1", "c3"]);
        assert_eq!(picker.chosen().unwrap().id, "a1");
        picker.backspace();
        assert_eq!(picker.filter, "logi");
    }

    #[test]
    fn ages_are_short() {
        assert_eq!(age(SystemTime::now() - Duration::from_secs(300)), "5m");
        assert_eq!(age(SystemTime::now() - Duration::from_secs(7200)), "2h");
        assert_eq!(age(SystemTime::now() - Duration::from_secs(200_000)), "2d");
    }
}
