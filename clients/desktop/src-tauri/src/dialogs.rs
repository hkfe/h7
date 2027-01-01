//! What only the user may decide, asked by the system and not by the page:
//! a yes to something lasting, a folder, and what opens outside the app.
//!
//! An answer comes later: the commands that ask run on the main thread,
//! which the dialogs need. An answer that never comes is a no.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager, WebviewWindow};
use tokio::sync::{Mutex, OwnedMutexGuard, oneshot};
use url::Url;

/// How long an ask takes no answer after it came up, here or in the page:
/// the TUI's `GUARD_MS`. A click or key then was meant for something else.
pub const GUARD: Duration = Duration::from_millis(1000);

/// How long no dialog comes up after the second no in a row; it doubles
/// with each one more, up to the longest.
const PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(30);

/// How long after a no the next one is not in a row with it.
const FORGOTTEN: Duration = Duration::from_secs(120);

/// The safe button. Escape presses it; Return does too, or on macOS nothing.
/// Windows names its own.
#[cfg(not(windows))]
const CANCEL: &str = "Cancel";
const PICK_TITLE: &str = "Choose a folder for the new thread";

/// The most a question may say: with more, the end of it or the buttons
/// could be off the screen.
const MAX_TITLE: usize = 200;
const MAX_TEXT: usize = 3000;
const MAX_LINES: usize = 48;

/// The longest address opened. Windows passes one on a command line.
const MAX_LINK: usize = 8 * 1024;

/// The fields a mail address may fill in. Some mail apps know more, such
/// as `attach`, which adds a file of the user's.
const MAIL_FIELDS: [&str; 5] = ["to", "cc", "bcc", "subject", "body"];

/// A question with a yes and a cancel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub title: String,
    /// All of what is said yes to: the page's word for it does not count.
    pub text: String,
    /// The yes button's label.
    pub yes: String,
    /// What the yes is for, never shown: it counts while this is the same,
    /// even if the words above have changed by then.
    pub about: String,
}

/// An answer to a [`Question`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// After it was up for so long.
    Yes(Duration),
    No,
}

impl Answer {
    fn of(yes: bool, shown: Instant) -> Answer {
        if yes {
            Answer::Yes(shown.elapsed())
        } else {
            Answer::No
        }
    }
}

/// The system's dialogs, or a test's.
pub trait Dialogs: Send + Sync + 'static {
    /// Asks `question`.
    fn confirm(&self, question: Question) -> oneshot::Receiver<Answer>;
    /// Lets the user pick a folder; None if they cancel.
    fn pick_folder(&self) -> oneshot::Receiver<Option<PathBuf>>;
    /// Opens a web or mail address in the user's own program. Anything
    /// else (a file, another app's scheme) is refused, with why. It may
    /// wait for the system: not for the main thread or an async task.
    fn open_link(&self, url: &str) -> Result<(), String>;
}

/// The system's dialogs, and the right to show one: one at a time, for all
/// links and the folder picker, and fewer after each no, so a page gone wrong
/// cannot bury the user in them.
#[derive(Clone)]
pub struct Asker {
    dialogs: Arc<dyn Dialogs>,
    turn: Arc<Mutex<Noes>>,
}

impl Asker {
    pub fn new(dialogs: Arc<dyn Dialogs>) -> Asker {
        Asker {
            dialogs,
            turn: Arc::default(),
        }
    }

    pub fn dialogs(&self) -> &dyn Dialogs {
        &*self.dialogs
    }

    /// Asks `question`; see [`Dialogs::confirm`].
    pub fn confirm(&self, question: Question) -> oneshot::Receiver<Answer> {
        self.dialogs.confirm(question)
    }

    /// The right to show a dialog, or why there is none now.
    pub fn turn(&self) -> Result<OwnedMutexGuard<Noes>, String> {
        let Ok(noes) = self.turn.clone().try_lock_owned() else {
            return Err("another dialog waits for an answer already".into());
        };
        if !noes.over(Instant::now()) {
            return Err("too many dialogs were declined: wait a moment".into());
        }
        Ok(noes)
    }
}

