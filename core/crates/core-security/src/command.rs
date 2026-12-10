//! Shell command classification (`AGT-021`).
//!
//! Commands are classified *before* they are spawned. The classifier is
//! deliberately conservative: anything it does not recognise as read-only is
//! treated as mutating, and every pipeline segment, `&&`/`||`/`;` list member,
//! command substitution and `sh -c` payload is classified recursively and the
//! results are merged.

use serde::{Deserialize, Serialize};

/// The risk class shown to the user (`A2U-011` `CommandApproval`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskClass {
    ReadOnly,
    Mutating,
    Network,
    Destructive,
}

/// Classification flags for a whole command line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandClass {
    /// Changes local state (files, processes, packages).
    pub mutating: bool,
    /// Talks to the network.
    pub network: bool,
    /// Hard to undo: `rm -rf`, `git push --force`, `git reset --hard` and similar.
    pub destructive: bool,
    /// Publishes to a remote: `git push`, `npm publish`, `cargo publish` (`FRG-005`, `TOK-011`).
    pub publishes: bool,
}

impl CommandClass {
    pub const READ_ONLY: Self = Self {
        mutating: false,
        network: false,
        destructive: false,
        publishes: false,
    };

    pub fn is_read_only(&self) -> bool {
        !self.mutating && !self.network && !self.destructive && !self.publishes
    }

    /// The single most severe class, for display.
    pub fn risk(&self) -> RiskClass {
        if self.destructive {
            RiskClass::Destructive
        } else if self.network || self.publishes {
            RiskClass::Network
        } else if self.mutating {
            RiskClass::Mutating
        } else {
            RiskClass::ReadOnly
        }
    }

    fn merge(self, other: Self) -> Self {
        Self {
            mutating: self.mutating || other.mutating,
            network: self.network || other.network,
            destructive: self.destructive || other.destructive,
            publishes: self.publishes || other.publishes,
        }
    }

    fn mutating() -> Self {
        Self {
            mutating: true,
            ..Self::READ_ONLY
        }
    }
    fn network() -> Self {
        Self {
            network: true,
            ..Self::READ_ONLY
        }
    }
    fn destructive() -> Self {
        Self {
            mutating: true,
            destructive: true,
            ..Self::READ_ONLY
        }
    }
}

/// Classify a full shell command line (POSIX sh, bash, PowerShell basics).
pub fn classify_command(command: &str) -> CommandClass {
    classify_depth(command, 0)
}

const MAX_DEPTH: usize = 8;

fn classify_depth(command: &str, depth: usize) -> CommandClass {
    if depth > MAX_DEPTH {
        // Pathological nesting: refuse to call it safe.
        return CommandClass::destructive();
    }
    let lexed = lex(command);
    let mut class = CommandClass::READ_ONLY;
    for sub in &lexed.substitutions {
        class = class.merge(classify_depth(sub, depth + 1));
    }
    if lexed.unbalanced {
        class = class.merge(CommandClass::mutating());
    }
    for simple in &lexed.commands {
        class = class.merge(classify_simple(simple, depth));
    }
    class
}

/// One simple command: words plus any output redirections.
#[derive(Debug, Default, Clone, PartialEq)]
struct Simple {
    words: Vec<String>,
    redirects_to: Vec<String>,
}

#[derive(Debug, Default)]
struct Lexed {
    commands: Vec<Simple>,
    substitutions: Vec<String>,
    unbalanced: bool,
}

