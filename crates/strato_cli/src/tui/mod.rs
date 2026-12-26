//! Foreground-only terminal client for a completed check.

mod draw;
mod prompt;

use std::{io, sync::mpsc, thread, time::Duration};

use ratatui::crossterm::{
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
        KeyModifiers,
    },
    execute,
};

use crate::{
    agents::{self, Agent},
    output::review::{Review, clean},
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Page {
    #[default]
    Findings,
    Next,
    Coverage,
    Agents,
    Preview,
    Reply,
}

#[derive(Default)]
struct App {
    page: Page,
    finding: usize,
    path: usize,
    offset: u16,
    limit: u16,
    height: u16,
    small: bool,
    agents: Vec<Agent>,
    agent: usize,
    message: String,
    pending: Option<Pending>,
}

struct Pending {
    cancel: mpsc::Sender<()>,
    task: thread::JoinHandle<io::Result<String>>,
}

pub(super) fn run(review: &Review) {
    let result = ratatui::try_init().and_then(|mut terminal| {
        // A pasted command or block of text must never confirm a send.
        execute!(io::stdout(), EnableBracketedPaste)?;
        let mut app = App::default();
        let result = app.events(review, &mut terminal);
        app.stop();
        result
    });
    let _ = execute!(io::stdout(), DisableBracketedPaste);
    if let Err(error) = result.and(ratatui::try_restore()) {
        eprintln!("Terminal review unavailable ({error}). Showing the report below.");
    }
}

impl App {
    fn events(
        &mut self,
        review: &Review,
        terminal: &mut ratatui::DefaultTerminal,
    ) -> io::Result<()> {
        'input: loop {
            terminal.draw(|frame| self.draw(frame, review))?;
            // Block on input unless a single outstanding child can also wake the UI.
            while let Some(job) = &self.pending {
                if job.task.is_finished() {
                    self.complete();
                    continue 'input;
                }
                if event::poll(Duration::from_millis(100))? {
                    break;
                }
            }
            if let Event::Key(key) = event::read()?
                && key.kind == KeyEventKind::Press
                && self.key(review, key)
            {
                return Ok(());
            }
        }
    }

    fn show(&mut self, page: Page) {
        self.page = page;
        self.offset = 0;
    }

    fn stop(&mut self) {
        if let Some(job) = self.pending.take() {
            let _ = job.cancel.send(());
            let _ = job.task.join();
        }
    }

    fn complete(&mut self) {
        if let Some(job) = self.pending.take() {
            self.message = match job.task.join() {
                Ok(Ok(reply)) => reply,
                Ok(Err(error)) => format!("Could not get a review. {}", clean(&error.to_string())),
                Err(_) => "Agent stopped unexpectedly.".into(),
            };
        }
    }

    fn send(&mut self) {
        let Some(agent) = self.agents.get(self.agent).filter(|a| a.ready()).cloned() else {
            return;
        };
        let prompt = std::mem::take(&mut self.message);
        let (cancel, child) = mpsc::channel();
        self.show(Page::Reply);
        match thread::Builder::new().spawn(move || agent.send(&prompt, &child)) {
            Ok(task) => self.pending = Some(Pending { cancel, task }),
            Err(_) => self.message = "Could not start the agent.".into(),
        }
    }

    // Return true only when leaving the entire review.
    fn key(&mut self, review: &Review, key: KeyEvent) -> bool {
        use KeyCode::{BackTab, Char, Enter, Esc, Left, Right, Tab};
        if key.code == Char('q')
            || (key.code == Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
        {
            return true;
        }
        if key.code == Esc {
            self.stop();
            match self.page {
                Page::Findings => return true,
                Page::Preview => self.show(Page::Agents),
                _ => self.show(Page::Findings),
            }
        } else if self.small {
            return false;
        } else if self.page == Page::Preview && key.code == Char('Y') {
            self.send();
        } else if self.page == Page::Agents && key.code == Enter {
            if self.agents.get(self.agent).is_some() {
                self.message = prompt::compose(review, self.finding, self.path);
                self.show(Page::Preview);
            }
        } else if matches!(self.page, Page::Findings | Page::Next | Page::Coverage) {
            match key.code {
                Char('a') => {
                    self.agents = agents::catalog(&review.root);
                    self.agent = 0;
                    self.show(Page::Agents);
                }
                Char('c') => self.show(Page::Coverage),
                Char('m') if !review.findings.is_empty() => self.show(Page::Next),
                Enter if self.page == Page::Findings && !review.findings.is_empty() => {
                    self.show(Page::Next);
                }
                Enter | Char('f') => self.show(Page::Findings),
                Left | Right | Tab | BackTab if self.page == Page::Findings => {
                    if let Some(finding) = review.findings.get(self.finding) {
                        let len = finding.paths.len().max(1);
                        let step = if matches!(key.code, Right | Tab) {
                            1
                        } else {
                            len - 1
                        };
                        self.path = (self.path + step) % len;
                        self.offset = 0;
                    }
                }
                _ => self.navigate(key.code, review.findings.len()),
            }
        } else {
            self.navigate(key.code, review.findings.len());
        }
        false
    }

    fn navigate(&mut self, key: KeyCode, count: usize) {
        use KeyCode::{Char, Down, End, Home, PageDown, PageUp, Up};
        let step = self.height.saturating_sub(1).max(1);
        let scroll = |index: &mut usize, len: usize| {
            let last = len.saturating_sub(1);
            *index = match key {
                Up | Char('k') => index.saturating_sub(1),
                Down | Char('j') => (*index + 1).min(last),
                Home => 0,
                End => last,
                _ => return,
            };
        };
        match key {
            PageDown | Char(' ') => self.offset = self.offset.saturating_add(step).min(self.limit),
            PageUp => self.offset = self.offset.saturating_sub(step),
            _ if self.page == Page::Agents => scroll(&mut self.agent, self.agents.len()),
            _ if self.page == Page::Findings => {
                let old = self.finding;
                scroll(&mut self.finding, count);
                if self.finding != old {
                    self.path = 0;
                    self.offset = 0;
                }
            }
            Up | Char('k') => self.offset = self.offset.saturating_sub(1),
            Down | Char('j') => self.offset = self.offset.saturating_add(1).min(self.limit),
            Home => self.offset = 0,
            End => self.offset = self.limit,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::review::{Finding, Path};
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn small_terminals_cannot_navigate_blindly_and_resize_keeps_context() {
        let review = Review {
            findings: vec![Finding {
                name: "fetch".into(),
                paths: vec![Path::default(), Path::default()],
                ..Finding::default()
            }],
            ..Review::default()
        };
        let mut app = App::default();
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        for (width, height) in [(120, 38), (30, 8), (15, 4), (80, 24)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal.draw(|frame| app.draw(frame, &review)).unwrap();
            let screen = format!("{:?}", terminal.backend().buffer());
            if width == 15 {
                app.key(&review, key(KeyCode::Char('a')));
                assert!(app.page == Page::Findings);
                assert!(screen.contains("Enlarge"));
            } else {
                assert!(screen.contains("fetch"));
                if width == 120 {
                    assert!(screen.contains("Ranked fixes"));
                    app.key(&review, key(KeyCode::Right));
                }
                assert_eq!(app.path, 1);
            }
        }
    }
}