/// What a yes or no to a [`Question`] comes to, once its turn is over.
pub fn said(noes: &mut Noes, answer: Answer) -> Result<(), &'static str> {
    let said = match answer {
        Answer::Yes(after) if after >= GUARD => Ok(()),
        // A page gone wrong can time the box to come up under a click
        // meant for the page.
        Answer::Yes(_) => Err("answered less than a second after it came up: ask again"),
        Answer::No => Err("declined in the system's dialog"),
    };
    noes.answered(said.is_ok(), Instant::now());
    said
}

/// The user's noes in a row, to the dialogs of every link.
#[derive(Default)]
pub struct Noes {
    count: u32,
    last: Option<Instant>,
}

impl Noes {
    pub(crate) fn answered(&mut self, yes: bool, now: Instant) {
        if yes || self.since(now).is_none_or(|since| since >= FORGOTTEN) {
            *self = Noes::default();
        }
        if !yes {
            self.count += 1;
            self.last = Some(now);
        }
    }

    fn since(&self, now: Instant) -> Option<Duration> {
        self.last.map(|last| now.saturating_duration_since(last))
    }

    /// Whether the next dialog may come up. After a single no it may: the
    /// user may have clicked wrong, and asks again at once.
    fn over(&self, now: Instant) -> bool {
        let pause = match self.count {
            0 | 1 => Duration::ZERO,
            n => (PAUSE * 2_u32.saturating_pow((n - 2).min(5))).min(LONGEST_PAUSE),
        };
        self.since(now).is_none_or(|since| since >= pause)
    }
}

/// The system's own, attached to the app's window.
pub struct System {
    app: AppHandle,
}

impl System {
    pub fn new(app: AppHandle) -> System {
        System { app }
    }

    /// Runs `show` on the main thread, which it must not hold up. Without a
    /// window it never runs, and what it would have answered is a no.
    fn on_main(&self, show: impl FnOnce(&WebviewWindow) + Send + 'static) {
        let app = self.app.clone();
        let _ = self.app.run_on_main_thread(move || {
            if let Some(window) = app.get_webview_window("main") {
                show(&window);
            }
        });
    }
}

impl Dialogs for System {
    fn confirm(&self, question: Question) -> oneshot::Receiver<Answer> {
        let (tell, told) = oneshot::channel();
        match question.readable() {
            Some(question) => self.on_main(move |window| native::confirm(window, question, tell)),
            None => eprintln!("h7-desktop: a question too long to show was answered no"),
        }
        told
    }

    fn pick_folder(&self) -> oneshot::Receiver<Option<PathBuf>> {
        let (tell, told) = oneshot::channel();
        self.on_main(move |window| native::pick_folder(window, tell));
        told
    }

    fn open_link(&self, url: &str) -> Result<(), String> {
        native::open(self, &link(url)?)
    }
}

/// A smoke run's: nobody is there to answer, so nothing is shown or opened.
pub struct Nobody;

impl Dialogs for Nobody {
    fn confirm(&self, _question: Question) -> oneshot::Receiver<Answer> {
        oneshot::channel().1
    }

    fn pick_folder(&self) -> oneshot::Receiver<Option<PathBuf>> {
        oneshot::channel().1
    }

    fn open_link(&self, url: &str) -> Result<(), String> {
        link(url)?;
        Err("a smoke run opens no links".into())
    }
}

impl Question {
    /// As it can be shown: what is hidden, or changes the order of what is
    /// read, is made visible. None if it is too long to be read whole.
    pub(crate) fn readable(self) -> Option<Question> {
        let fits = |text: &str, most: usize| text.chars().count() <= most;
        if !fits(&self.title, MAX_TITLE)
            || !fits(&self.yes, MAX_TITLE)
            || !fits(&self.text, MAX_TEXT)
            || self.text.lines().count() > MAX_LINES
        {
            return None;
        }
        Some(Question {
            title: visible(&self.title).replace('\n', " "),
            text: visible(&self.text),
            yes: visible(&self.yes).replace('\n', " "),
            about: self.about,
        })
    }
}

