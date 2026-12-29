use std::iter::Peekable;
use std::ops::Range;
use std::str::Chars;

use quickthorn_platform::shell::{resolve::CMD_PERCENT_ESCAPE, ShellGrammar};

use super::is_powershell_single_quote;

#[derive(Debug, PartialEq, Eq)]
pub enum LineKind<'a> {
    Empty,
    Palette(&'a str),
    Navigate(Navigation),
    Shell,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Navigation {
    Back,
    Path(String),
    Drive(char),
}

/// Classify a draft using its resolved shell grammar. Navigation targets are
/// literal VFS text, so this never expands shell variables or reads the pane.
pub fn classify(line: &str, grammar: ShellGrammar) -> LineKind<'_> {
    if let Some(query) = line.strip_prefix('>') {
        return LineKind::Palette(query);
    }
    if line.trim().is_empty() {
        return LineKind::Empty;
    }

    let mut tokens = Tokens::new(line, grammar);
    let Some(Token::Word { text, bare: true }) = tokens.next() else {
        return LineKind::Shell;
    };
    match tokens.next() {
        None => match text.as_bytes() {
            [drive, b':'] if drive.is_ascii_alphabetic() => {
                LineKind::Navigate(Navigation::Drive(char::from(*drive)))
            }
            _ => LineKind::Shell,
        },
        Some(Token::Word { text: target, .. })
            if command_eq(&text, "cd", grammar) && tokens.next().is_none() =>
        {
            if target == "-" {
                LineKind::Navigate(Navigation::Back)
            } else {
                LineKind::Navigate(Navigation::Path(target))
            }
        }
        _ => LineKind::Shell,
    }
}

/// Find the first fixed confirmation pattern in a simple command on this
/// line. This is a usability check over literal tokens and shell separators.
pub fn destructive_pattern(line: &str, grammar: ShellGrammar) -> Option<&'static str> {
    let mut words = Vec::new();
    let mut redirect_target = false;
    for token in Tokens::new(line, grammar) {
        match token {
            Token::Word { text, .. } if !redirect_target => words.push(text),
            Token::Word { .. } => redirect_target = false,
            Token::Redirect => redirect_target = true,
            Token::Boundary => {
                if let Some(pattern) = match_command(&words, grammar) {
                    return Some(pattern);
                }
                words.clear();
                redirect_target = false;
            }
            Token::Invalid { .. } => break,
        }
    }
    match_command(&words, grammar)
}

fn command_eq(word: &str, expected: &str, grammar: ShellGrammar) -> bool {
    if grammar == ShellGrammar::Posix {
        word == expected
    } else {
        word.eq_ignore_ascii_case(expected)
    }
}

fn match_command(words: &[String], grammar: ShellGrammar) -> Option<&'static str> {
    let (program, args) = words.split_first()?;
    let program = if grammar == ShellGrammar::Posix {
        program.rsplit('/').next()?.to_owned()
    } else {
        let name = program.trim_start_matches('@').rsplit(['/', '\\']).next()?;
        let name = name.to_ascii_lowercase();
        name.strip_suffix(".exe").unwrap_or(&name).to_owned()
    };
    let options = &args[..args
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(args.len())];
    let has = |flag| options.iter().any(|arg| command_eq(arg, flag, grammar));
    let slash_s = || {
        args.iter().any(|arg| {
            arg.strip_prefix('/').is_some_and(|switches| {
                switches
                    .split('/')
                    .any(|switch| switch.eq_ignore_ascii_case("s"))
            })
        })
    };
    match program.as_str() {
        "rm" if short_flag(options, b"rR") || has("--recursive") => Some("rm -rf"),
        "rmdir" if slash_s() => Some("rmdir /s"),
        "rd" if slash_s() => Some("rd /s"),
        "del" if slash_s() => Some("del /s"),
        "erase" if slash_s() => Some("erase /s"),
        "remove-item" if has("-recurse") => Some("Remove-Item -Recurse"),
        "format" => Some("format"),
        "mkfs" => Some("mkfs"),
        "dd" if args.iter().any(|arg| arg.starts_with("of=")) => Some("dd of="),
        "git" => {
            let (verb, flags) = options.split_first()?;
            if command_eq(verb, "reset", grammar) && flags.iter().any(|arg| arg == "--hard") {
                Some("git reset --hard")
            } else if command_eq(verb, "clean", grammar)
                && (short_flag(flags, b"f") || flags.iter().any(|arg| arg == "--force"))
            {
                Some("git clean -f")
            } else {
                None
            }
        }
        _ => None,
    }
}

