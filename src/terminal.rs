//! Connects the interface to a real terminal: reads its events, draws the
//! frames, and hands the requests for git to the [`Worker`].

use std::ffi::OsString;
use std::io::{self, Write, stdout};
use std::sync::mpsc::{self, Sender};
use std::thread;

use crossterm::clipboard::CopyToClipboard;
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, SetTitle, disable_raw_mode, enable_raw_mode,
};
use crossterm::{cursor, execute};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::Widget;

use crate::git::Repo;
use crate::render::Theme;
use crate::ui::{App, Effect, Key, Msg, Options, Wheel};
use crate::worker::Worker;

/// What wakes the event loop.
enum Wake {
    Msg(Msg),
    /// The terminal can no longer be read, so there is no way to be told to
    /// quit either.
    InputFailed(io::Error),
    /// A signal asked the process to end.
    Signal,
}

/// Runs the interface on the terminal until the user quits. `args` are the
/// arguments for `git log`.
pub fn run(repo: Repo, args: Vec<OsString>) -> io::Result<()> {
    let (wake, woken) = mpsc::channel();
    let reply = wake.clone();
    let mut worker = Worker::new(repo, args, move |msg| {
        let _ = reply.send(Wake::Msg(msg));
    });
    let mut app = App::new(Options {
        theme: Theme::default(),
        tz: TimeZone::system(),
        now: Timestamp::now().as_second(),
    });

    let mut screen = Screen::enter()?;
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout()))?;
    watch_signals(wake.clone())?;
    thread::spawn(move || read_input(&wake));

    let mut pending = app.start();
    loop {
        // Ages and the dates the log is grouped by are as of this frame.
        pending.extend(app.update(Msg::Now(Timestamp::now().as_second())));
        // The size is asked for rather than tracked from resize events,
        // which can be missed or arrive late.
        let size = terminal.size()?;
        if app.size() != (size.width.into(), size.height.into()) {
            let (width, height) = (size.width, size.height);
            pending.extend(app.update(Msg::Resize { width, height }));
        }
        for effect in pending.drain(..) {
            match effect {
                Effect::Git(request) => worker.run(request),
                Effect::Copy(text) => execute!(stdout(), CopyToClipboard::to_clipboard_from(text))?,
                Effect::Quit => return Ok(()),
            }
        }
        screen.set_mouse(app.mouse())?;
        let rows = app.view();
        terminal.draw(|frame| frame.render_widget(Rows(&rows), frame.area()))?;

        // Wait for one event, then take whatever else has piled up, so a
        // burst of them costs one frame.
        let mut next = woken.recv().ok();
        while let Some(wake) = next {
            match wake {
                Wake::Msg(msg) => pending.extend(app.update(msg)),
                Wake::InputFailed(e) => return Err(e),
                Wake::Signal => return Err(io::Error::other("stopped by a signal")),
            }
            next = woken.try_recv().ok();
        }
    }
}

/// Draws rows of text from the top of an area, one per line.
struct Rows<'a>(&'a [Line<'static>]);

impl Widget for Rows<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        for (y, line) in (area.top()..area.bottom()).zip(self.0) {
            buf.set_line(area.left(), y, line, area.width);
        }
    }
}

/// The terminal while chifle owns it: raw, on the alternate screen. Dropping
/// it gives the terminal back as it was.
struct Screen {
    mouse: bool,
}

impl Screen {
    fn enter() -> io::Result<Self> {
        // A panic must not leave the terminal raw and on the other screen,
        // with its message lost there.
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore(true);
            hook(info);
        }));
        enable_raw_mode()?;
        let screen = Self { mouse: false };
        execute!(
            stdout(),
            EnterAlternateScreen,
            EnableBracketedPaste,
            SetTitle("chifle"),
            cursor::Hide
        )?;
        Ok(screen)
    }

    /// Turns the reporting of taps and the wheel on or off.
    fn set_mouse(&mut self, on: bool) -> io::Result<()> {
        if on != self.mouse {
            self.mouse = on;
            if on {
                execute!(stdout(), EnableMouseCapture)?;
            } else {
                execute!(stdout(), DisableMouseCapture)?;
            }
        }
        Ok(())
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        restore(self.mouse);
    }
}

/// Undoes everything [`Screen`] did. There is nothing to do about a failure
/// here, and the rest should still be tried.
fn restore(mouse: bool) {
    let mut out = stdout();
    if mouse {
        let _ = execute!(out, DisableMouseCapture);
    }
    let _ = execute!(
        out,
        DisableBracketedPaste,
        LeaveAlternateScreen,
        cursor::Show
    );
    let _ = disable_raw_mode();
    let _ = out.flush();
}

/// Ends the event loop when the process is told to stop from outside, as when
/// the SSH session it runs in goes away. Left to their defaults these signals
/// would end the process with the terminal still raw and on the other screen.
#[cfg(unix)]
fn watch_signals(wake: Sender<Wake>) -> io::Result<()> {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    let mut signals = signal_hook::iterator::Signals::new([SIGHUP, SIGINT, SIGTERM])?;
    thread::spawn(move || {
        if signals.forever().next().is_some() {
            let _ = wake.send(Wake::Signal);
        }
    });
    Ok(())
}