fn visible(text: &str) -> String {
    let show = |c: char| match c {
        '\n' => '\n',
        '\t' => ' ',
        // The marks that turn text around, and separators that break lines.
        '\u{61c}'
        | '\u{200b}'
        | '\u{200e}'
        | '\u{200f}'
        | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}'
        | '\u{feff}' => '\u{fffd}',
        c if c.is_control() => '\u{fffd}',
        c => c,
    };
    text.replace("\r\n", "\n").chars().map(show).collect()
}

/// The address `url` names, written out again from its parts, or why it is
/// not opened. Stricter than a browser, which mends what it is given: the
/// program that gets it may read a mended one another way.
fn link(url: &str) -> Result<String, String> {
    let no = |why: &str| Err(format!("not opened: {why}"));
    if url.len() > MAX_LINK {
        return no("the address is too long");
    }
    // None of these is in a valid address. A quote or a space could end the
    // argument it is passed as; the parser itself drops line breaks.
    let odd = |c: char| c.is_control() || c.is_whitespace() || r#""<>\^`{|}"#.contains(c);
    if url.contains(odd) {
        return no("the address has a character no address may have");
    }
    let Some((scheme, rest)) = url.split_once(':') else {
        return no("it is not a web or mail address");
    };
    let web = match scheme.to_ascii_lowercase().as_str() {
        "http" | "https" => true,
        "mailto" => false,
        _ => return no("only http, https and mailto addresses are"),
    };
    // The parser also takes `http:host`, `http:/host` and `http:///host`.
    let host = rest.strip_prefix("//").is_some_and(|r| !r.starts_with('/'));
    if web != host {
        return no("the address is not written as one");
    }
    let Ok(parsed) = Url::parse(url) else {
        return no("the address cannot be read");
    };
    if web {
        // `https://known.example@other.example` goes to the other one.
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return no("the address has a user name in it");
        }
    } else if !mail(&parsed) {
        return no("the mail address asks for more than a message");
    }
    let written = String::from(parsed);
    if written.len() > MAX_LINK {
        return no("the address is too long");
    }
    Ok(written)
}

/// Whether a mail address only fills in a message. A line break is text in
/// the body; elsewhere it could add a header.
fn mail(url: &Url) -> bool {
    let broken = |text: &str, body: bool| {
        let text = text.to_ascii_lowercase();
        (0..0x20)
            .chain([0x7f])
            .filter(|c| !(body && b"\t\n\r".contains(c)))
            .any(|c| text.contains(&format!("%{c:02x}")))
    };
    let fields = url.query().unwrap_or_default().split('&');
    !broken(url.path(), false)
        && fields.filter(|field| !field.is_empty()).all(|field| {
            let (name, value) = field.split_once('=').unwrap_or((field, ""));
            let name = name.to_ascii_lowercase();
            MAIL_FIELDS.contains(&name.as_str()) && !broken(value, name == "body")
        })
}

#[cfg(target_os = "macos")]
mod native {
    use std::process::Command;

    use rfd::{AsyncMessageDialog, MessageButtons, MessageDialogResult, MessageLevel};

    use super::*;

    pub use super::picker::pick_folder;

    /// A sheet on the window. Return presses the first button, unless it is
    /// a cancel: so the cancel stands where rfd has its "ok".
    pub fn confirm(window: &WebviewWindow, question: Question, tell: oneshot::Sender<Answer>) {
        let yes = MessageDialogResult::Custom(question.yes.clone());
        let answer = AsyncMessageDialog::new()
            .set_level(MessageLevel::Warning)
            .set_title(question.title)
            .set_description(question.text)
            .set_buttons(MessageButtons::OkCancelCustom(CANCEL.into(), question.yes))
            .set_parent(window)
            .show();
        let shown = Instant::now();
        tauri::async_runtime::spawn(async move {
            let _ = tell.send(Answer::of(answer.await == yes, shown));
        });
    }

