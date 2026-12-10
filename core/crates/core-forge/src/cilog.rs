//! FRG-007: trim a CI job log to the region around the failure before it is
//! handed to the agent.

const ERROR_MARKERS: &[&str] = &[
    "error",
    "failed",
    "failure",
    "panicked",
    "exception",
    "traceback",
    "fatal",
    "assert",
    "exit code",
    "exited with",
];
const NOISE: &[&str] = &["0 failed", "error: 0", "errors: 0", "warning"];

/// Strips ANSI escapes, carriage-return progress lines and GitLab section markers.
pub fn clean(log: &str) -> String {
    let mut out = String::with_capacity(log.len());
    for line in log.lines() {
        // A carriage return redraws the line: keep what was drawn last.
        let line = line.rsplit('\r').find(|s| !s.is_empty()).unwrap_or("");
        let mut cleaned = String::with_capacity(line.len());
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\u{1b}' {
                if chars.peek() == Some(&'[') {
                    chars.next();
                    for d in chars.by_ref() {
                        if d.is_ascii_alphabetic() {
                            break;
                        }
                    }
                }
                continue;
            }
            cleaned.push(c);
        }
        if cleaned.starts_with("section_start:") || cleaned.starts_with("section_end:") {
            continue;
        }
        out.push_str(&cleaned);
        out.push('\n');
    }
    out
}

fn is_error_line(line: &str) -> bool {
    let l = line.to_ascii_lowercase();
    ERROR_MARKERS.iter().any(|m| l.contains(m)) && !NOISE.iter().any(|n| l.contains(n))
}

/// Keeps the first error and up to `max_lines` around it (a quarter before,
/// the rest after), or the tail when no error line is recognised.
pub fn trim_to_error(log: &str, max_lines: usize) -> String {
    let cleaned = clean(log);
    let lines: Vec<&str> = cleaned.lines().collect();
    if lines.len() <= max_lines {
        return cleaned;
    }
    let (start, end) = match lines.iter().position(|l| is_error_line(l)) {
        Some(i) => {
            let before = max_lines / 4;
            let start = i.saturating_sub(before);
            (start, (start + max_lines).min(lines.len()))
        }
        None => (lines.len() - max_lines, lines.len()),
    };
    let mut out = String::new();
    if start > 0 {
        out.push_str(&format!("[... {start} earlier lines omitted ...]\n"));
    }
    for l in &lines[start..end] {
        out.push_str(l);
        out.push('\n');
    }
    if end < lines.len() {
        out.push_str(&format!(
            "[... {} later lines omitted ...]\n",
            lines.len() - end
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frg_007_keeps_the_failure_region() {
        let mut log =
            String::from("section_start:1:prepare\r\u{1b}[0K\u{1b}[32;1mPreparing\u{1b}[0;m\n");
        for i in 0..500 {
            log.push_str(&format!("Compiling crate{i}\n"));
        }
        log.push_str("downloading 10%\r50%\r100%\n");
        log.push_str("\u{1b}[31merror[E0308]: mismatched types\u{1b}[0m\n  --> src/lib.rs:3:5\n");
        for i in 0..300 {
            log.push_str(&format!("note {i}\n"));
        }
        let t = trim_to_error(&log, 40);
        assert!(t.contains("error[E0308]: mismatched types"));
        assert!(t.contains("src/lib.rs:3:5"));
        assert!(!t.contains('\u{1b}'));
        assert!(t.contains("earlier lines omitted"));
        assert!(t.lines().count() <= 42);
        let c = clean(&log);
        assert!(c.contains("100%\n") && !c.contains("50%"));
        assert!(!c.contains("section_start"));
    }

    #[test]
    fn falls_back_to_the_tail() {
        let log: String = (0..100).map(|i| format!("line {i}\n")).collect();
        let t = trim_to_error(&log, 10);
        assert!(t.contains("line 99") && !t.contains("line 80\n"));
    }
}
