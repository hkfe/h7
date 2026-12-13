//! The TUI's state and what keys do. It talks to H7 only through the
//! core API.

use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use h7_core::{Approval, Core, Event, Open, Scope, Session, SlashCommand, with_cli_commands};
use h7_lua::{Level, Scripts, UiPiece};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

use super::cards::{Card, Questions};
use super::composer::Composer;
use super::menu::{self, BUILTINS};
use super::picker::Picker;
use super::theme::Theme;
use super::transcript::{Item, Transcript};

const HELP: &str = "⏎ send · ⇧⏎ or ctrl+j new line · ↑↓ recall sent messages · \
esc stop the turn · ctrl+c stop/clear/quit · ctrl+r chats · / commands";

/// How often script files are checked for changes.
const SCRIPT_CHECK: Duration = Duration::from_millis(500);

pub struct App {
    pub core: Core,
    pub session: Session,
    events: Receiver<Event>,
    pub transcript: Transcript,
    pub composer: Composer,
    pub theme: Theme,
    pub quit: bool,
    /// The folder H7 was started in.
    pub cwd: PathBuf,
    /// Approvals and questions Claude waits for; the first is shown.
    pub cards: VecDeque<Card>,
    /// The input holds an approval's input being edited.
    pub editing: Option<String>,
    /// The highlighted option of an approval card.
    pub card_choice: usize,
    /// When the running turn started.
    turn_started: Option<Instant>,
    pub picker: Option<Picker>,
    /// The highlighted `/` menu entry.
    pub menu_selected: usize,
    commands: Vec<SlashCommand>,
    pub scripts: Scripts,
    scripts_checked: Instant,
}

impl App {
    pub fn new(core: Core, open: Open, cwd: PathBuf) -> io::Result<App> {
        let theme = Theme::named(core.config().theme.as_deref());
        let session = core.open(open)?;
        let events = session.subscribe();
        let scripts = Scripts::load(vec![
            core.h7_home().join("scripts"),
            cwd.join(".h7").join("scripts"),
        ]);
        let mut app = App {
            core,
            session,
            events,
            transcript: Transcript::default(),
            composer: Composer::default(),
            theme,
            quit: false,
            cwd,
            cards: VecDeque::new(),
            editing: None,
            card_choice: 0,
            turn_started: None,
            picker: None,
            menu_selected: 0,
            commands: Vec::new(),
            scripts,
            scripts_checked: Instant::now(),
        };
        app.after_open();
        app.script_output();
        Ok(app)
    }

    /// Switches to another chat (or a new one).
    pub fn open(&mut self, open: Open) -> io::Result<()> {
        let session = self.core.open(open)?;
        self.events = session.subscribe();
        self.session = session;
        self.after_open();
        Ok(())
    }

    /// Shows the opened chat: its stored transcript goes to history once.
    fn after_open(&mut self) {
        let cwd = self.session.status().cwd;
        self.cards.clear();
        self.editing = None;
        self.turn_started = None;
        self.commands = self.core.commands(&cwd);
        self.transcript = Transcript::new(cwd);
        for event in self.session.history() {
            self.transcript.apply(&event);
        }
        self.transcript.close();
    }

    /// How long the running turn has taken, while one runs.
    pub fn working_for(&self) -> Option<Duration> {
        self.turn_started.map(|t| t.elapsed())
    }

    pub fn open_picker(&mut self) {
        self.picker = Some(Picker::new(
            self.core.list_chats(Scope::All(self.cwd.clone())),
        ));
    }

    /// Takes in the session's new events. True when something changed.
    pub fn tick(&mut self) -> bool {
        let mut changed = false;
        while let Ok(event) = self.events.try_recv() {
            self.follow(&event);
            self.transcript.apply(&event);
            self.scripts.dispatch(&event, Some(&self.session));
            changed = true;
        }
        let busy = self.session.status().busy;
        if busy != self.turn_started.is_some() {
            self.turn_started = busy.then(Instant::now);
            changed = true;
        }
        if self.scripts_checked.elapsed() >= SCRIPT_CHECK {
            self.scripts_checked = Instant::now();
            if self.scripts.reload_if_changed() {
                self.notice("scripts reloaded");
                changed = true;
            }
        }
        self.script_output() || changed
    }

