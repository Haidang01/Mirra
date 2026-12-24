use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use mirra_core::{DeviceInfo, MirraConfig, Result};
use mirra_diagnostics::{run_diagnostics, CheckStatus, DiagnosticReport};
use mirra_ios::discover_all_devices;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Paragraph, Row, Table, Tabs, Wrap};
use ratatui::{Frame, Terminal};
use std::io;
use std::time::Duration;

#[derive(Debug, Clone)]
pub enum TuiAction {
    Quit,
    LaunchMirror(DeviceInfo),
    LaunchDemo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    Devices = 0,
    Diagnostics = 1,
    Help = 2,
}

impl ActiveTab {
    fn next(self) -> Self {
        match self {
            ActiveTab::Devices => ActiveTab::Diagnostics,
            ActiveTab::Diagnostics => ActiveTab::Help,
            ActiveTab::Help => ActiveTab::Devices,
        }
    }
}

struct AppState {
    tab: ActiveTab,
    devices: Vec<DeviceInfo>,
    selected_device: usize,
    report: Option<DiagnosticReport>,
    selected_check: usize,
    status_line: String,
}

/// Launches the interactive ratatui TUI Dashboard and returns the user's chosen action
/// (e.g., open mirror window for a selected device, launch demo window, or quit).
pub async fn run_tui_dashboard(config: &MirraConfig) -> Result<TuiAction> {
    let devices = discover_all_devices(&config.usbmuxd_addr, Duration::from_millis(350)).await;
    let report = run_diagnostics(config).await;

    let mut state = AppState {
        tab: ActiveTab::Devices,
        devices,
        selected_device: 0,
        report: Some(report),
        selected_check: 0,
        status_line: "Ready. Press [m] to mirror selected iPhone, [k] for 60fps Demo, [d] to re-run Doctor, [q] to quit.".to_string(),
    };

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let result_action = loop {
        terminal.draw(|f| draw_ui(f, &state))?;

        if event::poll(Duration::from_millis(120))? {
            if let Event::Key(key) = event::read()? {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                match key.code {
                    KeyCode::Char('q') | KeyCode::Esc => {
                        break TuiAction::Quit;
                    }
                    KeyCode::Tab => {
                        state.tab = state.tab.next();
                    }
                    KeyCode::Char('1') => state.tab = ActiveTab::Devices,
                    KeyCode::Char('2') => state.tab = ActiveTab::Diagnostics,
                    KeyCode::Char('3') => state.tab = ActiveTab::Help,
                    KeyCode::Down | KeyCode::Char('j') => match state.tab {
                        ActiveTab::Devices if !state.devices.is_empty() => {
                            state.selected_device =
                                (state.selected_device + 1) % state.devices.len();
                        }
                        ActiveTab::Diagnostics => {
                            if let Some(rep) = &state.report {
                                if !rep.checks.is_empty() {
                                    state.selected_check =
                                        (state.selected_check + 1) % rep.checks.len();
                                }
                            }
                        }
                        _ => {}
                    },
                    KeyCode::Up | KeyCode::Char('k') if state.tab != ActiveTab::Devices => {
                        if state.tab == ActiveTab::Diagnostics {
                            if let Some(rep) = &state.report {
                                if !rep.checks.is_empty() {
                                    state.selected_check =
                                        (state.selected_check + rep.checks.len() - 1)
                                            % rep.checks.len();
                                }
                            }
                        }
                    }
                    KeyCode::Up => {
                        if state.tab == ActiveTab::Devices && !state.devices.is_empty() {
                            state.selected_device = (state.selected_device + state.devices.len()
                                - 1)
                                % state.devices.len();
                        }
                    }
                    KeyCode::Char('r') => {
                        state.status_line = "Refreshing USB & Wi-Fi devices...".into();
                        terminal.draw(|f| draw_ui(f, &state))?;
                        state.devices =
                            discover_all_devices(&config.usbmuxd_addr, Duration::from_millis(450))
                                .await;
                        state.selected_device = 0;
                        state.status_line = format!("Found {} device(s).", state.devices.len());
                    }
                    KeyCode::Char('d') => {
                        state.tab = ActiveTab::Diagnostics;
                        state.status_line = "Running 8-layer auto-diagnostics...".into();
                        terminal.draw(|f| draw_ui(f, &state))?;
                        state.report = Some(run_diagnostics(config).await);
                        state.selected_check = 0;
                        state.status_line = "Diagnostics completed.".into();
                    }
                    KeyCode::Char('m') | KeyCode::Enter if state.tab == ActiveTab::Devices => {
                        if let Some(dev) = state.devices.get(state.selected_device).cloned() {
                            break TuiAction::LaunchMirror(dev);
                        } else {
                            state.status_line = "No iPhone detected. Press [k] to launch the 60fps Demo Window or [2] for Diagnostics.".into();
                        }
                    }
                    KeyCode::Char('k') => {
                        break TuiAction::LaunchDemo;
                    }
                    _ => {}
                }
            }
        }
    };

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;

    Ok(result_action)
}

