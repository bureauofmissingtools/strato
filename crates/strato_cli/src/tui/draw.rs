//! Responsive review panes. Keep the selected group and path across page changes.

use super::{Agent, App, Page};
use crate::output::{
    review::{Finding, Review},
    text::count,
};
use ratatui::{
    Frame,
    layout::{
        Constraint::{Length, Min},
        Layout, Rect,
    },
    style::{Style, Stylize},
    text::{Line, Span, Text},
    widgets::{Block, List, ListState, Paragraph, Wrap},
};

impl App {
    pub(super) fn draw(&mut self, frame: &mut Frame, report: &Review) {
        let area = frame.area();
        self.small = area.width < 30 || area.height < 8;
        if self.small {
            frame.render_widget("Enlarge terminal · q quit", area);
            return;
        }
        let narrow = area.width < 76;
        let [header, counts, body, footer] =
            Layout::vertical([Length(1), Length(1), Min(1), Length(2)]).areas(area);
        self.header(frame, report, header, counts);
        let page = self.page;
        let active = report.findings.get(self.finding);
        match page {
            Page::Findings if active.is_some() && !narrow => {
                let [left, right] =
                    Layout::horizontal([Length((area.width / 3).min(42)), Min(1)]).areas(body);
                // Format only the visible rows, even for very large projects.
                let window = usize::from(left.height.saturating_sub(2) / 2).max(1);
                let start = self.finding.saturating_sub(window - 1);
                let list = report
                    .findings
                    .iter()
                    .enumerate()
                    .skip(start)
                    .take(window)
                    .map(|(i, f)| {
                        Text::from(vec![
                            Line::from(format!("{}. {}", i + 1, f.name).bold()),
                            Line::from(format!(
                                "{} · {}",
                                count(f.paths.len(), "path"),
                                f.category
                            )),
                        ])
                    });
                choices(frame, left, "Ranked fixes", list, self.finding - start);
                self.pane(frame, right, "Blocking path", self.finding_text(report));
            }
            Page::Findings | Page::Next => {
                let heading = if page == Page::Next {
                    "What to verify"
                } else {
                    "Blocking path"
                };
                self.pane(frame, body, heading, self.finding_text(report));
            }
            Page::Coverage => {
                let mut lines = vec!["Scope and gaps".cyan().bold().into()];
                lines.extend(report.coverage.iter().map(|s| Line::from(s.as_str())));
                lines.push(Line::default());
                lines.push(
                    "Only resolved calls are checked. A passing policy can still have gaps.".into(),
                );
                self.pane(frame, body, "Coverage", lines);
            }
            Page::Agents => self.picker(frame, body),
            Page::Preview | Page::Reply => {
                let agent = &self.agents[self.agent];
                let mut lines = vec![];
                if page == Page::Preview {
                    if let (Some(client), Some(adapter)) = (&agent.client, &agent.executable) {
                        lines.push(Line::from(format!("acpx · {}", client.display())).cyan());
                        lines.push(Line::from(format!("Agent · {}", adapter.display())).cyan());
                        lines.push("Sends the text below. The agent’s tools, permissions, provider and charges apply.".yellow().into());
                    } else {
                        lines.push(Line::from(setup_hint(agent)).yellow());
                    }
                    lines.push(Line::default());
                }
                if self.pending.is_some() {
                    lines.push("Waiting for the agent…  Esc cancels the local process.".into());
                } else {
                    lines.extend(self.message.lines().map(|line| Line::raw(line.to_owned())));
                }
                self.pane(frame, body, agent.name, lines);
            }
        }
        let hints = self.shortcuts(active.is_some(), narrow);
        frame.render_widget(
            Paragraph::new(vec![Line::from(hints.0).bold(), Line::from(hints.1).cyan()]),
            footer,
        );
    }