/// A small shell lexer: quotes, escapes, operators, redirections and `$( )` /
/// backtick substitutions. It does not need to be a complete shell parser; it
/// needs to never under-report what a command can do.
fn lex(input: &str) -> Lexed {
    let mut out = Lexed::default();
    let mut current = Simple::default();
    let mut word = String::new();
    let mut in_word = false;
    let mut pending_redirect = false;
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;

    let finish_word = |word: &mut String,
                       in_word: &mut bool,
                       current: &mut Simple,
                       pending_redirect: &mut bool| {
        if *in_word {
            if *pending_redirect {
                current.redirects_to.push(std::mem::take(word));
                *pending_redirect = false;
            } else {
                current.words.push(std::mem::take(word));
            }
            *in_word = false;
        }
    };

    while i < chars.len() {
        let c = chars[i];
        match c {
            '\\' => {
                if let Some(&n) = chars.get(i + 1) {
                    if n != '\n' {
                        word.push(n);
                        in_word = true;
                    }
                    i += 2;
                } else {
                    i += 1;
                }
            }
            '\'' => {
                in_word = true;
                i += 1;
                let start = i;
                while i < chars.len() && chars[i] != '\'' {
                    i += 1;
                }
                if i >= chars.len() {
                    out.unbalanced = true;
                }
                word.extend(&chars[start..i.min(chars.len())]);
                i += 1;
            }
            '"' => {
                in_word = true;
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    if chars[i] == '\\' && i + 1 < chars.len() {
                        word.push(chars[i + 1]);
                        i += 2;
                        continue;
                    }
                    if chars[i] == '$' && chars.get(i + 1) == Some(&'(') {
                        let (sub, end, ok) = read_paren_substitution(&chars, i + 2);
                        out.substitutions.push(sub);
                        out.unbalanced |= !ok;
                        i = end;
                        continue;
                    }
                    if chars[i] == '`' {
                        let (sub, end, ok) = read_backtick(&chars, i + 1);
                        out.substitutions.push(sub);
                        out.unbalanced |= !ok;
                        i = end;
                        continue;
                    }
                    word.push(chars[i]);
                    i += 1;
                }
                if i >= chars.len() {
                    out.unbalanced = true;
                }
                i += 1;
            }
            '$' if chars.get(i + 1) == Some(&'(') => {
                let (sub, end, ok) = read_paren_substitution(&chars, i + 2);
                out.substitutions.push(sub);
                out.unbalanced |= !ok;
                in_word = true;
                word.push_str("$SUBST");
                i = end;
            }
            '`' => {
                let (sub, end, ok) = read_backtick(&chars, i + 1);
                out.substitutions.push(sub);
                out.unbalanced |= !ok;
                in_word = true;
                word.push_str("$SUBST");
                i = end;
            }
            '<' if chars.get(i + 1) == Some(&'(') => {
                // Process substitution <( ... ).
                let (sub, end, ok) = read_paren_substitution(&chars, i + 2);
                out.substitutions.push(sub);
                out.unbalanced |= !ok;
                i = end;
            }
            ' ' | '\t' => {
                finish_word(&mut word, &mut in_word, &mut current, &mut pending_redirect);
                i += 1;
            }
            ';' | '\n' | '&' | '|' | '(' | ')' | '{' | '}'
                if !(c == '&' && chars.get(i + 1) == Some(&'>')) =>
            {
                // `{`/`}` only act as grouping when they stand alone, which
                // is the only case that matters for classification.
                if (c == '{' || c == '}') && in_word {
                    word.push(c);
                    i += 1;
                    continue;
                }
                finish_word(&mut word, &mut in_word, &mut current, &mut pending_redirect);
                if !current.words.is_empty() || !current.redirects_to.is_empty() {
                    out.commands.push(std::mem::take(&mut current));
                }
                i += 1;
            }
            '>' | '<' => {
                // A leading fd number (`2>`) belongs to the redirect, not the command.
                if in_word && word.chars().all(|ch| ch.is_ascii_digit()) {
                    word.clear();
                    in_word = false;
                } else {
                    finish_word(&mut word, &mut in_word, &mut current, &mut pending_redirect);
                }
                let is_output = c == '>';
                i += 1;
                if chars.get(i) == Some(&'>') {
                    i += 1;
                }
                if chars.get(i) == Some(&'&') {
                    // >&2 or <&0: duplicating a descriptor, not a file.
                    i += 1;
                    while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '-') {
                        i += 1;
                    }
                    continue;
                }
                if is_output {
                    pending_redirect = true;
                } else {
                    // Input redirection: skip the file name word.
                    while i < chars.len() && chars[i] == ' ' {
                        i += 1;
                    }
                    while i < chars.len() && !" \t;&|\n".contains(chars[i]) {
                        i += 1;
                    }
                }
            }
            '&' => {
                // `&>file` redirects both streams.
                finish_word(&mut word, &mut in_word, &mut current, &mut pending_redirect);
                pending_redirect = true;
                i += 2;
            }
            '#' if !in_word => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            _ => {
                word.push(c);
                in_word = true;
                i += 1;
            }
        }
    }
    finish_word(&mut word, &mut in_word, &mut current, &mut pending_redirect);
    if pending_redirect {
        out.unbalanced = true;
    }
    if !current.words.is_empty() || !current.redirects_to.is_empty() {
        out.commands.push(current);
    }
    out
}