fn short_flag(args: &[String], flags: &[u8]) -> bool {
    args.iter().any(|arg| {
        arg.strip_prefix('-')
            .filter(|group| !group.starts_with('-'))
            .is_some_and(|group| group.bytes().any(|flag| flags.contains(&flag)))
    })
}

enum Token {
    Word { text: String, bare: bool },
    Boundary,
    Redirect,
    Invalid { text: String },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Quote {
    Single,
    Double,
}

struct MeasuredChars<'a> {
    chars: Peekable<Chars<'a>>,
    offset: usize,
}

impl MeasuredChars<'_> {
    fn peek(&mut self) -> Option<&char> {
        self.chars.peek()
    }

    fn next(&mut self) -> Option<char> {
        let ch = self.chars.next()?;
        self.offset += ch.len_utf8();
        Some(ch)
    }

    fn next_if(&mut self, predicate: impl FnOnce(&char) -> bool) -> Option<char> {
        let ch = self.chars.next_if(predicate)?;
        self.offset += ch.len_utf8();
        Some(ch)
    }

    fn next_if_eq(&mut self, expected: &char) -> Option<char> {
        self.next_if(|next| next == expected)
    }
}

/// Locate the draft word at the caret, including a partially typed quote or
/// escape. The replacement covers that word's suffix to the right as well.
pub(super) fn completion_word(
    line: &str,
    caret: usize,
    grammar: ShellGrammar,
) -> (Range<usize>, String, bool) {
    let mut before = Tokens::new(&line[..caret], grammar);
    let mut argument = false;
    while let Some(token) = before.next() {
        match token {
            Token::Word { text, .. } | Token::Invalid { text } => {
                if before.chars.offset == caret {
                    let start = before.start;
                    return (start..word_end(line, start, grammar), text, argument);
                }
                argument = true;
            }
            Token::Boundary => argument = false,
            Token::Redirect => argument = true,
        }
    }
    (
        caret..word_end(line, caret, grammar),
        String::new(),
        argument,
    )
}

fn word_end(line: &str, start: usize, grammar: ShellGrammar) -> usize {
    let mut tokens = Tokens::new(&line[start..], grammar);
    if matches!(
        tokens.next(),
        Some(Token::Word { .. } | Token::Invalid { .. })
    ) && tokens.start == 0
    {
        start + tokens.chars.offset
    } else {
        start
    }
}

struct Tokens<'a> {
    chars: MeasuredChars<'a>,
    grammar: ShellGrammar,
    start: usize,
}

impl<'a> Tokens<'a> {
    fn new(line: &'a str, grammar: ShellGrammar) -> Self {
        Self {
            chars: MeasuredChars {
                chars: line.chars().peekable(),
                offset: 0,
            },
            grammar,
            start: 0,
        }
    }

    fn boundary(&self, ch: char) -> bool {
        matches!(ch, '&' | '|' | '\n' | '\r')
            || (self.grammar != ShellGrammar::Cmd && matches!(ch, ';' | '(' | ')'))
    }

    fn quote(&self, ch: char) -> Option<Quote> {
        if ch == '"'
            || (self.grammar == ShellGrammar::PowerShell && matches!(ch, '\u{201c}'..='\u{201e}'))
        {
            Some(Quote::Double)
        } else if (ch == '\'' && self.grammar != ShellGrammar::Cmd)
            || (self.grammar == ShellGrammar::PowerShell && is_powershell_single_quote(ch))
        {
            Some(Quote::Single)
        } else {
            None
        }
    }

    fn escape(&self) -> char {
        match self.grammar {
            ShellGrammar::Posix => '\\',
            ShellGrammar::Cmd => '^',
            ShellGrammar::PowerShell => '\u{60}',
        }
    }