    fn header(&self, frame: &mut Frame, report: &Review, header: Rect, counts: Rect) {
        let status = if header.width < 40 {
            if report.exit_code == 0 {
                " OK ".black().on_green()
            } else {
                " FAIL ".black().on_yellow()
            }
        } else if report.exit_code == 0 {
            " CHECK PASSED ".black().on_green()
        } else {
            " CHECK FAILED ".black().on_yellow()
        };
        let title = match self.page {
            Page::Findings => "Findings",
            Page::Next => "Next steps",
            Page::Coverage => "Coverage",
            Page::Agents => "Choose agent",
            Page::Preview => "Review prompt",
            Page::Reply => "Agent review",
        };
        frame.render_widget(
            Line::from(vec![
                " STRATO ".black().on_cyan().bold(),
                "  ".into(),
                title.bold(),
                "  ".into(),
                status,
            ]),
            header,
        );
        frame.render_widget(
            Line::from(format!(
                " {} · {} · {} · {} · {}",
                count(report.paths, "path"),
                count(report.sites, "site"),
                count(report.files, "file"),
                count(report.warnings, "warning"),
                count(report.unresolved, "unresolved call")
            )),
            counts,
        );
    }

    fn shortcuts(&self, has_findings: bool, narrow: bool) -> (&'static str, &'static str) {
        match self.page {
            Page::Agents => ("↑↓ Choose   Enter Preview", "Esc Back   q Quit"),
            Page::Preview if !self.agents[self.agent].ready() => {
                ("Preview only   Esc Back", "↑↓ Scroll   q Quit")
            }
            Page::Preview => ("Y Send   Esc Back   q Quit", "↑↓ Scroll   PgUp/PgDn Page"),
            Page::Reply if self.pending.is_some() => {
                ("Esc Cancel   q Quit", "Sent data cannot be recalled")
            }
            Page::Findings if has_findings && narrow => (
                "↑↓ Fix  ←→ Path  Enter More",
                "c Gaps  a Agent  PgDn  q Quit",
            ),
            Page::Findings if has_findings => (
                "↑↓ Select fix   ←→ Cycle paths   Enter Next steps   PgUp/PgDn Scroll",
                "c Coverage   a Ask agent   q Quit",
            ),
            Page::Findings => ("c Coverage   a Ask agent", "q Quit"),
            Page::Next => ("Esc Back   ↑↓ Scroll   q Quit", "c Coverage   a Ask agent"),
            Page::Coverage => (
                "Esc Back   ↑↓ Scroll   q Quit",
                "a Ask agent   PgUp/PgDn Page",
            ),
            Page::Reply => ("Esc Back   ↑↓ Scroll   q Quit", "PgUp/PgDn Page"),
        }
    }