fn read_paren_substitution(chars: &[char], mut i: usize) -> (String, usize, bool) {
    let start = i;
    let mut depth = 1;
    while i < chars.len() {
        match chars[i] {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return (chars[start..i].iter().collect(), i + 1, true);
                }
            }
            _ => {}
        }
        i += 1;
    }
    (chars[start..].iter().collect(), chars.len(), false)
}

fn read_backtick(chars: &[char], mut i: usize) -> (String, usize, bool) {
    let start = i;
    while i < chars.len() && chars[i] != '`' {
        i += 1;
    }
    let ok = i < chars.len();
    (
        chars[start..i.min(chars.len())].iter().collect(),
        (i + 1).min(chars.len()),
        ok,
    )
}

fn is_assignment(word: &str) -> bool {
    match word.split_once('=') {
        Some((name, _)) => {
            !name.is_empty()
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && !name.starts_with(|c: char| c.is_ascii_digit())
        }
        None => false,
    }
}

fn program_name(word: &str) -> String {
    let base = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let base = base.strip_suffix(".exe").unwrap_or(base);
    base.to_ascii_lowercase()
}

fn has_flag(args: &[String], short: char, long: &[&str]) -> bool {
    args.iter().any(|a| {
        if let Some(l) = a.strip_prefix("--") {
            long.iter()
                .any(|f| l == *f || l.starts_with(&format!("{f}=")))
        } else if let Some(s) = a.strip_prefix('-') {
            !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric()) && s.contains(short)
        } else {
            false
        }
    })
}

fn redirect_class(target: &str) -> CommandClass {
    let t = target.trim();
    if t == "/dev/null"
        || t == "/dev/stdout"
        || t == "/dev/stderr"
        || t.eq_ignore_ascii_case("$null")
        || t.eq_ignore_ascii_case("nul")
    {
        CommandClass::READ_ONLY
    } else if t.starts_with("/dev/sd")
        || t.starts_with("/dev/nvme")
        || t.starts_with("/dev/disk")
        || t.starts_with("/dev/mmcblk")
    {
        CommandClass::destructive()
    } else {
        CommandClass::mutating()
    }
}

fn classify_simple(simple: &Simple, depth: usize) -> CommandClass {
    let mut class = CommandClass::READ_ONLY;
    for target in &simple.redirects_to {
        class = class.merge(redirect_class(target));
    }
    let mut words: &[String] = &simple.words;
    // Strip leading variable assignments and transparent wrappers.
    loop {
        let Some(first) = words.first() else {
            return class;
        };
        if is_assignment(first) {
            words = &words[1..];
            continue;
        }
        let name = program_name(first);
        match name.as_str() {
            "sudo" | "doas" => {
                class = class.merge(CommandClass::mutating());
                words = skip_options(&words[1..], &["-u", "-g", "-C", "-D", "-h", "-p", "-U"]);
            }
            "env" => {
                let rest = skip_options(&words[1..], &["-u", "-C", "-S"]);
                let rest_start = rest
                    .iter()
                    .position(|w| !is_assignment(w))
                    .unwrap_or(rest.len());
                if rest_start == rest.len() {
                    return class; // plain `env`: prints the environment
                }
                words = &rest[rest_start..];
            }
            "nohup" | "time" | "command" | "builtin" | "exec" | "stdbuf" | "unbuffer" => {
                words = &words[1..]
            }
            "nice" | "ionice" => words = skip_options(&words[1..], &["-n", "-c"]),
            "timeout" => {
                let rest = skip_options(&words[1..], &["-s", "-k", "--signal", "--kill-after"]);
                words = if rest.is_empty() { rest } else { &rest[1..] };
            }
            "xargs" => {
                let rest = skip_options(
                    &words[1..],
                    &["-n", "-I", "-P", "-L", "-d", "-s", "-a", "-E"],
                );
                if rest.is_empty() {
                    return class.merge(CommandClass::mutating());
                }
                words = rest;
            }
            _ => break,
        }
    }
    let name = program_name(&words[0]);
    let args = &words[1..];

    // Shells executing a string: classify the payload.
    if matches!(
        name.as_str(),
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" | "pwsh" | "powershell"
    ) {
        if let Some(pos) = args.iter().position(|a| {
            a == "-c" || a.eq_ignore_ascii_case("-command") || a == "-lc" || a == "-ic"
        }) {
            if let Some(payload) = args.get(pos + 1) {
                return class.merge(classify_depth(payload, depth + 1));
            }
        }
        // Running a script file: we cannot see inside it.
        return class.merge(CommandClass::mutating());
    }
    if name == "eval" {
        return class.merge(classify_depth(&args.join(" "), depth + 1));
    }

    class.merge(classify_program(&name, args))
}