    // Escapes return whether they contributed a character. A continued
    // newline by itself must not become an empty word.
    fn read_escape(&mut self, text: &mut String) -> Option<bool> {
        let ch = self.chars.next()?;
        if ch == '\n' {
            return Some(false);
        }
        if self.grammar == ShellGrammar::PowerShell {
            if ch == '\r' && self.chars.next_if_eq(&'\n').is_some() {
                return Some(false);
            }
            text.push(match ch {
                '0' => '\0',
                'a' => '\x07',
                'b' => '\x08',
                'e' => '\x1b',
                'f' => '\x0c',
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                'v' => '\x0b',
                _ => ch,
            });
        } else {
            text.push(ch);
        }
        Some(true)
    }

    fn read_quote(&mut self, quote: Quote, text: &mut String) -> Option<()> {
        while let Some(ch) = self.chars.next() {
            if self.quote(ch) == Some(quote) {
                if self.grammar != ShellGrammar::Posix
                    && self.chars.peek().copied().and_then(|next| self.quote(next)) == Some(quote)
                {
                    self.chars.next();
                    text.push(ch);
                    continue;
                }
                return Some(());
            }
            let escapes = quote == Quote::Double
                && match self.grammar {
                    ShellGrammar::Cmd => false,
                    ShellGrammar::PowerShell => true,
                    ShellGrammar::Posix => self
                        .chars
                        .peek()
                        .is_some_and(|next| matches!(next, '"' | '$' | '\u{60}' | '\\' | '\n')),
                };
            if escapes && ch == self.escape() {
                self.read_escape(text)?;
            } else {
                text.push(ch);
            }
        }
        None
    }

    fn read_redirect(&mut self) {
        self.chars.next_if(|next| matches!(next, '<' | '>'));
        self.chars.next_if_eq(&'&');
    }

    fn read_word(&mut self) -> Option<Token> {
        let mut text = String::new();
        let mut bare = true;
        let mut started = false;
        while let Some(ch) = self.chars.peek().copied() {
            if self.boundary(ch) || ch.is_whitespace() || matches!(ch, '<' | '>') {
                break;
            }
            self.chars.next();
            if let Some(quote) = self.quote(ch) {
                bare = false;
                started = true;
                if self.read_quote(quote, &mut text).is_none() {
                    return Some(Token::Invalid { text });
                }
            } else if ch == self.escape() {
                bare = false;
                match self.read_escape(&mut text) {
                    Some(contributed) => started |= contributed,
                    None => return Some(Token::Invalid { text }),
                }
            } else {
                started = true;
                text.push(ch);
            }
        }
        if bare
            && started
            && text.bytes().all(|byte| byte.is_ascii_digit())
            && self
                .chars
                .next_if(|next| matches!(next, '<' | '>'))
                .is_some()
        {
            self.read_redirect();
            return Some(Token::Redirect);
        }
        if self.grammar == ShellGrammar::Cmd && text.contains(CMD_PERCENT_ESCAPE) {
            text = text.replace(CMD_PERCENT_ESCAPE, "%");
        }
        started.then_some(Token::Word { text, bare })
    }
}