    /// `open` gets the address as one argument, with no shell between.
    pub fn open(_: &System, url: &str) -> Result<(), String> {
        let done = Command::new("/usr/bin/open").arg(url).output();
        let done = done.map_err(|e| format!("cannot run `open`: {e}"))?;
        match done.status.success() {
            true => Ok(()),
            false => Err(String::from_utf8_lossy(&done.stderr).trim().into()),
        }
    }
}

#[cfg(windows)]
mod native {
    use std::ptr;

    use windows_sys::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IDOK, MB_DEFBUTTON2, MB_ICONWARNING, MB_OKCANCEL, MessageBoxW, SW_SHOWNORMAL,
    };

    use super::*;

    pub use super::picker::pick_folder;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    /// A message box: a task dialog, which has buttons of one's own, needs
    /// a manifest that test programs lack. So the text says what OK does.
    pub fn confirm(window: &WebviewWindow, question: Question, tell: oneshot::Sender<Answer>) {
        let Ok(owner) = window.hwnd() else { return };
        // A window handle may be used from any thread; its type only does
        // not say so.
        let owner = owner.0 as isize;
        // It returns once answered: not on the main thread.
        std::thread::spawn(move || {
            let title = wide(&question.title);
            let text = wide(&format!("{}\n\nOK: {}", question.text, question.yes));
            let style = MB_OKCANCEL | MB_DEFBUTTON2 | MB_ICONWARNING;
            let shown = Instant::now();
            // SAFETY: both texts end in a zero and outlive the call. An
            // owner that is gone makes it fail, which is a no.
            let answer = unsafe { MessageBoxW(owner as _, text.as_ptr(), title.as_ptr(), style) };
            let _ = tell.send(Answer::of(answer == IDOK, shown));
        });
    }

    pub fn open(_: &System, url: &str) -> Result<(), String> {
        let (verb, url) = (wide("open"), wide(url));
        // SAFETY: the texts end in a zero and outlive the call; COM is let
        // go only if this call got it.
        let code = unsafe {
            let com = CoInitializeEx(
                ptr::null(),
                (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
            );
            let code = ShellExecuteW(
                ptr::null_mut(),
                verb.as_ptr(),
                url.as_ptr(),
                ptr::null(),
                ptr::null(),
                SW_SHOWNORMAL,
            ) as isize;
            if com >= 0 {
                CoUninitialize();
            }
            code
        };
        // Above 32 is success, says its documentation.
        match code > 32 {
            true => Ok(()),
            false => Err(format!("Windows could not open the address (error {code})")),
        }
    }
}

/// rfd's folder picker: it waits on no thread of ours.
#[cfg(any(windows, target_os = "macos"))]
mod picker {
    use super::*;

    pub fn pick_folder(window: &WebviewWindow, tell: oneshot::Sender<Option<PathBuf>>) {
        let picked = rfd::AsyncFileDialog::new()
            .set_title(PICK_TITLE)
            .set_parent(window)
            .pick_folder();
        tauri::async_runtime::spawn(async move {
            let _ = tell.send(picked.await.map(|folder| folder.path().into()));
        });
    }
}

/// GTK's own, which the window is made of: the desktop portal may be
/// missing, and rfd runs GTK on a second thread.
#[cfg(not(any(windows, target_os = "macos")))]
mod native {
    use std::cell::Cell;
    use std::sync::mpsc;

    use gtk::prelude::*;
    use gtk::{ButtonsType, DialogFlags, FileChooserAction, MessageType, ResponseType};

    use super::*;

    const FLAGS: DialogFlags = DialogFlags::MODAL.union(DialogFlags::DESTROY_WITH_PARENT);

