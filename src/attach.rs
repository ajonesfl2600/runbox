use std::path::Path;

use crate::registry::{Entry, State};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    Id(String),
    Quit,
    Bad(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Run,
    Decline,
    Unknown,
}

pub fn waiting(entries: &[Entry]) -> Vec<&Entry> {
    let mut items: Vec<&Entry> = entries
        .iter()
        .filter(|entry| entry.state == State::Waiting)
        .collect();
    items.sort_by(|a, b| a.opened_at.cmp(&b.opened_at).then_with(|| a.id.cmp(&b.id)));
    items
}

fn age_text(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

fn first_command_line(command: &str) -> String {
    command.split('\n').next().map_or(String::new(), |line| {
        line.trim_end_matches('\r').to_string()
    })
}

fn display_command(command: &str) -> String {
    let line = first_command_line(command);
    if line.chars().count() > 60 {
        line.chars().take(60).collect::<String>() + "..."
    } else {
        line
    }
}

pub fn menu_text(entries: &[Entry], now: u64) -> String {
    let items = waiting(entries);
    if items.is_empty() {
        return "No requests are waiting.\n".to_string();
    }

    let width = items
        .iter()
        .map(|entry| entry.id.chars().count())
        .max()
        .unwrap_or(0);

    let mut text = String::new();
    for (index, entry) in items.iter().enumerate() {
        let number = index + 1;
        let age_secs = now.saturating_sub(entry.opened_at);
        let age = age_text(age_secs);
        let command = display_command(&entry.command);
        text.push_str(&format!(
            "{number}  {:width$}   waiting {age}   {command}\n",
            entry.id,
            width = width
        ));
    }
    text.push_str("Pick a number or id, or q to quit: ");
    text
}

pub fn parse_pick(input: &str, entries: &[Entry]) -> Pick {
    let text = input.trim();
    if text.is_empty() || text == "q" || text == "Q" {
        return Pick::Quit;
    }

    let items = waiting(entries);

    if let Ok(number) = text.parse::<i64>() {
        if (1..=items.len() as i64).contains(&number) {
            return Pick::Id(items[number as usize - 1].id.clone());
        }
        return Pick::Bad(format!("no request number {number}"));
    }

    if let Some(entry) = items.iter().find(|entry| entry.id == text) {
        return Pick::Id(entry.id.clone());
    }

    Pick::Bad(format!("no waiting request named {text}"))
}

pub fn confirm_text(command: &str) -> String {
    format!("Run this?\n\n{command}\n\nEnter runs it, n declines: ")
}

pub fn parse_answer(input: &str) -> Answer {
    let text = input.trim();
    if text.is_empty() {
        return Answer::Run;
    }
    if text.eq_ignore_ascii_case("y") || text.eq_ignore_ascii_case("yes") {
        return Answer::Run;
    }
    if text.eq_ignore_ascii_case("n") || text.eq_ignore_ascii_case("no") {
        return Answer::Decline;
    }
    if text.starts_with('\u{1b}') {
        return Answer::Decline;
    }
    Answer::Unknown
}

/// The variable that carries the command into `script`, so no quoting can change it.
pub const COMMAND_VAR: &str = "RUNBOX_ATTACH_CMD";

/// The util-linux `script` command that runs the command in a real terminal and
/// records it. It runs exactly what a runbox window runs, `<shell> -lc <command>`
/// (a login shell, runner::shell_argv), with the command read from COMMAND_VAR,
/// which the caller sets. `-e` makes script exit with the command's own code.
pub fn script_argv(shell: &str, log: &Path) -> Vec<String> {
    let quoted_shell = format!("'{}'", shell.replace('\'', "'\\''"));
    vec![
        "script".to_string(),
        "-q".to_string(),
        "-e".to_string(),
        "-E".to_string(),
        "never".to_string(),
        "-c".to_string(),
        format!("exec {quoted_shell} -lc \"${COMMAND_VAR}\""),
        log.to_string_lossy().into_owned(),
    ]
}

fn normalized_log(raw: &[u8]) -> String {
    let lossy = String::from_utf8_lossy(raw);
    lossy.replace("\r\n", "\n")
}

pub fn clean_log(raw: &[u8]) -> String {
    let text = normalized_log(raw);
    // The log ends with a newline, so set it aside first: otherwise the last
    // "line" is an empty string and the trailer is never seen.
    let had_newline = text.ends_with('\n');
    let body = text.strip_suffix('\n').unwrap_or(&text);
    let lines: Vec<&str> = body.split('\n').collect();

    let mut start = 0usize;
    if lines
        .first()
        .is_some_and(|line| line.starts_with("Script started on "))
    {
        start = 1;
    }

    let mut end = lines.len();
    let mut trailer = false;
    if end > start
        && lines
            .last()
            .is_some_and(|line| line.starts_with("Script done on "))
    {
        trailer = true;
        end -= 1;
        if end > start && lines[end - 1].is_empty() {
            end -= 1;
        }
    }

    if end <= start {
        return String::new();
    }
    let mut out = lines[start..end].join("\n");
    if had_newline || trailer {
        out.push('\n');
    }
    out
}

pub fn logged_exit_code(raw: &[u8]) -> Option<i32> {
    const MARKER: &str = "[COMMAND_EXIT_CODE=\"";

    let text = normalized_log(raw);
    let line = text
        .split('\n')
        .rev()
        .find(|line| !line.trim().is_empty())?;

    let rest = line.find(MARKER)?;
    let inner = &line[rest + MARKER.len()..];
    let close = inner.find("\"]")?;
    inner[..close].parse::<i32>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{Entry, State};

    fn entry(id: &str, state: State, opened_at: u64, command: &str) -> Entry {
        Entry {
            id: id.to_string(),
            command: command.to_string(),
            state,
            opened_at,
        }
    }

    #[test]
    fn waiting_drops_finished_and_sorts_oldest_first() {
        let entries = vec![
            entry("b", State::Waiting, 100, "b"),
            entry("a", State::Done, 0, "a"),
            entry("c", State::Running, 50, "c"),
            entry("a", State::Waiting, 100, "a"),
            entry("d", State::Waiting, 0, "d"),
        ];

        let got = waiting(&entries)
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(got, vec!["d", "a", "b"]);
    }

    #[test]
    fn menu_text_formats_ages_first_line_and_prompt() {
        let now = 10_000u64;
        let long_cmd = "x".repeat(100);
        let entries = vec![
            entry("cc", State::Waiting, now - 7620, "hi"),
            entry("bb", State::Waiting, now - 185, "first\nsecond"),
            entry("a", State::Waiting, now - 45, &long_cmd),
        ];

        let got = menu_text(&entries, now);
        let want = format!(
            "1  cc   waiting 2h 07m   hi\n\
             2  bb   waiting 3m 05s   first\n\
             3  a    waiting 45s   {}...\n\
             Pick a number or id, or q to quit: ",
            "x".repeat(60)
        );
        assert_eq!(got, want);
    }

    #[test]
    fn menu_text_with_no_waiting_entries() {
        let entries = vec![entry("x", State::Running, 1, "x")];
        assert_eq!(menu_text(&entries, 10), "No requests are waiting.\n");
    }

    #[test]
    fn parse_pick_handles_numbers_ids_and_quit() {
        let entries = vec![
            entry("one", State::Waiting, 0, "one"),
            entry("two", State::Waiting, 10, "two"),
            entry("three", State::Running, 5, "three"),
        ];

        assert_eq!(parse_pick("1", &entries), Pick::Id("one".to_string()));
        assert_eq!(parse_pick(" 2 ", &entries), Pick::Id("two".to_string()));
        assert_eq!(parse_pick("two", &entries), Pick::Id("two".to_string()));
        assert_eq!(parse_pick(" q ", &entries), Pick::Quit);
        assert_eq!(parse_pick("Q", &entries), Pick::Quit);
        assert_eq!(parse_pick("", &entries), Pick::Quit);

        assert_eq!(
            parse_pick("0", &entries),
            Pick::Bad("no request number 0".to_string())
        );
        assert_eq!(
            parse_pick("9", &entries),
            Pick::Bad("no request number 9".to_string())
        );
        assert_eq!(
            parse_pick("-1", &entries),
            Pick::Bad("no request number -1".to_string())
        );
        assert_eq!(
            parse_pick("abc", &entries),
            Pick::Bad("no waiting request named abc".to_string())
        );
        assert_eq!(
            parse_pick("three", &entries),
            Pick::Bad("no waiting request named three".to_string())
        );
    }

    #[test]
    fn parse_answer_handles_confirm_choices() {
        assert_eq!(parse_answer(""), Answer::Run);
        assert_eq!(parse_answer("y"), Answer::Run);
        assert_eq!(parse_answer(" YES "), Answer::Run);
        assert_eq!(parse_answer(" n "), Answer::Decline);
        assert_eq!(parse_answer("No"), Answer::Decline);
        assert_eq!(parse_answer("\u{1b}"), Answer::Decline);
        assert_eq!(parse_answer("\u{1b}[A"), Answer::Decline);
        assert_eq!(parse_answer("maybe"), Answer::Unknown);
    }

    #[test]
    fn script_argv_runs_a_login_shell_reading_the_command_from_the_env() {
        let log = Path::new("/tmp/runbox.log");
        let got = script_argv("/usr/bin/zsh", log);
        assert_eq!(
            got,
            vec![
                "script",
                "-q",
                "-e",
                "-E",
                "never",
                "-c",
                "exec '/usr/bin/zsh' -lc \"$RUNBOX_ATTACH_CMD\"",
                "/tmp/runbox.log",
            ]
        );
        // A quote in the shell path can't break out of the quoting.
        let odd = script_argv("/opt/it's/sh", log);
        assert_eq!(odd[6], "exec '/opt/it'\\''s/sh' -lc \"$RUNBOX_ATTACH_CMD\"");
    }

    #[test]
    fn clean_log_removes_script_header_and_trailer() {
        let raw = b"Script started on 2026-11-13 09:19:13-05:00 [COMMAND=\"echo hello; printf \\\"line2\\\\n\\\"; exit 3\" <not executed on terminal>]\nhello\r\nline2\r\n\nScript done on 2026-11-13 09:19:13-05:00 [COMMAND_EXIT_CODE=\"3\"]\n";
        assert_eq!(clean_log(raw), "hello\nline2\n");
    }

    #[test]
    fn clean_log_without_header_or_trailer_only_normalizes_crlf() {
        assert_eq!(clean_log(b"hello\r\nworld\r\n"), "hello\nworld\n");
        assert_eq!(clean_log(b""), "");
        assert_eq!(clean_log(b"lone\r"), "lone\r");
        assert_eq!(
            clean_log(b"\xff\xfe not utf-8\nok\r\n"),
            "\u{fffd}\u{fffd} not utf-8\nok\n"
        );
    }

    #[test]
    fn logged_exit_code_reads_trailer_code() {
        let raw = b"hello\nScript done on 2026-11-13 09:19:13-05:00 [COMMAND_EXIT_CODE=\"3\"]\n";
        assert_eq!(logged_exit_code(raw), Some(3));

        let raw = b"ok\nScript done on 2026-11-13 09:19:13-05:00 [COMMAND_EXIT_CODE=\"0\"]";
        assert_eq!(logged_exit_code(raw), Some(0));

        assert_eq!(logged_exit_code(b"hello\nworld\n"), None);
        assert_eq!(
            logged_exit_code(
                b"Script done on 2026-11-13 09:19:13-05:00 [COMMAND_EXIT_CODE=\"x\"]\n"
            ),
            None
        );
    }
}