    /// Shows what scripts said. True if they said anything.
    fn script_output(&mut self) -> bool {
        let output = self.scripts.take_output();
        let any = !output.is_empty();
        for ui in output {
            match ui.piece {
                UiPiece::Notice {
                    text,
                    level: Level::Error,
                } => self.notice(format!("error: {text}")),
                UiPiece::Notice { text, .. } => self.notice(text),
                _ => {}
            }
        }
        any
    }

    fn follow(&mut self, event: &Event) {
        match event {
            Event::ApprovalNeeded {
                request_id,
                tool,
                input,
            } => {
                if self.cards.is_empty() {
                    self.card_choice = 0;
                }
                self.cards.push_back(Card::Approval {
                    request_id: request_id.clone(),
                    tool: tool.clone(),
                    input: input.clone(),
                })
            }
            Event::Question {
                request_id,
                questions,
                ..
            } => self.cards.push_back(Card::Questions(Questions::new(
                request_id.clone(),
                questions.clone(),
            ))),
            Event::ApprovalCancelled { request_id } => {
                self.cards.retain(|c| c.request_id() != request_id)
            }
            Event::TurnEnded { .. } | Event::Ended { .. } => {
                self.cards.clear();
                self.editing = None;
            }
            _ => {}
        }
    }

    pub fn notice(&mut self, text: impl Into<String>) {
        self.transcript.items.push(Item::Notice(text.into()));
    }

    pub fn paste(&mut self, text: &str) {
        match &mut self.picker {
            Some(picker) => text
                .chars()
                .filter(|c| !c.is_control())
                .for_each(|c| picker.type_char(c)),
            None => {
                self.composer.paste(text);
                self.menu_selected = 0;
            }
        }
    }

    /// The `/` menu entries for what is typed, if the menu is open.
    pub fn menu(&self) -> Option<Vec<menu::Entry>> {
        if self.editing.is_some() || !self.cards.is_empty() {
            return None;
        }
        let query = menu::query(self.composer.text())?;
        let all = self.all_commands();
        let shown: Vec<menu::Entry> = menu::filter(&all, query).into_iter().cloned().collect();
        (!shown.is_empty()).then_some(shown)
    }

    /// Every `/` command, in the order a name is resolved in.
    pub fn all_commands(&self) -> Vec<menu::Entry> {
        let commands = with_cli_commands(&self.commands, &self.session.slash_commands());
        menu::entries(&commands, &self.scripts.commands())
    }