#[cfg(not(unix))]
fn watch_signals(_wake: Sender<Wake>) -> io::Result<()> {
    Ok(())
}

fn read_input(wake: &Sender<Wake>) {
    loop {
        let sent = match event::read() {
            Ok(event) => match translate(event) {
                Some(msg) => wake.send(Wake::Msg(msg)),
                None => continue,
            },
            Err(e) => {
                let _ = wake.send(Wake::InputFailed(e));
                return;
            }
        };
        if sent.is_err() {
            return; // the event loop has ended
        }
    }
}

/// Turns a terminal event into a message for the interface, or nothing when
/// the interface has no use for it.
pub fn translate(event: Event) -> Option<Msg> {
    match event {
        Event::Key(key) if key.kind != KeyEventKind::Release => translate_key(key).map(Msg::Key),
        Event::Paste(text) => Some(Msg::Paste(text)),
        Event::Resize(width, height) => Some(Msg::Resize { width, height }),
        Event::Mouse(mouse) => match mouse.kind {
            MouseEventKind::ScrollUp => Some(Msg::Wheel(Wheel::Up)),
            MouseEventKind::ScrollDown => Some(Msg::Wheel(Wheel::Down)),
            MouseEventKind::Down(MouseButton::Left) => Some(Msg::Click { row: mouse.row }),
            _ => None,
        },
        _ => None,
    }
}

fn translate_key(key: KeyEvent) -> Option<Key> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let other = key
        .modifiers
        .intersects(KeyModifiers::ALT | KeyModifiers::SUPER);
    Some(match key.code {
        KeyCode::Char('c') if ctrl => Key::CtrlC,
        KeyCode::Char('u') if ctrl => Key::CtrlU,
        // Any other chord is not the character it is built on.
        KeyCode::Char(_) if ctrl || other => return None,
        KeyCode::Char(c) => Key::Char(c),
        KeyCode::Enter => Key::Enter,
        KeyCode::Esc => Key::Esc,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Left => Key::Left,
        KeyCode::Right => Key::Right,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(code: KeyCode, modifiers: KeyModifiers) -> Event {
        Event::Key(KeyEvent::new(code, modifiers))
    }

    #[test]
    fn keys_become_what_the_interface_tells_apart() {
        let none = KeyModifiers::NONE;
        let cases = [
            (press(KeyCode::Char('j'), none), Some(Key::Char('j'))),
            (
                press(KeyCode::Char('G'), KeyModifiers::SHIFT),
                Some(Key::Char('G')),
            ),
            (press(KeyCode::Char(' '), none), Some(Key::Char(' '))),
            (
                press(KeyCode::Char('c'), KeyModifiers::CONTROL),
                Some(Key::CtrlC),
            ),
            (
                press(KeyCode::Char('u'), KeyModifiers::CONTROL),
                Some(Key::CtrlU),
            ),
            (press(KeyCode::Char('j'), KeyModifiers::CONTROL), None),
            (press(KeyCode::Char('q'), KeyModifiers::ALT), None),
            (press(KeyCode::Enter, none), Some(Key::Enter)),
            (press(KeyCode::Esc, none), Some(Key::Esc)),
            (press(KeyCode::F(5), none), None),
        ];
        for (event, want) in cases {
            assert_eq!(translate(event.clone()), want.map(Msg::Key), "{event:?}");
        }
    }

    #[test]
    fn a_key_release_is_not_a_press() {
        let mut key = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE);
        key.kind = KeyEventKind::Release;
        assert_eq!(translate(Event::Key(key)), None);
    }

    #[test]
    fn the_mouse_reports_the_wheel_and_left_clicks() {
        let mouse = |kind| {
            Event::Mouse(event::MouseEvent {
                kind,
                column: 9,
                row: 4,
                modifiers: KeyModifiers::NONE,
            })
        };
        assert_eq!(
            translate(mouse(MouseEventKind::ScrollDown)),
            Some(Msg::Wheel(Wheel::Down))
        );
        assert_eq!(
            translate(mouse(MouseEventKind::ScrollUp)),
            Some(Msg::Wheel(Wheel::Up))
        );
        assert_eq!(
            translate(mouse(MouseEventKind::Down(MouseButton::Left))),
            Some(Msg::Click { row: 4 })
        );
        assert_eq!(
            translate(mouse(MouseEventKind::Down(MouseButton::Right))),
            None
        );
        assert_eq!(translate(mouse(MouseEventKind::Moved)), None);
        assert_eq!(translate(mouse(MouseEventKind::ScrollLeft)), None);
    }

    #[test]
    fn rows_are_drawn_one_per_line_and_cut_at_the_edge() {
        let rows = vec![Line::from("first row"), Line::from("日本語のテキスト")];
        let mut buf = Buffer::empty(Rect::new(0, 0, 5, 3));
        Rows(&rows).render(buf.area, &mut buf);
        assert_eq!(buf, Buffer::with_lines(["first", "日本 ", "     "]));
    }
}