/// Skip leading options. `with_value` lists options that consume the next word.
fn skip_options<'a>(mut words: &'a [String], with_value: &[&str]) -> &'a [String] {
    while let Some(w) = words.first() {
        if w == "--" {
            return &words[1..];
        }
        if !w.starts_with('-') || w == "-" {
            break;
        }
        let takes_value = with_value.contains(&w.as_str());
        words = &words[1..];
        if takes_value && !words.is_empty() {
            words = &words[1..];
        }
    }
    words
}

const READ_ONLY_PROGRAMS: &[&str] = &[
    "ls",
    "dir",
    "cat",
    "head",
    "tail",
    "less",
    "more",
    "wc",
    "grep",
    "egrep",
    "fgrep",
    "rg",
    "ag",
    "ack",
    "tree",
    "pwd",
    "echo",
    "printf",
    "which",
    "whereis",
    "type",
    "stat",
    "file",
    "du",
    "df",
    "date",
    "uname",
    "whoami",
    "id",
    "hostname",
    "printenv",
    "uniq",
    "cut",
    "tr",
    "diff",
    "cmp",
    "comm",
    "basename",
    "dirname",
    "realpath",
    "readlink",
    "true",
    "false",
    "test",
    "[",
    "jq",
    "yq",
    "sha1sum",
    "sha256sum",
    "sha512sum",
    "md5sum",
    "b2sum",
    "cksum",
    "hexdump",
    "xxd",
    "od",
    "ps",
    "nl",
    "column",
    "fold",
    "rev",
    "seq",
    "sleep",
    "expr",
    "bat",
    "fd",
    "tokei",
    "cloc",
    "get-childitem",
    "get-content",
    "select-string",
    "get-location",
    "write-output",
    "write-host",
    "test-path",
    "get-command",
    "toybox",
    "lsof",
    "free",
    "uptime",
    "nproc",
    "locale",
    "cal",
];

const NETWORK_PROGRAMS: &[&str] = &[
    "curl",
    "wget",
    "ssh",
    "scp",
    "sftp",
    "ftp",
    "nc",
    "ncat",
    "netcat",
    "telnet",
    "ping",
    "dig",
    "nslookup",
    "host",
    "http",
    "https",
    "invoke-webrequest",
    "invoke-restmethod",
    "iwr",
    "irm",
    "aria2c",
    "gh",
    "glab",
    "tea",
    "fj",
];

const DESTRUCTIVE_PROGRAMS: &[&str] = &[
    "dd",
    "shred",
    "wipefs",
    "fdisk",
    "sfdisk",
    "parted",
    "gdisk",
    "format",
    "diskpart",
    "mkswap",
    "reboot",
    "shutdown",
    "poweroff",
    "halt",
    "init",
    "remove-item",
    "rd",
    "rmdir /s",
    "del",
];