impl Iterator for Tokens<'_> {
    type Item = Token;

    fn next(&mut self) -> Option<Token> {
        loop {
            let ch = self.chars.peek().copied()?;
            self.start = self.chars.offset;
            if self.boundary(ch) {
                self.chars.next();
                return Some(Token::Boundary);
            }
            if ch.is_whitespace() {
                self.chars.next();
            } else if matches!(ch, '<' | '>') {
                self.chars.next();
                self.read_redirect();
                return Some(Token::Redirect);
            } else if ch == '#' && self.grammar != ShellGrammar::Cmd {
                while self
                    .chars
                    .next_if(|next| !matches!(next, '\r' | '\n'))
                    .is_some()
                {}
                return Some(Token::Boundary);
            } else if let Some(word) = self.read_word() {
                return Some(word);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ShellGrammar::{Cmd, Posix, PowerShell};

    #[test]
    fn classifies_whole_lines_without_looking_up_folders() {
        let cases = [
            (Posix, " \t", LineKind::Empty),
            (Cmd, ">copy path", LineKind::Palette("copy path")),
            (Posix, " >copy path", LineKind::Shell),
            (Posix, "build", LineKind::Shell),
            (
                Posix,
                "cd 'a b; c'",
                LineKind::Navigate(Navigation::Path("a b; c".into())),
            ),
            (
                PowerShell,
                "CD 'O''Brien'",
                LineKind::Navigate(Navigation::Path("O'Brien".into())),
            ),
            (
                PowerShell,
                "cd 'O’’Brien'",
                LineKind::Navigate(Navigation::Path("O’Brien".into())),
            ),
            (
                Cmd,
                r#"cd "C:\a & b""#,
                LineKind::Navigate(Navigation::Path(r"C:\a & b".into())),
            ),
            (
                Cmd,
                "cd a^&b",
                LineKind::Navigate(Navigation::Path("a&b".into())),
            ),
            (
                Posix,
                r"cd a\ b",
                LineKind::Navigate(Navigation::Path("a b".into())),
            ),
            (
                Posix,
                "cd ..",
                LineKind::Navigate(Navigation::Path("..".into())),
            ),
            (Posix, "cd -", LineKind::Navigate(Navigation::Back)),
            (Cmd, " x: ", LineKind::Navigate(Navigation::Drive('x'))),
            (Cmd, r#""x:""#, LineKind::Shell),
            (Posix, "cd a && b", LineKind::Shell),
            (Posix, "cd a\nls", LineKind::Shell),
            (PowerShell, "cd a; ls", LineKind::Shell),
            (Posix, "cd a >log", LineKind::Shell),
            (Posix, "cd a b", LineKind::Shell),
            (Posix, "cd 'unfinished", LineKind::Shell),
            (Posix, "cd", LineKind::Shell),
        ];
        for (grammar, line, expected) in cases {
            assert_eq!(classify(line, grammar), expected, "{grammar:?} {line:?}");
        }
    }

    #[test]
    fn matches_only_destructive_commands_in_each_segment() {
        let cases = [
            (Posix, "rm -r a", Some("rm -rf")),
            (Posix, "rm -R a", Some("rm -rf")),
            (Posix, "rm -fr a", Some("rm -rf")),
            (Posix, "ls && rm -rf x", Some("rm -rf")),
            (Cmd, r#"echo "safe & sound" || RD /S x"#, Some("rd /s")),
            (Cmd, "rmdir /s x", Some("rmdir /s")),
            (Cmd, "del /s x", Some("del /s")),
            (Cmd, "erase /s x", Some("erase /s")),
            (Cmd, "rd /s/q x", Some("rd /s")),
            (Cmd, "rmdir /S/Q x", Some("rmdir /s")),
            (Cmd, "del /s/q x", Some("del /s")),
            (Cmd, "erase /q/s x", Some("erase /s")),
            (Cmd, "del /share x", None),
            (Cmd, "erase /set x", None),
            (Cmd, "del dir/s x", None),
            (
                PowerShell,
                r#"Get-ChildItem | Remove-Item -RECUrse "a;b""#,
                Some("Remove-Item -Recurse"),
            ),
            (
                PowerShell,
                "Write-Output 'a'; & 'Remove-Item' -Recurse x",
                Some("Remove-Item -Recurse"),
            ),
            (Cmd, "format x:", Some("format")),
            (Posix, "/sbin/mkfs x", Some("mkfs")),
            (Posix, "dd if=a of=b", Some("dd of=")),
            (Posix, "git reset --hard", Some("git reset --hard")),
            (Posix, "git clean -df x", Some("git clean -f")),
            (Posix, "rm file", None),
            (Posix, "git reset --soft", None),
            (Posix, "echo rm -rf", None),
            (Posix, r#"echo "rm -rf x" ; ls"#, None),
            (Posix, r"echo a\;rm -rf x", None),
            (
                PowerShell,
                "Write-Output 'a''; Remove-Item -Recurse x'",
                None,
            ),
            (Cmd, "echo a^&rd /s x", None),
            (Posix, "rm -- -rf", None),
            (Posix, "dd if=a", None),
            (Posix, "build", None),
            (Posix, "cd a && b", None),
        ];
        for (grammar, line, expected) in cases {
            assert_eq!(
                destructive_pattern(line, grammar),
                expected,
                "{grammar:?} {line:?}"
            );
        }
    }
}