fn draw_ui(f: &mut Frame, state: &AppState) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(10),
            Constraint::Length(3),
        ])
        .split(f.area());

    let titles = [
        "[1] Devices",
        "[2] Auto-Diagnostics (8 Layers)",
        "[3] Controls & Setup",
    ]
    .iter()
    .map(|t| Line::from(Span::styled(*t, Style::default().fg(Color::Cyan))))
    .collect::<Vec<_>>();

    let tabs =
        Tabs::new(titles)
            .block(Block::default().borders(Borders::ALL).title(
                " Mirra v0.1 — Local iOS Mirror & Desktop Control (Windows-First, Pure Rust) ",
            ))
            .select(state.tab as usize)
            .highlight_style(
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            );
    f.render_widget(tabs, chunks[0]);

    match state.tab {
        ActiveTab::Devices => draw_devices_tab(f, state, chunks[1]),
        ActiveTab::Diagnostics => draw_diagnostics_tab(f, state, chunks[1]),
        ActiveTab::Help => draw_help_tab(f, chunks[1]),
    }

    let footer = Paragraph::new(Line::from(vec![
        Span::styled(
            " STATUS: ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(" {}", state.status_line)),
    ]))
    .block(Block::default().borders(Borders::ALL));
    f.render_widget(footer, chunks[2]);
}

fn draw_devices_tab(f: &mut Frame, state: &AppState, area: Rect) {
    let cols = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(6), Constraint::Length(5)])
        .split(area);

    let header = Row::new(["Name", "UDID", "Transport", "IP", "State"]).style(
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
    );

    let rows: Vec<Row> = if state.devices.is_empty() {
        vec![Row::new([
            Cell::from("No iPhone detected over USB or Wi-Fi"),
            Cell::from("-"),
            Cell::from("-"),
            Cell::from("-"),
            Cell::from("Press [2] Diagnostics or [k] Demo"),
        ])
        .style(Style::default().fg(Color::DarkGray))]
    } else {
        state
            .devices
            .iter()
            .enumerate()
            .map(|(i, d)| {
                let style = if i == state.selected_device {
                    Style::default()
                        .bg(Color::DarkGray)
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                Row::new([
                    Cell::from(d.name.clone()),
                    Cell::from(d.short_udid()),
                    Cell::from(d.connection.to_string()),
                    Cell::from(
                        d.ip_address
                            .clone()
                            .unwrap_or_else(|| "127.0.0.1 (USB)".into()),
                    ),
                    Cell::from(d.state.to_string()),
                ])
                .style(style)
            })
            .collect()
    };

    let table = Table::new(
        rows,
        [
            Constraint::Percentage(26),
            Constraint::Percentage(22),
            Constraint::Percentage(12),
            Constraint::Percentage(22),
            Constraint::Percentage(18),
        ],
    )
    .header(header)
    .block(
        Block::default()
            .borders(Borders::ALL)
            .title(" Connected iOS Devices "),
    );
    f.render_widget(table, cols[0]);

    let summary_text = if let Some(rep) = &state.report {
        format!(
            "Health Snapshot: {} PASS | {} WARN | {} FAIL | {} SKIP   •   Keys: [Enter/m] Mirror Selected  [k] 60fps Demo Window  [r] Rescan  [d] Doctor  [Tab] Switch Tab  [q] Quit",
            rep.count_by_status(CheckStatus::Pass),
            rep.count_by_status(CheckStatus::Warn),
            rep.count_by_status(CheckStatus::Fail),
            rep.count_by_status(CheckStatus::Skipped),
        )
    } else {
        "Press [d] to run 8-layer Auto-Diagnostics.".into()
    };

    let box_widget = Paragraph::new(summary_text)
        .wrap(Wrap { trim: true })
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Quick Actions "),
        );
    f.render_widget(box_widget, cols[1]);
}