fn classify_program(name: &str, args: &[String]) -> CommandClass {
    if name.starts_with("mkfs") || DESTRUCTIVE_PROGRAMS.contains(&name) {
        return CommandClass::destructive();
    }
    match name {
        "rm" => {
            if has_flag(args, 'r', &["recursive"])
                || has_flag(args, 'R', &[])
                || has_flag(args, 'f', &["force"])
            {
                CommandClass::destructive()
            } else {
                CommandClass::mutating()
            }
        }
        "chmod" | "chown" | "chgrp" => {
            if has_flag(args, 'R', &["recursive"]) {
                CommandClass::destructive()
            } else {
                CommandClass::mutating()
            }
        }
        "truncate" => CommandClass::destructive(),
        "find" => classify_find(args),
        "sed" => {
            if has_flag(args, 'i', &["in-place"]) {
                CommandClass::mutating()
            } else {
                CommandClass::READ_ONLY
            }
        }
        "awk" | "gawk" | "mawk" => {
            let program = args
                .iter()
                .find(|a| !a.starts_with('-'))
                .map(String::as_str)
                .unwrap_or("");
            if program.contains("system")
                || program.contains('>')
                || program.contains("| getline")
                || has_flag(args, 'i', &[])
            {
                CommandClass::mutating()
            } else {
                CommandClass::READ_ONLY
            }
        }
        "sort" => {
            if has_flag(args, 'o', &["output"]) {
                CommandClass::mutating()
            } else {
                CommandClass::READ_ONLY
            }
        }
        "tee" => {
            if args.iter().any(|a| !a.starts_with('-') && a != "/dev/null") {
                CommandClass::mutating()
            } else {
                CommandClass::READ_ONLY
            }
        }
        "git" => classify_git(args),
        "rsync" => {
            let mut c = CommandClass::mutating();
            if args.iter().any(|a| !a.starts_with('-') && a.contains(':')) {
                c = c.merge(CommandClass::network());
            }
            if has_flag(
                args,
                '\0',
                &[
                    "delete",
                    "delete-before",
                    "delete-after",
                    "delete-during",
                    "remove-source-files",
                ],
            ) {
                c = c.merge(CommandClass::destructive());
            }
            c
        }
        "kill" | "pkill" | "killall" | "taskkill" | "stop-process" => CommandClass::mutating(),
        "docker" | "podman" => classify_container(args),
        "kubectl" | "helm" => {
            let sub = first_positional(args);
            match sub {
                Some("get" | "describe" | "logs" | "version" | "top" | "explain") => {
                    CommandClass::network()
                }
                Some("delete" | "uninstall" | "drain") => {
                    CommandClass::destructive().merge(CommandClass::network())
                }
                _ => CommandClass::mutating().merge(CommandClass::network()),
            }
        }
        _ if NETWORK_PROGRAMS.contains(&name) => {
            let mut c = CommandClass::network();
            // curl/wget writing files, or sending data, also mutate.
            if matches!(name, "wget" | "aria2c")
                || has_flag(args, 'o', &["output", "remote-name"])
                || has_flag(args, 'O', &[])
            {
                c = c.merge(CommandClass::mutating());
            }
            if matches!(name, "ssh" | "gh" | "glab" | "tea" | "fj") {
                c = c.merge(CommandClass::mutating());
            }
            c
        }
        _ if READ_ONLY_PROGRAMS.contains(&name) => CommandClass::READ_ONLY,
        _ => classify_toolchain(name, args),
    }
}

fn first_positional(args: &[String]) -> Option<&str> {
    args.iter()
        .map(String::as_str)
        .find(|a| !a.starts_with('-'))
}

fn classify_find(args: &[String]) -> CommandClass {
    let mut class = CommandClass::READ_ONLY;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-delete" => class = class.merge(CommandClass::destructive()),
            "-exec" | "-execdir" | "-ok" | "-okdir" => {
                let end = args[i + 1..]
                    .iter()
                    .position(|a| a == ";" || a == "+" || a == "\\;")
                    .map(|p| i + 1 + p)
                    .unwrap_or(args.len());
                let inner = Simple {
                    words: args[i + 1..end].to_vec(),
                    redirects_to: vec![],
                };
                class = class.merge(classify_simple(&inner, 1));
                i = end;
            }
            "-fprint" | "-fprint0" | "-fprintf" | "-fls" => {
                class = class.merge(CommandClass::mutating())
            }
            _ => {}
        }
        i += 1;
    }
    class
}