    /// Shows `dialog` and tells what `read` makes of its answer. Closing it
    /// is an answer too; destroyed without one, it drops `tell`.
    fn show<D: IsA<gtk::Dialog> + IsA<gtk::Window> + IsA<gtk::Widget>, T: 'static>(
        dialog: &D,
        tell: oneshot::Sender<T>,
        read: impl Fn(&D, ResponseType) -> T + 'static,
    ) {
        dialog.add_button(CANCEL, ResponseType::Cancel);
        let tell = Cell::new(Some(tell));
        dialog.connect_response(move |dialog, response| {
            if let Some(tell) = tell.take() {
                let _ = tell.send(read(dialog, response));
                // Answers again, now to nobody.
                dialog.close();
            }
        });
        dialog.show_all();
    }

    pub fn confirm(window: &WebviewWindow, question: Question, tell: oneshot::Sender<Answer>) {
        let Ok(parent) = window.gtk_window() else {
            return;
        };
        let dialog = gtk::MessageDialog::new(
            Some(&parent),
            FLAGS,
            MessageType::Warning,
            ButtonsType::None,
            &question.title,
        );
        dialog.set_title(&question.title);
        dialog.set_secondary_text(Some(&question.text));
        // An underscore would mark the next letter as a shortcut.
        let yes = question.yes.replace('_', "__");
        dialog.add_button(&yes, ResponseType::Accept);
        let shown = Instant::now();
        show(&dialog, tell, move |_, answer| {
            Answer::of(answer == ResponseType::Accept, shown)
        });
        dialog.set_default_response(ResponseType::Cancel);
        if let Some(cancel) = dialog.widget_for_response(ResponseType::Cancel) {
            cancel.grab_focus();
        }
    }

    pub fn pick_folder(window: &WebviewWindow, tell: oneshot::Sender<Option<PathBuf>>) {
        let Ok(parent) = window.gtk_window() else {
            return;
        };
        let dialog = gtk::FileChooserDialog::new(
            Some(PICK_TITLE),
            Some(&parent),
            FileChooserAction::SelectFolder,
        );
        dialog.set_modal(true);
        dialog.set_destroy_with_parent(true);
        dialog.add_button("Choose", ResponseType::Accept);
        show(&dialog, tell, |dialog, answer| {
            (answer == ResponseType::Accept)
                .then(|| dialog.filename())
                .flatten()
        });
        dialog.set_default_response(ResponseType::Accept);
    }

    /// GTK starts the user's program itself; `xdg-open` is a shell script.
    pub fn open(system: &System, url: &str) -> Result<(), String> {
        let (tell, told) = mpsc::channel();
        let url = url.to_owned();
        system.on_main(move |window| {
            let window = window.gtk_window().ok();
            let time = gtk::current_event_time();
            let opened = gtk::show_uri_on_window(window.as_ref(), &url, time);
            let _ = tell.send(opened.map_err(|e| e.to_string()));
        });
        let gone = |_| Err("the window is gone".into());
        told.recv().unwrap_or_else(gone)
    }
}

/// Dialogs a test answers.
#[cfg(test)]
pub mod fake {
    use tokio::sync::mpsc;

    use super::*;

    /// What was asked, and where its answer goes.
    #[derive(Debug)]
    pub enum Shown {
        Confirm(Question, oneshot::Sender<Answer>),
        PickFolder(oneshot::Sender<Option<PathBuf>>),
        OpenLink(String),
    }

    pub struct Fake(mpsc::UnboundedSender<Shown>);

    pub fn fake() -> (Fake, mpsc::UnboundedReceiver<Shown>) {
        let (shown, seen) = mpsc::unbounded_channel();
        (Fake(shown), seen)
    }

    impl Dialogs for Fake {
        fn confirm(&self, question: Question) -> oneshot::Receiver<Answer> {
            let (tell, told) = oneshot::channel();
            let _ = self.0.send(Shown::Confirm(question, tell));
            told
        }

        fn pick_folder(&self) -> oneshot::Receiver<Option<PathBuf>> {
            let (tell, told) = oneshot::channel();
            let _ = self.0.send(Shown::PickFolder(tell));
            told
        }