    fn finding_text<'a>(&self, report: &'a Review) -> Vec<Line<'a>> {
        let Some(f) = report.findings.get(self.finding) else {
            return vec![
                "No unsuppressed blocking calls found.".bold().into(),
                "Check coverage for skipped work, unresolved calls and policy failures.".into(),
            ];
        };
        let mut lines = vec![
            Line::from(vec![
                format!("{}/{}  ", self.finding + 1, report.findings.len()).cyan(),
                f.name.as_str().bold(),
            ]),
            Line::from(format!(
                "{} · {} · {}",
                f.category,
                f.paths.get(self.path).map_or("", |p| p.role.as_str()),
                count(f.sites, "site")
            )),
        ];
        if self.page == Page::Next {
            advice(&mut lines, f);
            return lines;
        }
        if let Some(p) = f.paths.get(self.path) {
            lines.push(Line::default());
            lines.push(Line::from(vec![
                p.code.as_str().yellow().bold(),
                format!("   Path {} of {}", self.path + 1, f.paths.len()).into(),
            ]));
            for (index, frame) in p.chain.iter().enumerate() {
                let stem = if index == 0 { "  " } else { "→ " };
                lines.push(Line::from(vec![stem.cyan(), Span::raw(frame)]));
            }
            lines.push(Line::default());
            lines.push(label("Async boundary  ", &p.boundary));
            if p.primary != p.terminal && p.primary != p.boundary {
                lines.push(label("Reported at     ", &p.primary));
            }
            lines.push(label("Blocking site   ", &p.terminal));
            lines.push(Line::default());
            lines.push(p.confidence.as_str().into());
            lines.push(p.help.as_str().into());
        }
        if let Some(value) = &f.projection {
            lines.push(Line::default());
            lines.push(label("Estimate  ", value));
        }
        lines
    }

    fn picker(&self, frame: &mut Frame, body: Rect) {
        let [list, detail] =
            Layout::vertical([Min(1), Length(if body.height > 6 { 3 } else { 1 })]).areas(body);
        choices(
            frame,
            list,
            "Local CLIs",
            self.agents.iter().map(|a| {
                let status = if a.executable.is_some() {
                    "Installed".green()
                } else {
                    "Not found".into()
                };
                Line::from(vec![status, format!("   {}", a.name).into()])
            }),
            self.agent,
        );
        let hint = match self.agents.get(self.agent) {
            Some(agent) if !agent.ready() => setup_hint(agent),
            Some(agent) => format!(
                "{} via acpx. Preview first. Nothing is sent until you confirm.",
                agent.bin
            ),
            None => "No supported agents.".into(),
        };
        frame.render_widget(Paragraph::new(hint).wrap(Wrap { trim: false }), detail);
    }

    fn pane(&mut self, frame: &mut Frame, area: Rect, title: &str, lines: Vec<Line<'_>>) {
        let mut block = Block::bordered()
            .title(format!(" {title} "))
            .border_style(Style::new().dark_gray())
            .title_style(Style::new().cyan().bold());
        let inner = block.inner(area);
        self.height = inner.height;
        let body = Paragraph::new(lines).wrap(Wrap { trim: false });
        self.limit = u16::try_from(body.line_count(inner.width))
            .unwrap_or(u16::MAX)
            .saturating_sub(inner.height);
        self.offset = self.offset.min(self.limit);
        if self.limit > 0 {
            block = block.title_bottom(
                Line::from(format!(
                    " {}/{} ",
                    u32::from(self.offset) + 1,
                    u32::from(self.limit) + 1
                ))
                .right_aligned(),
            );
        }
        frame.render_widget(block, area);
        frame.render_widget(body.scroll((self.offset, 0)), inner);
    }
}

fn choices<'a>(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    items: impl Iterator<Item = impl Into<ratatui::widgets::ListItem<'a>>>,
    index: usize,
) {
    let list = List::new(items)
        .block(Block::bordered().title(format!(" {title} ")).cyan())
        .highlight_symbol("› ")
        .highlight_style(Style::new().black().on_cyan().bold());
    frame.render_stateful_widget(
        list,
        area,
        &mut ListState::default().with_selected(Some(index)),
    );
}

fn label<'a>(name: &'static str, value: &'a str) -> Line<'a> {
    Line::from(vec![name.cyan(), value.into()])
}

fn advice<'a>(lines: &mut Vec<Line<'a>>, f: &'a Finding) {
    lines.push(Line::default());
    lines.push(label("Why here  ", &f.rationale));
    lines.push(label("Consider  ", &f.guidance));
    if let Some(value) = &f.projection {
        lines.push(label("Estimate  ", value));
    }
    lines.push(Line::default());
    lines.push("Before changing code".cyan().bold().into());
    lines.push("Confirm the trigger and resource ownership. A worker may be unsafe for thread-bound clients.".into());
    lines.push(Line::default());
    lines.push("Measure under the same load".cyan().bold().into());
    lines.push("Compare request latency, throughput and loop delay before and after. Path counts measure reachability.".into());
    lines.push("For trusted workloads, see strato record --help. Recording runs your code.".into());
    lines.push(Line::default());
    lines.push("Recheck the same scope".cyan().bold().into());
    lines.push("Check that affected paths disappear without new coverage gaps. Test behavior and cancellation.".into());
}

fn setup_hint(agent: &Agent) -> String {
    let mut missing = Vec::new();
    if agent.client.is_none() {
        missing.push("acpx (npm install -g acpx)");
    }
    if agent.executable.is_none() {
        missing.push(agent.bin);
        missing.extend_from_slice(&agent.requires);
    }
    format!(
        "To send, install {} outside the project and reopen this list.",
        missing.join(" + ")
    )
}