fn draw_diagnostics_tab(f: &mut Frame, state: &AppState, area: Rect) {
    let split = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(8), Constraint::Length(7)])
        .split(area);

    let Some(report) = &state.report else {
        let p = Paragraph::new("No diagnostic report yet. Press [d] to run.").block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Diagnostics "),
        );
        f.render_widget(p, area);
        return;
    };

    let header = Row::new(["Code", "Status", "Layer / Check", "Summary", "ms"]).style(
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
    );

    let rows: Vec<Row> = report
        .checks
        .iter()
        .enumerate()
        .map(|(idx, c)| {
            let status_color = match c.status {
                CheckStatus::Pass => Color::Green,
                CheckStatus::Warn => Color::Yellow,
                CheckStatus::Fail => Color::Red,
                CheckStatus::Skipped => Color::DarkGray,
            };
            let row_style = if idx == state.selected_check {
                Style::default().bg(Color::DarkGray)
            } else {
                Style::default()
            };
            Row::new([
                Cell::from(c.code.clone()),
                Cell::from(c.status.to_string()).style(
                    Style::default()
                        .fg(status_color)
                        .add_modifier(Modifier::BOLD),
                ),
                Cell::from(c.title.clone()),
                Cell::from(c.summary.clone()),
                Cell::from(format!("{}", c.duration_ms)),
            ])
            .style(row_style)
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Length(7),
            Constraint::Length(7),
            Constraint::Percentage(28),
            Constraint::Percentage(52),
            Constraint::Length(6),
        ],
    )
    .header(header)
    .block(
        Block::default()
            .borders(Borders::ALL)
            .title(" 8-Layer Connection Diagnostics (Up/Down to inspect remediation) "),
    );
    f.render_widget(table, split[0]);

    let detail_lines = if let Some(sel) = report.checks.get(state.selected_check) {
        vec![
            Line::from(vec![
                Span::styled(
                    "Layer: ",
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(sel.layer.label()),
            ]),
            Line::from(vec![
                Span::styled(
                    "Details: ",
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(sel.details.as_deref().unwrap_or("None")),
            ]),
            Line::from(vec![
                Span::styled(
                    "Remediation: ",
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(sel.remediation.as_deref().unwrap_or("No action needed.")),
            ]),
        ]
    } else {
        vec![Line::from("Select a diagnostic check to inspect details.")]
    };

    let detail = Paragraph::new(detail_lines)
        .wrap(Wrap { trim: true })
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Selected Check Details & Fix Guidance "),
        );
    f.render_widget(detail, split[1]);
}

fn draw_help_tab(f: &mut Frame, area: Rect) {
    let lines = vec![
        Line::from(Span::styled(
            "Mirror Window Controls (Native GPU Window)",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from("  Left Click             -> iOS Tap"),
        Line::from("  Left Drag              -> iOS Swipe / Drag"),
        Line::from("  Mouse Wheel            -> Vertical / Horizontal Scroll"),
        Line::from("  Ctrl + Drag / Scroll   -> 2-Finger Pinch-to-Zoom"),
        Line::from("  Right Click            -> Edge Swipe Back (configurable)"),
        Line::from("  Middle Click / Esc     -> Home Button"),
        Line::from("  Keyboard / IME         -> Type Unicode / Vietnamese directly"),
        Line::from("  Ctrl+C / Ctrl+V        -> 2-Way Clipboard Sync (iPhone <-> PC)"),
        Line::from("  Ctrl+Shift+H / L       -> Home / Lock Screen"),
        Line::from("  Ctrl+Shift+Up / Down   -> Volume Up / Volume Down"),
        Line::from("  Ctrl+Shift+S           -> Save Local PNG Screenshot"),
        Line::from(""),
        Line::from(Span::styled(
            "CLI Quick Reference",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from("  mirra                  -> Open this TUI Dashboard"),
        Line::from("  mirra doctor [--fix]   -> Run 8-layer auto-diagnostics & safe fixes"),
        Line::from("  mirra doctor --json    -> Export privacy-redacted diagnostics JSON"),
        Line::from("  mirra devices          -> List USB & Wi-Fi iPhones"),
        Line::from("  mirra connect          -> Auto-connect USB/Wi-Fi + WDA + GPU Mirror"),
        Line::from("  mirra demo             -> Launch 60fps interactive Mock iPhone window"),
    ];

    let p = Paragraph::new(lines).wrap(Wrap { trim: true }).block(
        Block::default()
            .borders(Borders::ALL)
            .title(" Controls & CLI Reference "),
    );
    f.render_widget(p, area);
}
