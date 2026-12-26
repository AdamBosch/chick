//! What people get to read. Scripts should use `--json`.

use chick_ipc::{Event, Hello, Output, Rect, Window, Workspace};

pub fn version(server: &Hello) -> String {
    let version = clean(&server.version);
    format!("chick-wm {version} (protocol {})\n", server.protocol)
}

pub fn outputs(outputs: &[Output]) -> String {
    let row = |output: &Output| {
        let mode = output.mode.map_or("off".to_owned(), |mode| {
            let refresh = f64::from(mode.refresh) / 1000.0;
            format!("{}x{}@{refresh:.2}", mode.width, mode.height)
        });
        [
            clean(&output.name),
            mode,
            rect(output.rect),
            output.scale.to_string(),
            number(output.workspace),
            flags(&[("focused", output.focused)]),
            clean(&output.description),
        ]
    };
    table(
        [
            "NAME",
            "MODE",
            "AREA",
            "SCALE",
            "WORKSPACE",
            "STATE",
            "DESCRIPTION",
        ],
        outputs.iter().map(row),
    )
}

pub fn workspaces(workspaces: &[Workspace]) -> String {
    let row = |workspace: &Workspace| {
        [
            workspace.number.to_string(),
            workspace.output.as_deref().map_or("-".to_owned(), clean),
            clean(&workspace.layout),
            workspace.windows.to_string(),
            flags(&[
                ("focused", workspace.focused),
                ("active", workspace.active && !workspace.focused),
                ("urgent", workspace.urgent),
            ]),
        ]
    };
    table(
        ["NUMBER", "OUTPUT", "LAYOUT", "WINDOWS", "STATE"],
        workspaces.iter().map(row),
    )
}

pub fn windows(windows: &[Window]) -> String {
    let row = |window: &Window| {
        [
            window.id.to_string(),
            number(window.workspace),
            clean(&window.app_id),
            window.pid.map_or("-".to_owned(), |pid| pid.to_string()),
            rect(window.rect),
            flags(&[
                ("focused", window.focused),
                ("hidden", window.workspace.is_none()),
                ("floating", window.floating),
                ("fullscreen", window.fullscreen),
                ("maximized", window.maximized),
                ("urgent", window.urgent),
                ("x11", window.xwayland),
            ]),
            clean(&window.title),
        ]
    };
    table(
        ["ID", "WORKSPACE", "APP_ID", "PID", "AREA", "STATE", "TITLE"],
        windows.iter().map(row),
    )
}

/// One line, so that it stays readable while more come.
pub fn event(event: &Event) -> String {
    let kind = event.kind();
    match event {
        Event::Mode(name) => format!("{kind}: {}\n", clean(name)),
        Event::KeyboardLayout(layout) => {
            format!(
                "{kind}: {} ({})\n",
                clean(&layout.code),
                clean(&layout.name)
            )
        }
        Event::Workspaces(all) => {
            // The empty ones say nothing.
            let used = all.iter().filter(|each| each.active || each.windows > 0);
            let used = used.map(|each| {
                let mark = match (each.focused, each.active) {
                    (true, _) => "*",
                    (_, true) => "+",
                    _ => "",
                };
                let Workspace {
                    number, windows, ..
                } = each;
                format!("{number}{mark} {} {windows}", clean(&each.layout))
            });
            format!("{kind}: {}\n", used.collect::<Vec<_>>().join(", "))
        }
        Event::ConfigReload { error: None } => format!("{kind}: ok\n"),
        Event::ConfigReload { error: Some(error) } => format!("{kind}: {}\n", clean(error)),
    }
}

/// Windows choose their titles, which could otherwise control the terminal or
/// look like more lines.
fn clean(text: &str) -> String {
    let clean = |char: char| if char.is_control() { ' ' } else { char };
    text.chars().map(clean).collect()
}

fn number(number: Option<u32>) -> String {
    number.map_or("-".to_owned(), |number| number.to_string())
}

fn rect(rect: Rect) -> String {
    format!("{}x{}{:+}{:+}", rect.width, rect.height, rect.x, rect.y)
}

