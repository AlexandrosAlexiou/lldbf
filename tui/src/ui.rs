//! Drawing. Reads `App`, and records the geometry it used so mouse clicks and paging can refer to it.

use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;

use crate::app::{App, Ask, BpEdit, BpKind, Cat, State, Tab, Tree};
use crate::theme;

fn fg(c: Color) -> Style {
    Style::new().fg(c)
}

fn bold(c: Color) -> Style {
    fg(c).add_modifier(Modifier::BOLD)
}

fn dim() -> Style {
    fg(theme::dim())
}

/// Path as the user would type it from the program's working directory.
fn short<'a>(path: &'a str, cwd: &str) -> &'a str {
    path.strip_prefix(cwd).map_or(path, |p| p.trim_start_matches('/'))
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    f.render_widget(Block::new().style(Style::new().bg(theme::bg()).fg(theme::fg())), area);
    app.areas = [Rect::default(); 4];
    app.tab_hits.clear();
    let [top, main, bottom] = Layout::vertical([Constraint::Length(1), Constraint::Min(0), Constraint::Length(1)]).areas(area);
    status_bar(f, app, top);
    hints(f, app, bottom);
    if app.zoom {
        pane(f, app, app.focus, main);
    } else {
        let [upper, lower] = Layout::vertical([Constraint::Percentage(68), Constraint::Percentage(32)]).areas(main);
        let [left, right] = Layout::horizontal([Constraint::Percentage(62), Constraint::Percentage(38)]).areas(upper);
        let [right_top, right_bottom] = Layout::vertical([Constraint::Percentage(55), Constraint::Percentage(45)]).areas(right);
        for (i, rect) in [left, right_top, right_bottom, lower].into_iter().enumerate() {
            pane(f, app, i, rect);
        }
    }
    if app.prompt.as_ref().is_some_and(|p| !matches!(p.ask, Ask::Console)) {
        popup(f, app, area);
    }
    if app.help {
        help(f, area);
    }
}

fn status_bar(f: &mut Frame, app: &App, area: Rect) {
    f.buffer_mut().set_style(area, Style::new().bg(theme::bg_dark()));
    let (badge, color) = match app.state {
        State::Starting => ("STARTING", theme::dim()),
        State::Ready => ("READY", theme::accent()),
        State::Running => ("RUNNING", theme::green()),
        State::Stopped => ("STOPPED", theme::warn()),
        State::Exited => ("EXITED", theme::red()),
    };
    let target = app.cfg.pid.map_or(file_name(&app.cfg.program).to_string(), |pid| format!("pid {pid}"));
    let mut left = vec![
        Span::styled(" lldbf ", bold(theme::accent())),
        Span::styled(format!(" {target} "), bold(theme::fg())),
        Span::styled(format!(" {badge} "), bold(color)),
        Span::styled(format!(" {}", app.status), fg(theme::fg())),
    ];
    if let Some(fr) = app.frames.get(app.frame).filter(|_| app.state == State::Stopped) {
        left.push(Span::styled(format!("  in {}", fr.name), dim()));
    }
    let flags: Vec<&str> = [(app.disasm, "ASM"), (app.hex, "HEX"), (app.zoom, "ZOOM")].iter().filter(|x| x.0).map(|x| x.1).collect();
    let right = vec![Span::styled(flags.join(" "), bold(theme::number())), Span::styled("  ? help ", dim())];
    f.render_widget(Paragraph::new(Line::from(left)), area);
    f.render_widget(Paragraph::new(Line::from(right)).alignment(Alignment::Right), area);
}