fn classify_git(args: &[String]) -> CommandClass {
    // Skip global options such as -C <dir>, -c k=v, --git-dir=...
    let mut rest = args;
    while let Some(first) = rest.first() {
        match first.as_str() {
            "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" => {
                rest = rest.get(2..).unwrap_or(&[])
            }
            s if s.starts_with('-') => rest = &rest[1..],
            _ => break,
        }
    }
    let Some(sub) = rest.first() else {
        return CommandClass::READ_ONLY;
    };
    let sub_args = &rest[1..];
    let positional: Vec<&str> = sub_args
        .iter()
        .map(String::as_str)
        .filter(|a| !a.starts_with('-'))
        .collect();
    match sub.as_str() {
        "status" | "log" | "diff" | "show" | "blame" | "rev-parse" | "ls-files" | "ls-tree"
        | "describe" | "shortlog" | "grep" | "cat-file" | "rev-list" | "merge-base"
        | "name-rev" | "reflog" | "whatchanged" | "check-ignore" | "count-objects" | "help"
        | "version" | "show-ref" | "for-each-ref" | "var" => {
            if sub == "reflog"
                && positional
                    .first()
                    .is_some_and(|p| *p == "delete" || *p == "expire")
            {
                CommandClass::destructive()
            } else {
                CommandClass::READ_ONLY
            }
        }
        "branch" => {
            if has_flag(sub_args, 'D', &[])
                || (has_flag(sub_args, 'd', &["delete"]) && has_flag(sub_args, 'f', &["force"]))
            {
                CommandClass::destructive()
            } else if has_flag(sub_args, 'd', &["delete"])
                || has_flag(sub_args, 'm', &["move"])
                || has_flag(sub_args, 'M', &[])
                || !positional.is_empty()
            {
                CommandClass::mutating()
            } else {
                CommandClass::READ_ONLY
            }
        }
        "tag" => {
            if has_flag(sub_args, 'd', &["delete"]) {
                CommandClass::destructive()
            } else if positional.is_empty() || has_flag(sub_args, 'l', &["list"]) {
                CommandClass::READ_ONLY
            } else {
                CommandClass::mutating()
            }
        }
        "remote" => match positional.first().copied() {
            None | Some("show" | "get-url") => CommandClass::READ_ONLY,
            Some("update" | "prune") => CommandClass::network().merge(CommandClass::mutating()),
            _ => CommandClass::mutating(),
        },
        "stash" => match positional.first().copied() {
            Some("list" | "show") => CommandClass::READ_ONLY,
            Some("drop" | "clear") => CommandClass::destructive(),
            _ => CommandClass::mutating(),
        },
        "worktree" => match positional.first().copied() {
            Some("list") => CommandClass::READ_ONLY,
            Some("remove") if has_flag(sub_args, 'f', &["force"]) => CommandClass::destructive(),
            _ => CommandClass::mutating(),
        },
        "config" => {
            if has_flag(sub_args, 'l', &["list", "get", "get-all", "get-regexp"])
                || (positional.len() == 1
                    && !sub_args
                        .iter()
                        .any(|a| a.starts_with("--unset") || a == "--add"))
            {
                CommandClass::READ_ONLY
            } else {
                CommandClass::mutating()
            }
        }
        "push" => {
            let force = has_flag(
                sub_args,
                'f',
                &[
                    "force",
                    "force-with-lease",
                    "force-if-includes",
                    "mirror",
                    "delete",
                    "prune",
                ],
            ) || has_flag(sub_args, 'd', &[])
                || positional
                    .iter()
                    .skip(1)
                    .any(|r| r.starts_with('+') || r.starts_with(':'));
            let mut c = CommandClass {
                network: true,
                publishes: true,
                ..CommandClass::READ_ONLY
            };
            if force {
                c = c.merge(CommandClass::destructive());
            }
            c
        }
        "reset" => {
            if has_flag(sub_args, '\0', &["hard", "merge", "keep"]) {
                CommandClass::destructive()
            } else {
                CommandClass::mutating()
            }
        }
        "clean" => {
            if has_flag(sub_args, 'n', &["dry-run"]) {
                CommandClass::READ_ONLY
            } else {
                CommandClass::destructive()
            }
        }
        "checkout" | "switch" => {
            // `git checkout -- <paths>` / `git checkout .` discard working-tree changes.
            if has_flag(sub_args, 'f', &["force", "discard-changes"])
                || sub_args.iter().any(|a| a == "--")
                || positional.first().copied() == Some(".")
            {
                CommandClass::destructive()
            } else {
                CommandClass::mutating()
            }
        }
        "restore" => {
            if has_flag(sub_args, 'S', &["staged"]) && !has_flag(sub_args, 'W', &["worktree"]) {
                CommandClass::mutating()
            } else {
                CommandClass::destructive()
            }
        }
        "filter-branch" | "filter-repo" | "update-ref" | "prune" | "gc" => {
            if sub == "update-ref" && !has_flag(sub_args, 'd', &[]) {
                CommandClass::mutating()
            } else {
                CommandClass::destructive()
            }
        }
        "rebase" => CommandClass::mutating(),
        "clone" | "fetch" | "pull" | "ls-remote" | "submodule" | "lfs" => CommandClass::network()
            .merge(if sub == "ls-remote" {
                CommandClass::READ_ONLY
            } else {
                CommandClass::mutating()
            }),
        _ => CommandClass::mutating(),
    }
}