fn flags(flags: &[(&str, bool)]) -> String {
    let set = flags.iter().filter(|(_, set)| *set);
    let names: Vec<&str> = set.map(|(name, _)| *name).collect();
    match names.is_empty() {
        true => "-".to_owned(),
        false => names.join(","),
    }
}

/// Lines up all columns but the last one, which can be long.
fn table<const N: usize>(head: [&str; N], rows: impl Iterator<Item = [String; N]>) -> String {
    let mut all = vec![head.map(str::to_owned)];
    all.extend(rows);
    let width = |column: usize| {
        let cells = all.iter().map(|row| row[column].chars().count());
        cells.max().unwrap_or(0)
    };
    let widths: [usize; N] = std::array::from_fn(width);
    let line = |row: &[String; N]| {
        let cells = row.iter().zip(widths);
        let line: String = cells
            .map(|(cell, width)| format!("{cell:width$}  "))
            .collect();
        format!("{}\n", line.trim_end())
    };
    all.iter().map(line).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chick_ipc::{KeyboardLayout, Mode};

    const RECT: Rect = Rect {
        x: -5,
        y: 10,
        width: 800,
        height: 600,
    };

    fn workspace(number: u32, windows: u32, active: bool, focused: bool) -> Workspace {
        Workspace {
            number,
            output: active.then(|| "eDP-1".into()),
            layout: "tile".into(),
            windows,
            active,
            focused,
            urgent: false,
        }
    }

    #[test]
    fn outputs_line_up() {
        let output = Output {
            name: "eDP-1".into(),
            description: "Some Maker".into(),
            mode: Some(Mode {
                width: 1920,
                height: 1080,
                refresh: 59_951,
            }),
            rect: RECT,
            scale: 1.5,
            workspace: Some(2),
            focused: true,
        };
        let off = Output {
            name: "HDMI-A-1".into(),
            mode: None,
            workspace: None,
            focused: false,
            ..output.clone()
        };
        assert_eq!(
            outputs(&[output, off]),
            "\
NAME      MODE             AREA          SCALE  WORKSPACE  STATE    DESCRIPTION
eDP-1     1920x1080@59.95  800x600-5+10  1.5    2          focused  Some Maker
HDMI-A-1  off              800x600-5+10  1.5    -          -        Some Maker
"
        );
    }

    #[test]
    fn titles_cannot_break_the_table() {
        let window = Window {
            id: 7,
            app_id: "kitty".into(),
            title: "a\n\u{1b}[2Jb".into(),
            pid: None,
            workspace: None,
            rect: RECT,
            focused: false,
            floating: true,
            fullscreen: false,
            maximized: false,
            urgent: false,
            xwayland: true,
        };
        let text = windows(&[window]);
        assert_eq!(text.lines().count(), 2);
        assert!(text.ends_with("hidden,floating,x11  a  [2Jb\n"), "{text}");
    }

    #[test]
    fn workspaces_say_which_is_shown() {
        let all = [workspace(1, 0, true, true), workspace(2, 3, false, false)];
        assert_eq!(
            workspaces(&all),
            "\
NUMBER  OUTPUT  LAYOUT  WINDOWS  STATE
1       eDP-1   tile    0        focused
2       -       tile    3        -
"
        );
    }

    #[test]
    fn each_event_is_one_line() {
        let all = vec![
            workspace(1, 0, true, true),
            workspace(2, 3, false, false),
            workspace(3, 0, false, false),
            workspace(4, 1, true, false),
        ];
        assert_eq!(
            event(&Event::Workspaces(all)),
            "workspaces: 1* tile 0, 2 tile 3, 4+ tile 1\n"
        );
        assert_eq!(event(&Event::Mode("resize".into())), "mode: resize\n");
        let layout = KeyboardLayout {
            code: "us".into(),
            name: "English (US)".into(),
        };
        assert_eq!(
            event(&Event::KeyboardLayout(layout)),
            "keyboard_layout: us (English (US))\n"
        );
        let failed = Event::ConfigReload {
            error: Some("line 1\nline 2".into()),
        };
        assert_eq!(event(&failed), "config_reload: line 1 line 2\n");
        assert_eq!(
            event(&Event::ConfigReload { error: None }),
            "config_reload: ok\n"
        );
    }
}