fn hints(f: &mut Frame, app: &App, area: Rect) {
    f.buffer_mut().set_style(area, Style::new().bg(theme::bg_dark()));
    if !app.msg.is_empty() {
        return f.render_widget(Paragraph::new(Span::styled(format!(" {}", app.msg), fg(theme::warn()))), area);
    }
    let keys: &[(&str, &str)] = match (&app.prompt, app.state) {
        // While something is being typed, letters are text: only these keys still act.
        (Some(p), _) if matches!(p.ask, Ask::Console) => &[
            ("Enter", "run"),
            ("Tab", "complete"),
            ("↑↓", "history"),
            ("Esc", "back to keys"),
            ("F5", "continue"),
            ("F10", "next"),
            ("F11", "step in"),
            ("F12", "step out"),
        ],
        (Some(_), _) => &[("Enter", "accept"), ("Esc", "cancel")],
        (None, State::Ready) => {
            &[("c", "run"), ("n", "run to main"), ("b", "breakpoint"), ("F", "break on function"), ("e", "open file"), (":", "lldb command"), ("q", "quit")]
        }
        (None, State::Starting | State::Running) => &[("p", "pause"), ("I", "send input to program"), (":", "lldb command"), ("q", "quit")],
        (None, State::Stopped) => &[
            ("c", "continue"),
            ("n", "next"),
            ("s", "step in"),
            ("o", "step out"),
            ("u", "run to cursor"),
            ("b", "breakpoint"),
            ("w", "watch"),
            (":", "lldb command"),
        ],
        (None, State::Exited) => &[("R", "restart"), ("b", "breakpoint"), ("q", "quit")],
    };
    // Most useful first; whatever does not fit whole is left out.
    let (mut spans, mut used) = (Vec::new(), 0);
    for (k, d) in keys {
        used += k.chars().count() + d.chars().count() + 3;
        if used > area.width as usize {
            break;
        }
        spans.extend([Span::styled(format!(" {k} "), bold(theme::accent())), Span::styled(format!("{d} "), dim())]);
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// One bordered pane; its tabs are written onto the top border.
fn pane(f: &mut Frame, app: &mut App, i: usize, area: Rect) {
    let focused = app.focus == i;
    let block = Block::bordered().border_type(BorderType::Rounded).border_style(fg(if focused { theme::accent() } else { theme::border() }));
    let inner = block.inner(area);
    f.render_widget(block, area);
    let mut x = area.x + 2;
    let mut label = |text: String, style: Style, tab: Option<Tab>, app: &mut App| {
        let w = text.chars().count() as u16;
        if x + w < area.right() {
            f.buffer_mut().set_string(x, area.y, &text, style);
            if let Some(tab) = tab {
                app.tab_hits.push((Rect::new(x, area.y, w, 1), tab));
            }
            x += w + 1;
        }
    };
    let tabs: Vec<(usize, Tab)> = Tab::ALL.into_iter().enumerate().filter(|(_, t)| t.pane() == i).collect();
    // In a narrow pane the inactive tabs shrink to their number.
    let compact = tabs.iter().map(|(_, t)| t.title().len() + 5).sum::<usize>() + 2 > area.width as usize;
    for (n, tab) in tabs {
        let active = app.tabs[i] == tab;
        let style = match (active, focused) {
            (true, true) => bold(theme::bg()).bg(theme::accent()),
            (true, false) => bold(theme::fg()),
            _ => dim(),
        };
        let text = if compact && !active { format!(" {} ", n + 1) } else { format!(" {} {} ", n + 1, tab.title()) };
        label(text, style, Some(tab), app);
    }
    if app.tabs[i] == Tab::Source && !app.src.is_empty() {
        let name = if app.src.starts_with("asm:") { "disassembly".to_string() } else { format!("{}:{}", short(&app.src, &app.cfg.cwd), app.cursor + 1) };
        label(format!(" {name} "), fg(theme::fg()), None, app);
    }
    app.areas[i] = inner;
    match app.tabs[i] {
        Tab::Source => source(f, app, inner, focused),
        Tab::Vars => tree(f, &mut app.vars, inner, focused, app.hex, "Variables appear when the program stops."),
        Tab::Watch => tree(f, &mut app.watch, inner, focused, app.hex, "No watch expressions. Press w to add one."),
        Tab::Stack => stack(f, app, inner, focused),
        Tab::Threads => threads(f, app, inner, focused),
        Tab::Breaks => breaks(f, app, inner, focused),
        Tab::Console => console(f, app, inner),
        Tab::Memory => memory(f, app, inner),
    }
}

fn placeholder(f: &mut Frame, area: Rect, text: &str) {
    let width = area.width.saturating_sub(2).max(1);
    // Room for the wrapped text, roughly centred.
    let height = ((text.chars().count() as u16).div_ceil(width) + 1).min(area.height);
    let rect = Rect { x: area.x + 1, y: area.y + (area.height - height) / 2, width, height };
    f.render_widget(Paragraph::new(Span::styled(text, dim())).alignment(Alignment::Center).wrap(Wrap { trim: true }), rect);
}

fn list(f: &mut Frame, items: Vec<ListItem>, state: &mut ListState, area: Rect, focused: bool) {
    if state.selected().is_none() {
        state.select(Some(0));
    }
    let highlight = Style::new().bg(if focused { theme::sel_bg() } else { theme::cursor_bg() });
    f.render_stateful_widget(List::new(items).highlight_style(highlight), area, state);
}

fn source(f: &mut Frame, app: &mut App, area: Rect, focused: bool) {
    app.src_h = area.height as usize;
    let lines = app.lines();
    if lines.is_empty() {
        let text = match (app.src.is_empty(), app.state) {
            (false, _) => format!("No source text for {}", app.src),
            (_, State::Starting) => "Loading program...".to_string(),
            (_, State::Ready) if app.locating => "Looking for main...".to_string(),
            (_, State::Ready) => "No debug info for main. Press e to open a source file, or c to run.".to_string(),
            _ => "No source for this location. Press e to open a file.".to_string(),
        };
        return placeholder(f, area, &text);
    }
    // The line the selected frame is executing, if it is in this file.
    let pc =
        app.frames.get(app.frame).filter(|fr| app.state == State::Stopped && fr.key().as_deref() == Some(app.src.as_str())).map(|fr| fr.line.saturating_sub(1));
    let digits = lines.len().to_string().len().max(3);
    let gutter = digits as u16 + 5;
    let [gutter_area, code_area] = Layout::horizontal([Constraint::Length(gutter), Constraint::Min(0)]).areas(area);
    let (mut marks, mut code) = (Vec::new(), Vec::new());
    for (row, i) in (app.top..lines.len()).take(area.height as usize).enumerate() {
        let background = if pc == Some(i) {
            Some(theme::pc_bg())
        } else if i == app.cursor && focused {
            Some(theme::cursor_bg())
        } else {
            None
        };
        if let Some(bg) = background {
            f.buffer_mut().set_style(Rect::new(area.x, area.y + row as u16, area.width, 1), Style::new().bg(bg));
        }
        let mark = match app.bp_on_line(i).map(|n| &app.bps[n]) {
            Some(b) if !b.on => Span::styled("○", dim()),
            Some(b) if !b.log.is_empty() => Span::styled("◇", fg(theme::red())),
            Some(b) if !b.cond.is_empty() || b.from_hit > 0 => Span::styled("◆", fg(theme::red())),
            Some(_) => Span::styled("●", fg(theme::red())),
            None => Span::raw(" "),
        };
        let number = Span::styled(format!(" {:>digits$} ", i + 1), if i == app.cursor { fg(theme::fg()) } else { dim() });
        let arrow = if pc == Some(i) { Span::styled("▶ ", bold(theme::pc())) } else { Span::raw("  ") };
        marks.push(Line::from(vec![mark, number, arrow]));
        code.push(lines[i].clone());
    }
    f.render_widget(Paragraph::new(marks), gutter_area);
    f.render_widget(Paragraph::new(code).scroll((0, app.hscroll)), code_area);
    app.gutter = gutter;
}

/// Integers as hex; anything else unchanged.
fn hex(value: &str) -> String {
    match (value.parse::<i64>(), value.parse::<u64>()) {
        (Ok(n), _) if n < 0 => format!("-{:#x}", n.unsigned_abs()),
        (_, Ok(n)) => format!("{n:#x}"),
        _ => value.to_string(),
    }
}

fn tree(f: &mut Frame, t: &mut Tree, area: Rect, focused: bool, as_hex: bool, empty: &str) {
    if t.rows.is_empty() {
        return placeholder(f, area, empty);
    }
    let items: Vec<ListItem> = t
        .rows
        .iter()
        .map(|v| {
            let arrow = if v.vref == 0 {
                "  "
            } else if v.open {
                "▾ "
            } else {
                "▸ "
            };
            let name = if v.depth == 0 { bold(theme::accent()) } else { fg(theme::name()) };
            let value = match v.value.chars().next() {
                _ if v.bad => fg(theme::red()),
                _ if v.changed => bold(theme::warn()),
                Some('"' | '\'') => fg(theme::green()),
                Some(c) if c.is_ascii_digit() || c == '-' => fg(theme::number()),
                _ => fg(theme::fg()),
            };
            let mut spans = vec![Span::raw("  ".repeat(v.depth)), Span::styled(arrow, dim()), Span::styled(&v.name, name)];
            if !v.value.is_empty() {
                spans.push(Span::styled(" = ", dim()));
                spans.push(Span::styled(if as_hex { hex(&v.value) } else { v.value.clone() }, value));
            }
            if !v.ty.is_empty() {
                spans.push(Span::styled(format!("  {}", v.ty), dim().add_modifier(Modifier::ITALIC)));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    list(f, items, &mut t.list, area, focused);
}

fn stack(f: &mut Frame, app: &mut App, area: Rect, focused: bool) {
    if app.frames.is_empty() {
        return placeholder(f, area, "The call stack appears when the program stops.");
    }
    let items: Vec<ListItem> = app
        .frames
        .iter()
        .enumerate()
        .map(|(i, fr)| {
            let (place, style) = match &fr.path {
                Some(p) if fr.sref == 0 => (format!("{}:{}", file_name(p), fr.line), fg(theme::fg())),
                _ => ("no source".to_string(), dim()),
            };
            let arrow = if i == 0 { Span::styled(" ▶ ", bold(theme::pc())) } else { Span::raw("   ") };
            // Long C++ and Rust names are cut so the location stays readable.
            let room = (area.width as usize).saturating_sub(place.chars().count() + 5).max(8);
            let name = if fr.name.chars().count() > room { fr.name.chars().take(room - 1).chain(['…']).collect() } else { fr.name.clone() };
            ListItem::new(Line::from(vec![arrow, Span::styled(name, style), Span::styled(format!("  {place}"), dim())]))
        })
        .collect();
    list(f, items, &mut app.stack, area, focused);
}

fn threads(f: &mut Frame, app: &mut App, area: Rect, focused: bool) {
    if app.threads.is_empty() {
        return placeholder(f, area, "Threads appear when the program stops.");
    }
    let items: Vec<ListItem> = app
        .threads
        .iter()
        .map(|(id, name)| {
            let arrow = if *id == app.thread { Span::styled(" ▶ ", bold(theme::pc())) } else { Span::raw("   ") };
            ListItem::new(Line::from(vec![arrow, Span::raw(name)]))
        })
        .collect();
    list(f, items, &mut app.thread_list, area, focused);
}

fn breaks(f: &mut Frame, app: &mut App, area: Rect, focused: bool) {
    let live = matches!(app.state, State::Ready | State::Running | State::Stopped);
    let mut items: Vec<ListItem> = app
        .bps
        .iter()
        .map(|b| {
            let place = b.place().map(|(path, line)| format!("{}:{line}", short(path, &app.cfg.cwd)));
            let (icon, text, place) = match &b.kind {
                BpKind::Line(..) => (if b.log.is_empty() { "●" } else { "◇" }, place.unwrap_or_default(), None),
                BpKind::Func(name) => ("ƒ", format!("{name}()"), place),
                BpKind::Addr(addr) => ("●", format!("at {addr}"), None),
                BpKind::Data(_, label) => ("◆", format!("write to {label}"), None),
                // LLDB's own words, except where the position says it all.
                BpKind::Lldb(desc) => match (desc.strip_prefix("name = '").and_then(|d| d.split('\'').next()), place) {
                    (Some(name), place) => ("ƒ", format!("{name}()"), place),
                    (None, Some(place)) if desc.starts_with("file = ") => ("●", place, None),
                    (None, place) => ("●", desc.clone(), place),
                },
            };
            let mut spans = vec![
                Span::styled(format!(" {icon} "), if b.on { fg(theme::red()) } else { dim() }),
                Span::styled(text, if b.on { fg(theme::fg()) } else { dim() }),
            ];
            if let Some(place) = place {
                spans.push(Span::styled(format!("  {place}"), dim()));
            }
            if !b.cond.is_empty() {
                spans.push(Span::styled(format!("  if {}", b.cond), fg(theme::preproc())));
            }
            if b.from_hit > 0 {
                spans.push(Span::styled(format!("  from hit {}", b.from_hit), fg(theme::preproc())));
            }
            if !b.log.is_empty() {
                spans.push(Span::styled(format!("  prints {}", b.log), fg(theme::preproc())));
            }
            if b.once {
                spans.push(Span::styled("  once", fg(theme::warn())));
            }
            if b.hits > 0 {
                spans.push(Span::styled(format!("  hit {}x", b.hits), dim()));
            }
            if live && b.on && !b.verified {
                spans.push(Span::styled("  (not resolved yet)", dim()));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    items.extend(app.excs.iter().map(|e| {
        let (icon, style) = if e.on { (" ◉ ", fg(theme::keyword())) } else { (" ○ ", dim()) };
        ListItem::new(Line::from(vec![Span::styled(icon, style), Span::styled(format!("stop on {}", e.label), if e.on { fg(theme::fg()) } else { dim() })]))
    }));
    if items.is_empty() {
        return placeholder(f, area, "No breakpoints. Press b on a source line.");
    }
    list(f, items, &mut app.bp_list, area, focused);
}

fn console(f: &mut Frame, app: &mut App, area: Rect) {
    let [log, input] = Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(area);
    let (w, h) = (log.width.max(1) as usize, log.height as usize);
    // Walk back from the newest visible line, hard-wrapping, until the pane is full.
    // shortcut: wraps by character count, so double-width characters overflow the right edge.
    let end = app.console.len().saturating_sub(app.con_scroll);
    let mut rows: Vec<Line> = Vec::new();
    'fill: for (cat, text) in app.console[..end].iter().rev() {
        let style = match cat {
            Cat::Out => fg(theme::green()),
            Cat::Err => fg(theme::red()),
            Cat::Dbg => fg(theme::fg()),
            Cat::Cmd => bold(theme::accent()),
        };
        let chars: Vec<char> = text.chars().collect();
        let mut pieces: Vec<String> = chars.chunks(w).map(|c| c.iter().collect()).collect();
        if pieces.is_empty() {
            pieces.push(String::new());
        }
        for piece in pieces.into_iter().rev() {
            if rows.len() == h {
                break 'fill;
            }
            rows.push(Line::styled(piece, style));
        }
    }
    rows.reverse();
    f.render_widget(Paragraph::new(rows), log);
    match &app.prompt {
        Some(p) if matches!(p.ask, Ask::Console) => {
            // Keep the cursor in view when the command is longer than the pane.
            let skip = (p.cur + 8).saturating_sub(w);
            let text: String = p.buf.chars().skip(skip).collect();
            f.render_widget(Paragraph::new(Line::from(vec![Span::styled("(lldb) ", bold(theme::accent())), Span::raw(text)])), input);
            f.set_cursor_position((input.x + 7 + p.cur.saturating_sub(skip) as u16, input.y));
        }
        _ => f.render_widget(Paragraph::new(Span::styled("(lldb)  press : to type a command", dim())), input),
    }
}

fn memory(f: &mut Frame, app: &mut App, area: Rect) {
    app.mem_rows = area.height.saturating_sub(1) as usize;
    if app.mem_expr.is_empty() {
        return placeholder(f, area, "Press Enter to pick an address or expression, or m on a variable.");
    }
    let note = if app.mem.is_empty() { "  no data (is the program stopped?)".to_string() } else { format!("  at 0x{:x}", app.mem_base) };
    let mut rows = vec![Line::from(vec![Span::styled(format!(" {}", app.mem_expr), bold(theme::accent())), Span::styled(note, dim())])];
    for (i, chunk) in app.mem.chunks(16).enumerate() {
        let mut spans = vec![Span::styled(format!(" {:012x}  ", app.mem_base + i as u64 * 16), dim())];
        for (n, byte) in chunk.iter().enumerate() {
            let gap = if n == 7 { "  " } else { " " };
            spans.push(Span::styled(format!("{byte:02x}{gap}"), if *byte == 0 { dim() } else { fg(theme::fg()) }));
        }
        spans.push(Span::raw("   ".repeat(16 - chunk.len())));
        let ascii: String = chunk.iter().map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { '.' }).collect();
        spans.push(Span::styled(format!(" {ascii}"), fg(theme::green())));
        rows.push(Line::from(spans));
    }
    f.render_widget(Paragraph::new(rows), area);
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let (w, h) = (width.min(area.width), height.min(area.height));
    Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h)
}

fn popup(f: &mut Frame, app: &App, area: Rect) {
    let Some(p) = &app.prompt else { return };
    let title = match &p.ask {
        Ask::Bp(kind, edit) => {
            let place = if let BpKind::Line(path, line) = kind { format!(" at {}:{line}", file_name(path)) } else { String::new() };
            match edit {
                BpEdit::Cond => format!("Break{place} only if (empty: always)"),
                BpEdit::Hit => format!("Break{place} from this hit on, 5 = skip 4 (empty: always)"),
                BpEdit::Log => format!("Print{place} instead of stopping: x is {{x}} (empty: stop)"),
            }
        }
        Ask::Watch => "Watch expression".to_string(),
        Ask::Set { name, .. } => format!("New value for {name}"),
        Ask::Open => "Open: path, path:line or line".to_string(),
        Ask::Search => "Search in file (empty: repeat last)".to_string(),
        Ask::Func => "Break on function".to_string(),
        Ask::Mem => "Show memory at: address or expression".to_string(),
        Ask::Input => "Line to send to the program's input".to_string(),
        Ask::Console => return,
    };
    let rect = centered(area, 76, 3);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(fg(theme::accent()))
        .title(format!(" {title} "))
        .style(Style::new().bg(theme::bg_dark()));
    let inner = block.inner(rect);
    f.render_widget(Clear, rect);
    f.render_widget(block, rect);
    let skip = (p.cur + 2).saturating_sub(inner.width as usize);
    f.render_widget(Paragraph::new(format!(" {}", p.buf.chars().skip(skip).collect::<String>())), inner);
    f.set_cursor_position((inner.x + 1 + p.cur.saturating_sub(skip) as u16, inner.y));
}

const HELP: &[(&str, &str)] = &[
    ("", "Run"),
    ("c  F5", "run / continue (restarts when exited)"),
    ("n  F10", "step over"),
    ("s  F11", "step into"),
    ("o  F12", "step out"),
    ("p  Ctrl-C", "pause"),
    ("u", "run to the cursor line"),
    ("J", "jump: move execution to the cursor line"),
    ("R", "restart the program"),
    ("", "Breakpoints"),
    ("b  F9", "toggle on cursor line (or click gutter)"),
    ("B", "conditional breakpoint on cursor line"),
    ("H", "break on cursor line from the Nth hit on"),
    ("L", "print on cursor line, without stopping"),
    ("F", "break on a function"),
    ("Space d B H L", "in the list: on/off, delete, edit"),
    ("W", "on a variable: break when it is written"),
    ("", "Data"),
    ("Enter h l", "open / close a variable"),
    ("w", "add a watch expression (d removes it)"),
    ("=", "change a variable's value"),
    ("m", "show a variable's memory"),
    ("x", "hex display on/off"),
    ("", "View"),
    ("1-8  Tab", "go to tab / next pane"),
    ("j k g G", "move, top, bottom (PgUp, PgDn, wheel)"),
    ("e", "open a file or go to a line"),
    ("/", "search in the file"),
    (".", "back to the line being executed"),
    ("D", "disassembly on/off"),
    ("z", "zoom the focused pane"),
    (":", "lldb commands (Tab completes, Esc leaves)"),
    ("I", "type a line into the program's input"),
    ("q", "quit"),
];

fn help(f: &mut Frame, area: Rect) {
    // Two columns when they fit, one otherwise.
    let columns = if area.width >= 112 { 2 } else { 1 };
    let per_column = HELP.len().div_ceil(columns);
    let rect = centered(area, 56 * columns as u16, per_column as u16 + 2);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(fg(theme::accent()))
        .title(" Keys (any key closes) ")
        .style(Style::new().bg(theme::bg_dark()));
    let inner = block.inner(rect);
    f.render_widget(Clear, rect);
    f.render_widget(block, rect);
    for (n, chunk) in HELP.chunks(per_column).enumerate() {
        let lines: Vec<Line> = chunk
            .iter()
            .map(|(key, what)| match *key {
                "" => Line::styled(format!(" {what}"), bold(theme::accent())),
                _ => Line::from(vec![Span::styled(format!("   {key:<13}"), fg(theme::warn())), Span::raw(*what)]),
            })
            .collect();
        let x = inner.x + n as u16 * 56;
        if x < inner.right() {
            f.render_widget(Paragraph::new(lines), Rect { x, width: (inner.right() - x).min(56), ..inner });
        }
    }
}

#[cfg(test)]
mod tests {
    use ratatui::backend::TestBackend;
    use ratatui::widgets::ListState;
    use ratatui::Terminal;

    use super::*;
    use crate::app::{Bp, Config, Exc, Prompt, Var};

    fn app() -> App {
        let cfg = Config { program: "/work/bin/demo".into(), cwd: "/work".into(), ..Config::default() };
        App::new(cfg, "/no/such/adapter".into(), std::sync::mpsc::channel().0, Vec::new())
    }

    fn render(app: &mut App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| draw(f, app)).unwrap();
        let buf = terminal.backend().buffer();
        buf.content.chunks(buf.area.width.max(1) as usize).map(|row| row.iter().map(|c| c.symbol()).collect::<String>().trim_end().to_string() + "\n").collect()
    }

    #[test]
    fn nothing_above_the_tabs_has_their_colour() {
        for state in [State::Starting, State::Ready, State::Running, State::Stopped, State::Exited] {
            let mut a = app();
            a.state = state;
            let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
            terminal.draw(|f| draw(f, &mut a)).unwrap();
            let row = &terminal.backend().buffer().content[..80];
            assert!(row.iter().all(|c| c.bg == theme::bg_dark()));
        }
    }

    /// Something in every pane.
    fn filled() -> App {
        let mut a = app();
        a.state = State::Stopped;
        a.status = "breakpoint".into();
        a.print(Cat::Out, &format!("{}\nshort\n", "long output ".repeat(40)));
        a.print(Cat::Err, "an error\n");
        a.print(Cat::Cmd, "(lldb) bt\n");
        a.threads = vec![(1, "1: tid=100".into()), (2, "2: tid=200 \"worker\"".into())];
        a.thread = 2;
        a.frames = vec![
            crate::app::Frame {
                id: 1,
                name: "ns::Container<std::basic_string<char>>::insert_or_assign".into(),
                path: Some("/work/src/a.c".into()),
                sref: 0,
                line: 3,
            },
            crate::app::Frame { id: 2, name: "start".into(), path: None, sref: 0, line: 0 },
        ];
        a.vars.rows = vec![
            Var { name: "Local".into(), vref: 1, open: true, ..Var::default() },
            Var { name: "count".into(), value: "42".into(), ty: "int".into(), depth: 1, changed: true, ..Var::default() },
            Var { name: "name".into(), value: "\"ada\"".into(), ty: "const char *".into(), depth: 1, vref: 2, ..Var::default() },
            Var { name: "broken".into(), value: "<unavailable>".into(), depth: 1, bad: true, ..Var::default() },
        ];
        a.watch.rows = vec![Var { name: "count * 2".into(), value: "84".into(), ..Var::default() }];
        a.mem_expr = "&count".into();
        a.mem_base = 0x1000;
        a.mem = (0u8..40).collect();
        a.bps = vec![Bp::new(BpKind::Line("/work/src/a.c".into(), 3))];
        a.excs = vec![Exc { filter: "cpp_throw".into(), label: "C++: on throw".into(), on: true }];
        a
    }

    #[test]
    fn hex_shows_integers_only() {
        assert_eq!(hex("10"), "0xa");
        assert_eq!(hex("0"), "0x0");
        assert_eq!(hex("-1"), "-0x1");
        assert_eq!(hex("18446744073709551615"), "0xffffffffffffffff");
        for other in ["1.5", "{x:1, y:2}", "\"10\"", "0x10", "", "true"] {
            assert_eq!(hex(other), other);
        }
    }

    #[test]
    fn shortens_paths_under_the_working_directory() {
        assert_eq!(short("/work/src/a.c", "/work"), "src/a.c");
        assert_eq!(short("/elsewhere/a.c", "/work"), "/elsewhere/a.c");
        assert_eq!(file_name("/work/src/a.c"), "a.c");
        assert_eq!(file_name("a.c"), "a.c");
    }

    #[test]
    fn draws_at_any_size() {
        // Terminals get resized to anything, panes get zoomed, prompts and help open on top: none of it may panic.
        for (width, height) in [(1, 1), (2, 2), (3, 9), (9, 3), (12, 5), (20, 8), (40, 12), (80, 24), (150, 46), (300, 90)] {
            for tab in Tab::ALL {
                for variant in 0..6 {
                    let mut a = filled();
                    a.tabs[tab.pane()] = tab;
                    a.focus = tab.pane();
                    a.zoom = variant == 1;
                    a.help = variant == 2;
                    if variant == 3 {
                        a.prompt = Some(Prompt { ask: Ask::Console, buf: "x".repeat(400), cur: 400 });
                    }
                    if variant == 4 {
                        a.prompt = Some(Prompt { ask: Ask::Watch, buf: "y".repeat(400), cur: 200 });
                    }
                    if variant == 5 {
                        (a.state, a.msg) = (State::Running, "a note that is rather long ".repeat(20));
                    }
                    render(&mut a, width, height);
                    // Empty panes draw their placeholders instead.
                    render(&mut app(), width, height);
                }
            }
        }
    }

    #[test]
    fn shows_every_state_in_the_status_and_hint_bars() {
        let mut a = app();
        for (state, badge, hint) in [
            (State::Starting, "STARTING", "p pause"),
            (State::Ready, "READY", "c run"),
            (State::Running, "RUNNING", "I send input to program"),
            (State::Stopped, "STOPPED", "u run to cursor"),
            (State::Exited, "EXITED", "R restart"),
        ] {
            (a.state, a.status) = (state, "why".into());
            let screen = render(&mut a, 120, 20);
            let (top, bottom) = (screen.lines().next().unwrap(), screen.lines().last().unwrap());
            assert!(top.starts_with(&format!(" lldbf  demo  {badge}  why")) && top.ends_with("? help"), "{top}");
            assert!(bottom.contains(hint), "{bottom}");
        }
        // A note replaces the hints; display switches are flagged at the top right.
        (a.msg, a.hex, a.disasm, a.zoom) = ("something happened".into(), true, true, true);
        let screen = render(&mut a, 120, 20);
        assert!(screen.lines().next().unwrap().ends_with("ASM HEX ZOOM  ? help"));
        assert_eq!(screen.lines().last().unwrap(), " something happened");
        // An attached process is named by its pid.
        a.cfg.pid = Some(4242);
        assert!(render(&mut a, 120, 20).starts_with(" lldbf  pid 4242 "));
    }

    #[test]
    fn hints_are_for_the_keys_that_act_right_now() {
        let mut a = app();
        a.state = State::Stopped;
        let hints = |a: &mut App| render(a, 140, 12).lines().last().unwrap().to_string();
        assert!(hints(&mut a).starts_with(" c continue  n next  s step in  o step out"));
        // In the command line `o` is a letter, not "step out": the hints must not suggest otherwise.
        a.prompt = Some(Prompt { ask: Ask::Console, buf: String::new(), cur: 0 });
        assert_eq!(hints(&mut a), " Enter run  Tab complete  ↑↓ history  Esc back to keys  F5 continue  F10 next  F11 step in  F12 step out");
        a.prompt = Some(Prompt { ask: Ask::Watch, buf: String::new(), cur: 0 });
        assert_eq!(hints(&mut a), " Enter accept  Esc cancel");
    }

    #[test]
    fn hints_never_end_in_half_a_word() {
        let mut a = app();
        a.state = State::Stopped;
        for width in 10..110 {
            let screen = render(&mut a, width, 12);
            let hints = screen.lines().last().unwrap();
            let whole = [" c continue ", " n next ", " s step in ", " o step out ", " u run to cursor ", " b breakpoint ", " w watch ", " : lldb command "];
            // As many whole hints as fit, and nothing after them.
            let fitting = (0..=whole.len()).rev().find(|&n| whole[..n].concat().len() <= width as usize).unwrap();
            assert_eq!(hints.trim_end(), whole[..fitting].concat().trim_end(), "at width {width}");
        }
    }

    #[test]
    fn lists_breakpoints_of_every_kind() {
        let mut a = app();
        a.state = State::Stopped;
        let lldb = |desc: &str, loc: Option<(&str, usize)>| Bp {
            loc: loc.map(|(p, l)| (p.to_string(), l)),
            id: 9,
            verified: true,
            ..Bp::new(BpKind::Lldb(desc.into()))
        };
        a.bps = vec![
            Bp { cond: "i > 3".into(), hits: 2, verified: true, ..Bp::new(BpKind::Line("/work/src/a.c".into(), 12)) },
            Bp { on: false, verified: true, ..Bp::new(BpKind::Line("/other/b.c".into(), 7)) },
            Bp { log: "x={x}".into(), from_hit: 5, verified: true, ..Bp::new(BpKind::Line("/other/b.c".into(), 8)) },
            Bp { loc: Some(("/work/src/a.c".into(), 30)), verified: true, ..Bp::new(BpKind::Func("parse".into())) },
            Bp::new(BpKind::Func("later".into())),
            Bp { verified: true, ..Bp::new(BpKind::Addr("0x1000".into())) },
            Bp { verified: true, ..Bp::new(BpKind::Data("id".into(), "total".into())) },
            lldb("name = 'helper'", Some(("/work/src/a.c", 9))),
            lldb("file = 'a.c', line = 5, exact_match = 0", Some(("/work/src/a.c", 5))),
            Bp { once: true, ..lldb("regex = '^handle_'", None) },
        ];
        a.excs =
            vec![Exc { filter: "a".into(), label: "C++: on throw".into(), on: true }, Exc { filter: "b".into(), label: "C++: on catch".into(), on: false }];
        (a.tabs[2], a.focus, a.zoom) = (Tab::Breaks, 2, true);
        let screen = render(&mut a, 100, 17);
        let rows: Vec<&str> = screen.lines().skip(2).take(12).map(|l| l.trim_matches(['│', ' '])).collect();
        assert_eq!(
            rows,
            [
                "● src/a.c:12  if i > 3  hit 2x",
                "● /other/b.c:7",
                "◇ /other/b.c:8  from hit 5  prints x={x}",
                "ƒ parse()  src/a.c:30",
                "ƒ later()  (not resolved yet)",
                "● at 0x1000",
                "◆ write to total",
                "ƒ helper()  src/a.c:9",
                "● src/a.c:5",
                "● regex = '^handle_'  once",
                "◉ stop on C++: on throw",
                "○ stop on C++: on catch",
            ],
            "{screen}"
        );
    }

    #[test]
    fn marks_breakpoints_and_the_current_line_in_the_gutter() {
        let mut a = filled();
        let text: String = (1..=6).map(|n| format!("int line{n};\n")).collect();
        a.files.insert("/work/src/a.c".into(), crate::highlight::highlight(&text, "/work/src/a.c"));
        a.src = "/work/src/a.c".into();
        a.bps.push(Bp { cond: "x".into(), ..Bp::new(BpKind::Line("/work/src/a.c".into(), 5)) });
        a.bps.push(Bp { on: false, ..Bp::new(BpKind::Line("/work/src/a.c".into(), 6)) });
        a.zoom = true;
        let screen = render(&mut a, 60, 12);
        let rows: Vec<&str> = screen.lines().skip(2).take(6).map(|l| l.trim_matches(['│', ' '])).collect();
        assert_eq!(rows, ["1   int line1;", "2   int line2;", "●   3 ▶ int line3;", "4   int line4;", "◆   5   int line5;", "○   6   int line6;"], "{screen}");
        // The pane title names the file relative to the working directory, and the cursor line.
        assert!(screen.lines().nth(1).unwrap().contains(" 1 Source ─ src/a.c:1 "), "{screen}");
        // While the program runs there is no current line.
        a.state = State::Running;
        assert!(!render(&mut a, 60, 12).contains('▶'));
    }

    #[test]
    fn says_what_the_empty_source_pane_is_waiting_for() {
        let mut a = app();
        (a.state, a.locating) = (State::Ready, true);
        assert!(render(&mut a, 120, 20).contains("Looking for main..."));
        // Only once LLDB has answered is "no debug info" a fact.
        a.locating = false;
        assert!(render(&mut a, 120, 20).contains("No debug info for main."));
        a.state = State::Starting;
        assert!(render(&mut a, 120, 20).contains("Loading program..."));
        a.src = "/work/gone.c".into();
        assert!(render(&mut a, 120, 20).contains("No source text for /work/gone.c"));
    }

    #[test]
    fn narrow_panes_shorten_their_tab_labels() {
        let mut a = app();
        let screen = render(&mut a, 80, 24);
        assert!(screen.contains("─ 4 Stack ─ 5 ─ 6 ─"), "{screen}");
        a.tabs[2] = Tab::Breaks;
        assert!(render(&mut a, 80, 24).contains("─ 4 ─ 5 ─ 6 Breakpoints ─"));
        // With room, all are spelled out, and each is a click target.
        let screen = render(&mut a, 160, 24);
        assert!(screen.contains(" 4 Stack ─ 5 Threads ─ 6 Breakpoints "), "{screen}");
        assert_eq!(a.tab_hits.len(), 8);
    }

    #[test]
    fn shows_variables_watches_memory_and_console() {
        let mut a = filled();
        a.zoom = true;
        let pane = |a: &mut App, tab: Tab| {
            (a.tabs[tab.pane()], a.focus) = (tab, tab.pane());
            render(a, 90, 12)
        };
        let vars = pane(&mut a, Tab::Vars);
        for row in ["▾ Local", "    count = 42  int", "  ▸ name = \"ada\"  const char *", "    broken = <unavailable>"] {
            assert!(vars.contains(row), "{row:?} missing:\n{vars}");
        }
        a.hex = true;
        assert!(pane(&mut a, Tab::Vars).contains("count = 0x2a  int"));
        assert!(pane(&mut a, Tab::Watch).contains("count * 2 = 0x54"));
        let memory = pane(&mut a, Tab::Memory);
        assert!(memory.contains(" &count  at 0x1000"), "{memory}");
        assert!(memory.contains(" 000000001000  00 01 02 03 04 05 06 07  08 09 0a 0b 0c 0d 0e 0f  ................"), "{memory}");
        // The last, short row keeps its text column aligned.
        let short_row = format!(" 000000001020  20 21 22 23 24 25 26 27  {} {}", " ".repeat(24), " !\"#$%&'");
        assert!(memory.contains(&short_row), "{memory}");
        let stack = pane(&mut a, Tab::Stack);
        assert!(stack.contains(" ▶ ns::Container<std::basic_string<char>>::insert_or_assign  a.c:3") && stack.contains("start  no source"), "{stack}");
        // Where a long function name does not fit, it is cut so that the location stays readable.
        let stack = render(&mut a, 50, 12);
        assert!(stack.contains("…  a.c:3") && !stack.contains("insert_or_assign"), "{stack}");
        assert!(pane(&mut a, Tab::Threads).contains(" ▶ 2: tid=200 \"worker\""));
        // The console wraps long lines rather than cutting them, and shows the newest text.
        let console = pane(&mut a, Tab::Console);
        assert!(console.contains("an error") && console.contains("(lldb) bt") && console.contains("(lldb)  press : to type a command"), "{console}");
        assert!(console.matches("long output").count() > 7, "{console}");
        // Scrolled back, older text shows instead.
        a.con_scroll = 3;
        let console = pane(&mut a, Tab::Console);
        assert!(!console.contains("an error") && console.contains("long output"), "{console}");
    }

    #[test]
    fn list_selection_is_always_shown() {
        // A list drawn for the first time selects its first row.
        let mut state = ListState::default();
        let mut terminal = Terminal::new(TestBackend::new(20, 4)).unwrap();
        terminal.draw(|f| list(f, vec![ListItem::new("a"), ListItem::new("b")], &mut state, f.area(), true)).unwrap();
        assert_eq!(state.selected(), Some(0));
    }
}