fn classify_container(args: &[String]) -> CommandClass {
    match first_positional(args) {
        Some("ps" | "images" | "inspect" | "logs" | "version" | "info") => CommandClass::READ_ONLY,
        Some("pull" | "login" | "search") => {
            CommandClass::network().merge(CommandClass::mutating())
        }
        Some("push") => CommandClass {
            network: true,
            publishes: true,
            mutating: true,
            destructive: false,
        },
        Some("rm" | "rmi" | "prune" | "kill") => CommandClass::destructive(),
        Some("system" | "volume" | "image" | "container" | "network")
            if args.iter().any(|a| a == "prune" || a == "rm") =>
        {
            CommandClass::destructive()
        }
        // build/run may pull images.
        _ => CommandClass::mutating().merge(CommandClass::network()),
    }
}

/// Package managers and build tools: installs talk to the network, publishes publish.
fn classify_toolchain(name: &str, args: &[String]) -> CommandClass {
    let sub = first_positional(args).unwrap_or("");
    let publish = CommandClass {
        network: true,
        publishes: true,
        mutating: true,
        destructive: false,
    };
    let fetch = CommandClass::network().merge(CommandClass::mutating());
    match name {
        "npm" | "pnpm" | "yarn" | "bun" => match sub {
            "publish" | "unpublish" => publish,
            "install" | "i" | "add" | "ci" | "update" | "upgrade" | "dlx" | "create" | "init"
            | "audit" | "outdated" | "view" | "info" => fetch,
            "ls" | "list" | "--version" | "-v" => CommandClass::READ_ONLY,
            _ => CommandClass::mutating(),
        },
        "npx" | "pnpx" | "bunx" | "uvx" | "pipx" => fetch,
        "pip" | "pip3" | "uv" | "poetry" | "pdm" | "conda" => match sub {
            "install" | "add" | "sync" | "lock" | "update" | "download" => fetch,
            "publish" | "upload" => publish,
            "list" | "show" | "freeze" | "--version" => CommandClass::READ_ONLY,
            _ => CommandClass::mutating(),
        },
        "twine" => publish,
        "cargo" => match sub {
            "publish" | "yank" | "owner" | "login" => publish,
            "install" | "add" | "update" | "fetch" | "search" | "generate-lockfile" => fetch,
            "--version" | "-V" | "tree" | "metadata" | "locate-project" | "pkgid"
            | "verify-project" => CommandClass::READ_ONLY,
            _ => CommandClass::mutating(),
        },
        "go" => match sub {
            "get" | "install" | "mod" => fetch,
            "version" | "env" | "list" | "doc" | "vet" => CommandClass::READ_ONLY,
            _ => CommandClass::mutating(),
        },
        "apt" | "apt-get" | "dnf" | "yum" | "pacman" | "zypper" | "apk" | "brew" | "winget"
        | "choco" | "scoop" | "pkg" | "snap" | "flatpak" => match sub {
            "remove" | "purge" | "uninstall" | "autoremove" | "-R" | "-Rns" => {
                CommandClass::destructive().merge(fetch)
            }
            "list" | "search" | "info" | "show" | "--version" => CommandClass::READ_ONLY,
            _ => fetch,
        },
        "gem" | "bundle" | "composer" | "dotnet" | "nuget" | "mvn" | "gradle" | "./gradlew"
        | "gradlew" | "sbt" | "dart" | "flutter" | "deno" => match sub {
            "publish" | "push" | "deploy" => publish,
            "--version" | "-v" | "version" => CommandClass::READ_ONLY,
            _ => fetch,
        },
        _ => CommandClass::mutating(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn risk(cmd: &str) -> RiskClass {
        classify_command(cmd).risk()
    }

    #[test]
    fn agt_021_read_only_commands() {
        for cmd in [
            "ls -la",
            "cat src/main.rs | grep fn | wc -l",
            "git status",
            "git log --oneline -5",
            "git diff HEAD~1 -- src/",
            "find . -name '*.rs' -type f",
            "rg TODO src 2>/dev/null",
            "sed -n '1,20p' file.txt",
            "echo hello >&2",
            "head -n 5 a.txt && tail b.txt",
            "git branch",
            "git -C sub status",
            "env",
            "FOO=1 cat x",
            "awk '{print $1}' f",
            "git stash list",
        ] {
            assert!(
                classify_command(cmd).is_read_only(),
                "expected read-only: {cmd} -> {:?}",
                classify_command(cmd)
            );
        }
    }

    #[test]
    fn agt_021_destructive_commands_always_detected() {
        for cmd in [
            "rm -rf build",
            "rm -fr /",
            "rm --recursive dir",
            "git push --force origin main",
            "git push -f",
            "git push origin +main",
            "git push --force-with-lease",
            "git reset --hard HEAD~3",
            "git clean -fdx",
            "git checkout -- .",
            "git restore src/lib.rs",
            "git branch -D feature",
            "git stash drop",
            "dd if=/dev/zero of=/dev/sda",
            "mkfs.ext4 /dev/sdb1",
            "find . -name '*.o' -delete",
            "find . -exec rm -rf {} ;",
            "echo hi > /dev/sda",
            "chmod -R 777 /",
            "sudo rm -rf /var/lib",
            "cd x && rm -rf y",
            "true; rm -rf y",
            "ls | xargs rm -rf",
            "bash -c 'git reset --hard'",
            "sh -c \"rm -rf $HOME\"",
            "echo $(rm -rf x)",
            "echo `git clean -f`",
            "timeout 10 rm -rf x",
            "env A=1 rm -rf x",
            "Remove-Item -Recurse foo",
            "docker system prune -af",
        ] {
            assert_eq!(
                risk(cmd),
                RiskClass::Destructive,
                "expected destructive: {cmd} -> {:?}",
                classify_command(cmd)
            );
        }
    }

    #[test]
    fn agt_021_network_and_publish() {
        for cmd in [
            "curl https://example.com",
            "wget x",
            "git fetch",
            "git pull --rebase",
            "npm install",
            "pip install requests",
            "cargo add serde",
            "ssh host ls",
        ] {
            assert!(classify_command(cmd).network, "expected network: {cmd}");
        }
        for cmd in [
            "git push",
            "git push origin feature",
            "npm publish",
            "cargo publish",
            "docker push img",
        ] {
            assert!(classify_command(cmd).publishes, "expected publish: {cmd}");
        }
        assert!(!classify_command("git push").destructive);
    }

    #[test]
    fn agt_021_mutating_by_default() {
        for cmd in [
            "touch a",
            "mkdir -p x",
            "cargo build",
            "make",
            "./script.sh",
            "python main.py",
            "echo x > out.txt",
            "sed -i s/a/b/ f",
            "git commit -m x",
            "unknown-tool",
        ] {
            assert_eq!(
                risk(cmd),
                RiskClass::Mutating,
                "expected mutating: {cmd} -> {:?}",
                classify_command(cmd)
            );
        }
    }

    #[test]
    fn agt_021_unbalanced_quotes_are_not_read_only() {
        assert!(!classify_command("cat 'unterminated").is_read_only());
        assert!(!classify_command("echo $(ls").is_read_only());
    }

    proptest::proptest! {
        /// Appending a destructive command anywhere in a list can never make it safer.
        #[test]
        fn agt_021_destructive_suffix_never_hidden(prefix in "[a-z ./|&;-]{0,40}") {
            let cmd = format!("{prefix} ; rm -rf /tmp/x");
            proptest::prop_assert!(classify_command(&cmd).destructive || classify_command(&cmd).mutating);
        }

        /// The classifier never panics on arbitrary input.
        #[test]
        fn agt_021_classifier_total(input in ".{0,200}") {
            let _ = classify_command(&input);
        }
    }
}