    /// `/help`: the keys, then the commands grouped by where they come from.
    fn help(&mut self) {
        let theme = self.theme;
        let mut lines = vec![Line::from(vec![
            Span::styled("• ", theme.dim()),
            Span::styled(HELP, theme.dim()),
        ])];
        let all = self.all_commands();
        for group in menu::GROUPS {
            let entries: Vec<&menu::Entry> =
                all.iter().filter(|e| e.origin.group() == *group).collect();
            if entries.is_empty() {
                continue;
            }
            let style = if *group == "h7" {
                theme.accent().add_modifier(Modifier::BOLD)
            } else {
                theme.bold()
            };
            lines.push(Line::default());
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(*group, style),
            ]));
            let width = entries.iter().map(|e| e.name.len() + 1).max().unwrap_or(0);
            for entry in entries {
                let mut note = entry.description.clone();
                if let menu::Origin::Script(file) = &entry.origin {
                    note = format!("{note} ({file})");
                }
                if entry.runs == Some(false) {
                    note = format!("{note} (shadowed)").trim_start().to_string();
                }
                lines.push(Line::from(vec![
                    Span::raw("    "),
                    Span::raw(format!("{:<width$}  ", format!("/{}", entry.name))),
                    Span::styled(note, theme.dim()),
                ]));
            }
        }
        self.transcript.items.push(Item::Info(lines));
    }

    pub fn key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            return self.cancel();
        }
        if self.picker.is_some() {
            return self.picker_key(key);
        }
        if self.editing.is_none() {
            match self.cards.front() {
                Some(Card::Approval { .. }) => return self.approval_key(key),
                Some(Card::Questions(_)) => return self.question_key(key),
                None => {}
            }
        }
        if let Some(entries) = self.menu()
            && self.menu_key(key, &entries)
        {
            return;
        }
        self.input_key(key);
    }

    fn input_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let newline = key
            .modifiers
            .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT);
        match key.code {
            KeyCode::Char('d') if ctrl && self.composer.is_empty() => self.quit = true,
            KeyCode::Char('r') if ctrl => self.open_picker(),
            KeyCode::Char('j') if ctrl => self.composer.insert("\n"),
            KeyCode::Char('\n') => self.composer.insert("\n"),
            KeyCode::Enter if newline => self.composer.insert("\n"),
            KeyCode::Enter => self.submit(),
            KeyCode::Esc if self.editing.is_some() => {
                self.editing = None;
                self.composer.clear();
            }
            KeyCode::Esc if self.session.status().busy => self.interrupt(),
            KeyCode::Char(c) if !ctrl => {
                self.composer.insert(c.encode_utf8(&mut [0; 4]));
                self.menu_selected = 0;
            }
            KeyCode::Backspace => {
                self.composer.backspace();
                self.menu_selected = 0;
            }
            KeyCode::Delete => self.composer.delete(),
            KeyCode::Left => self.composer.left(),
            KeyCode::Right => self.composer.right(),
            KeyCode::Up => self.composer.up(),
            KeyCode::Down => self.composer.down(),
            KeyCode::Home => self.composer.home(),
            KeyCode::End => self.composer.end(),
            _ => {}
        }
    }

    /// Keys of the open `/` menu. False when the key is not the menu's.
    fn menu_key(&mut self, key: KeyEvent, entries: &[menu::Entry]) -> bool {
        let selected = self.menu_selected.min(entries.len() - 1);
        match key.code {
            KeyCode::Up => self.menu_selected = selected.saturating_sub(1),
            KeyCode::Down => self.menu_selected = (selected + 1).min(entries.len() - 1),
            KeyCode::Tab => self.composer.set(&format!("/{} ", entries[selected].name)),
            KeyCode::Enter => {
                self.composer.set(&format!("/{}", entries[selected].name));
                self.submit();
            }
            KeyCode::Esc => self.composer.clear(),
            _ => return false,
        }
        true
    }

    fn approval_key(&mut self, key: KeyEvent) {
        let Some(Card::Approval {
            request_id, input, ..
        }) = self.cards.front().cloned()
        else {
            return;
        };
        let choice = match key.code {
            KeyCode::Up => return self.card_choice = self.card_choice.saturating_sub(1),
            KeyCode::Down => return self.card_choice = (self.card_choice + 1).min(2),
            KeyCode::Enter => ['y', 'e', 'n'][self.card_choice.min(2)],
            KeyCode::Char(c @ ('y' | 'n' | 'e')) => c,
            KeyCode::Esc if self.session.status().busy => return self.interrupt(),
            _ => return,
        };
        self.card_choice = 0;
        match choice {
            'y' => self.answer_approval(&request_id, Approval::Allow),
            'n' => {
                self.answer_approval(&request_id, Approval::Deny("The user denied this.".into()))
            }
            _ => {
                self.composer
                    .set(&serde_json::to_string_pretty(&input).unwrap_or_default());
                self.editing = Some(request_id);
            }
        }
    }

    fn answer_approval(&mut self, request_id: &str, approval: Approval) {
        self.cards.retain(|c| c.request_id() != request_id);
        if let Err(e) = self.session.approve(request_id, approval) {
            self.notice(format!("could not answer: {e}"));
        }
    }

    fn question_key(&mut self, key: KeyEvent) {
        let Some(Card::Questions(questions)) = self.cards.front_mut() else {
            return;
        };
        match key.code {
            KeyCode::Up => questions.move_by(-1),
            KeyCode::Down => questions.move_by(1),
            KeyCode::Char(' ') => questions.toggle(),
            KeyCode::Enter => self.choose_option(),
            KeyCode::Esc => {
                let id = questions.request_id.clone();
                self.answer_approval(
                    &id,
                    Approval::Deny("The user dismissed the questions.".into()),
                );
            }
            _ => {}
        }
    }

    /// Enter on a question: records the answer; after the last one, sends
    /// them all.
    fn choose_option(&mut self) {
        let Some(Card::Questions(questions)) = self.cards.front_mut() else {
            return;
        };
        if !questions.choose() {
            return;
        }
        let (id, answers) = (questions.request_id.clone(), questions.answers.clone());
        self.cards.pop_front();
        if let Err(e) = self.session.answer(&id, answers) {
            self.notice(format!("could not answer: {e}"));
        }
    }

    fn picker_key(&mut self, key: KeyEvent) {
        let Some(picker) = &mut self.picker else {
            return;
        };
        match key.code {
            KeyCode::Esc => self.picker = None,
            KeyCode::Up => picker.move_by(-1),
            KeyCode::Down => picker.move_by(1),
            KeyCode::PageUp => picker.move_by(-10),
            KeyCode::PageDown => picker.move_by(10),
            KeyCode::Backspace => picker.backspace(),
            KeyCode::Char(c) => picker.type_char(c),
            KeyCode::Enter => {
                let chosen = picker.chosen().map(|c| c.id.clone());
                self.picker = None;
                if let Some(id) = chosen
                    && let Err(e) = self.open(Open::Chat(id))
                {
                    self.notice(format!("could not open the chat: {e}"));
                }
            }
            _ => {}
        }
    }

    /// Ctrl+C: close the picker, stop the turn, clear the input, or quit.
    fn cancel(&mut self) {
        if self.picker.take().is_some() {
        } else if self.session.status().busy {
            self.interrupt();
        } else if !self.composer.is_empty() {
            self.composer.clear();
            self.editing = None;
        } else {
            self.quit = true;
        }
    }

    fn interrupt(&mut self) {
        if let Err(e) = self.session.interrupt() {
            self.notice(format!("could not interrupt: {e}"));
        }
    }

    fn submit(&mut self) {
        if self.composer.text().trim().is_empty() {
            return;
        }
        let text = self.composer.take();
        let text = text.trim_end();
        self.menu_selected = 0;
        if let Some(request_id) = self.editing.take() {
            match serde_json::from_str(text) {
                Ok(input) => self.answer_approval(&request_id, Approval::AllowEdited(input)),
                Err(e) => {
                    self.notice(format!("that input is not valid JSON: {e}"));
                    self.composer.set(text);
                    self.editing = Some(request_id);
                }
            }
            return;
        }
        if let Some(command) = text.strip_prefix('/') {
            let (name, args) = command
                .split_once(char::is_whitespace)
                .unwrap_or((command, ""));
            if BUILTINS.iter().any(|(n, _)| *n == name) || name == "unpin" {
                return self.builtin(name, args.trim());
            }
            if self
                .scripts
                .run_command(name, args.trim(), Some(&self.session))
            {
                self.script_output();
                return;
            }
        }
        if let Err(e) = self.session.send(text) {
            self.notice(format!("could not send: {e}"));
        }
    }

    fn builtin(&mut self, name: &str, args: &str) {
        let status = self.session.status();
        let result = match (name, args) {
            ("clear", _) => self.open(Open::New(self.cwd.clone())),
            ("model", "") => {
                let model = status.model.unwrap_or_else(|| "the default".into());
                self.notice(format!("model: {model}"));
                Ok(())
            }
            ("model", model) => self.session.set_model(model),
            ("mode", "") => {
                self.notice(format!("permission mode: {}", status.mode));
                Ok(())
            }
            ("mode", mode) => self.session.set_mode(mode),
            ("resume", _) => {
                self.open_picker();
                Ok(())
            }
            ("rename" | "pin" | "unpin", _) => match status.session_id {
                None => {
                    self.notice("send a message first: the chat has no id yet");
                    Ok(())
                }
                Some(id) if name == "rename" => self.core.rename_chat(&id, args),
                Some(id) => self.core.pin_chat(&id, name == "pin"),
            },
            ("help", _) => {
                self.help();
                Ok(())
            }
            _ => {
                self.quit = true;
                Ok(())
            }
        };
        if let Err(e) = result {
            self.notice(format!("/{name}: {e}"));
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