        fn open_link(&self, url: &str) -> Result<(), String> {
            let _ = self.0.send(Shown::OpenLink(url.into()));
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pause_grows_with_each_no_and_ends_with_a_yes() {
        let start = Instant::now();
        let mut now = start;
        let mut noes = Noes::default();
        assert!(noes.over(now));
        for pause in [0, 1, 2, 4, 8, 16, 30, 30, 30] {
            noes.answered(false, now);
            let pause = Duration::from_secs(pause);
            let before = pause.checked_sub(Duration::from_millis(1));
            assert!(before.is_none_or(|before| !noes.over(now + before)));
            now += pause;
            assert!(noes.over(now), "{pause:?}");
        }
        noes.answered(true, now);
        noes.answered(false, now);
        assert!(noes.over(now), "the first no after a yes");
        noes.answered(false, now);
        assert!(!noes.over(now));
        noes.answered(false, now + FORGOTTEN);
        assert!(noes.over(now + FORGOTTEN), "long after the last");
        noes.count = u32::MAX - 1;
        noes.answered(false, now + FORGOTTEN);
        assert!(!noes.over(now + FORGOTTEN));
    }

    #[test]
    fn one_dialog_shows_at_a_time_and_none_for_a_while_after_two_noes() {
        let asker = Asker::new(Arc::new(Nobody));
        let other = asker.clone();
        let turn = asker.turn();
        assert!(turn.is_ok() && other.turn().is_err());
        drop(turn);
        for _ in 0..2 {
            let turn = other.turn().map(|mut noes| said(&mut noes, Answer::No));
            assert_eq!(turn, Ok(Err("declined in the system's dialog")));
        }
        assert!(asker.turn().is_err_and(|why| why.starts_with("too many")));
    }

    #[test]
    fn a_yes_in_the_dialog_s_first_second_is_none() {
        let mut noes = Noes::default();
        let soon = Answer::Yes(GUARD - Duration::from_millis(1));
        assert!(said(&mut noes, soon).is_err_and(|why| why.contains("less than a second")));
        assert_eq!(said(&mut noes, Answer::Yes(GUARD)), Ok(()));
    }

    #[test]
    fn a_web_or_mail_address_opens_as_it_was_read() {
        for (url, opens) in [
            ("https://example.com", "https://example.com/"),
            (
                "HTTP://Example.COM:80/a?b=c&d=%20#e",
                "http://example.com/a?b=c&d=%20#e",
            ),
            ("http://127.0.0.1:5177/x", "http://127.0.0.1:5177/x"),
            ("http://[::1]:8080/", "http://[::1]:8080/"),
            ("https://example.com/a/../b", "https://example.com/b"),
            // The name as the network has it, so a look-alike shows.
            (
                "https://ex\u{430}mple.com/\u{e9}",
                "https://xn--exmple-4nf.com/%C3%A9",
            ),
            // No shell reads it, so these are only letters.
            (
                "https://example.com/$(id);'&%PATH%",
                "https://example.com/$(id);'&%PATH%",
            ),
            ("mailto:a@example.com", "mailto:a@example.com"),
            (
                "mailto:a@example.com?Subject=Hi%20you&body=1%0D%0A2&cc=b@example.com",
                "mailto:a@example.com?Subject=Hi%20you&body=1%0D%0A2&cc=b@example.com",
            ),
        ] {
            assert_eq!(link(url).as_deref(), Ok(opens), "{url}");
        }
    }

    #[test]
    fn nothing_else_opens() {
        for url in [
            "",
            ":",
            "example.com",
            "/etc/passwd",
            "-a Calculator",
            "file:///etc/passwd",
            "FILE://host/share/x.exe",
            r"\\host\share\x.exe",
            "//host/share/x.exe",
            r"C:\Windows\System32\calc.exe",
            "c:/windows/system32/calc.exe",
            "javascript:alert(1)",
            "data:text/html,x",
            "ms-msdt:/id",
            "smb://host/share",
            "vscode://file/x",
            "view-source:https://example.com",
            "blob:https://example.com/x",
            "https",
            "https:",
            "https:example.com",
            "https:/example.com",
            "https://",
            "https:///example.com",
            "https://?x",
            r"https:\\example.com",
            r"https://example.com\@other.example",
            "https://example.com@other.example/",
            "https://a:b@example.com/",
            "https://exa mple.com",
            "https://example.com:99999/",
            "https://example.com/%zz\u{0}",
        ] {
            let why = link(url);
            assert!(why.is_err_and(|e| e.starts_with("not opened: ")), "{url:?}");
        }
    }

    #[test]
    fn a_character_no_address_has_is_refused_not_mended() {
        let odd = "\0\t\n\r\u{1b}\u{7f}\u{85}\u{a0}\u{2028}\u{3000} \"<>\\^`{|}";
        for c in odd.chars() {
            for url in [
                format!("{c}https://example.com/"),
                format!("https://example.com/{c}"),
                format!("ht{c}tps://example.com/"),
                format!("https://example.com/?a{c}b"),
                format!("mailto:a@example.com?subject=a{c}b"),
            ] {
                assert!(link(&url).is_err(), "{url:?}");
            }
        }
    }

    #[test]
    fn a_mail_address_only_fills_in_a_message() {
        for url in [
            "mailto://a@example.com",
            "mailto:a@example.com?attach=/etc/passwd",
            "mailto:a@example.com?subject=x&ATTACHMENT=/etc/passwd",
            "mailto:a@example.com?%61ttach=/etc/passwd",
            "mailto:a@example.com?subject=x%0Abcc:b@example.com",
            "mailto:a@example.com%0D%0Abcc:b@example.com",
            "mailto:a@example.com?body=%00",
        ] {
            assert!(link(url).is_err(), "{url}");
        }
    }

    #[test]
    fn an_address_has_a_longest_length_also_once_written_out() {
        let of = |len: usize| format!("https://example.com/{}", "a".repeat(len - 20));
        assert!(link(&of(MAX_LINK)).is_ok());
        assert!(link(&of(MAX_LINK + 1)).is_err());
        // Each letter is written as six.
        assert!(link(&format!("https://example.com/{}", "\u{e9}".repeat(2000))).is_err());
    }

    fn question(text: &str) -> Question {
        Question {
            title: "Title".into(),
            text: text.into(),
            yes: "Yes".into(),
            about: String::new(),
        }
    }

    #[test]
    fn a_question_hides_nothing() {
        let shown = |text| question(text).readable().map(|q| q.text);
        assert_eq!(shown("a\r\nb\tc \u{e9}").as_deref(), Some("a\nb c \u{e9}"));
        assert_eq!(
            shown("rm\0 \u{202e}x\u{2066}\u{1b}[8m\r\u{2028}\u{feff}").as_deref(),
            Some("rm\u{fffd} \u{fffd}x\u{fffd}\u{fffd}[8m\u{fffd}\u{fffd}\u{fffd}")
        );
        let odd = Question {
            title: "a\nb\0".into(),
            yes: "c\nd".into(),
            ..question("")
        };
        let odd = odd.readable().map(|q| (q.title, q.yes));
        assert_eq!(odd, Some(("a b\u{fffd}".into(), "c d".into())));
    }

    #[test]
    fn a_question_that_cannot_be_read_whole_is_not_asked() {
        assert!(question(&"\u{e9}".repeat(MAX_TEXT)).readable().is_some());
        assert!(question(&"a".repeat(MAX_TEXT + 1)).readable().is_none());
        assert!(question(&"a\n".repeat(MAX_LINES)).readable().is_some());
        assert!(question(&"\n".repeat(MAX_LINES + 1)).readable().is_none());
        let long = "a".repeat(MAX_TITLE + 1);
        let title = Question {
            title: long.clone(),
            ..question("")
        };
        let yes = Question {
            yes: long,
            ..question("")
        };
        assert!(title.readable().is_none());
        assert!(yes.readable().is_none());
    }

    #[tokio::test]
    async fn a_smoke_run_shows_and_opens_nothing() {
        assert!(Nobody.confirm(question("")).await.is_err());
        assert!(Nobody.pick_folder().await.is_err());
        assert!(Nobody.open_link("https://example.com").is_err());
    }
}
