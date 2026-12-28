use rustyline::{DefaultEditor, error::ReadlineError};
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::io::{self, BufRead};

#[derive(Default)]
pub(super) struct Paste(VecDeque<String>);

impl Paste {
    pub(super) fn read(&mut self, editor: &mut DefaultEditor) -> io::Result<Option<String>> {
        let result = collect_block(|state| {
            if let Some(line) = self.0.pop_front() {
                return Ok(Some(line));
            }
            match editor.readline(&state.prompt()) {
                Ok(line) => {
                    let mut parts = line.split('\n');
                    let first = parts.next().unwrap().to_owned();
                    self.0.extend(parts.map(str::to_owned));
                    Ok(Some(first))
                }
                Err(ReadlineError::Eof) => Ok(None),
                Err(ReadlineError::Interrupted) => Err(io::ErrorKind::Interrupted.into()),
                Err(e) => Err(io::Error::other(e)),
            }
        });
        if result.is_err() {
            self.0.clear();
        }
        result
    }
}

pub(super) fn read_codeblock(input: &mut impl BufRead) -> io::Result<Option<String>> {
    collect_block(|_| {
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        if line.ends_with('\n') {
            line.pop();
            if line.ends_with('\r') {
                line.pop();
            }
        }
        Ok(Some(line))
    })
}

pub(super) fn command_transcript(code: &str) -> String {
    let mut transcript = String::new();
    let mut state = BlockState::default();
    for line in code.lines() {
        let _ = writeln!(transcript, "{}{line}", state.prompt());
        let _ = state.continues(line);
    }
    transcript
}

fn collect_block(
    mut read: impl FnMut(&BlockState) -> io::Result<Option<String>>,
) -> io::Result<Option<String>> {
    let mut state = BlockState::default();
    let mut code = String::new();
    while let Some(line) = read(&state)? {
        if !code.is_empty() {
            code.push('\n');
        }
        code.push_str(&line);
        if !state.continues(&line)? {
            return Ok(Some(code));
        }
    }
    if code.is_empty() {
        Ok(None)
    } else {
        Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "Incomplete Stata block at end of input.",
        ))
    }
}

// Only determine input boundaries. Always send the unmodified block to Stata.
#[derive(Default)]
pub(super) struct BlockState {
    lines: usize,
    continuation: bool,
    continued_command: String,
    compound_quotes: usize,
    braces: usize,
    until_end: bool,
    end_block_header_lines: usize,
    semicolon: bool,
    in_comment: bool,
}

fn command_prefix(word: &str, full: &str, minimum: usize) -> bool {
    word.len() >= minimum && full.starts_with(word)
}

fn full_block_command(command: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("Write `{command}` in full when entering a Stata block."),
    )
}

impl BlockState {
    pub(super) fn prompt(&self) -> String {
        if self.lines == 0 {
            ". ".into()
        } else if self.continuation {
            "> ".into()
        } else {
            let n = if self.until_end {
                self.lines - self.end_block_header_lines + 1
            } else {
                self.lines + 1
            };
            format!("{n:3}. ")
        }
    }

    pub(super) fn continues(&mut self, line: &str) -> io::Result<bool> {
        self.lines += 1;
        let mut code = String::new();
        let mut continuation = false;
        let mut quoted = false;
        let mut chars = line.trim_start().chars().peekable();
        while let Some(c) = chars.next() {
            if self.in_comment {
                if c == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    self.in_comment = false;
                }
                continue;
            }
            if c == '`' && chars.peek() == Some(&'"') {
                self.compound_quotes += 1;
                chars.next();
                code.push_str("`\"");
                continue;
            }
            if self.compound_quotes > 0 {
                code.push(c);
                if c == '"' && chars.peek() == Some(&'\'') {
                    self.compound_quotes -= 1;
                    code.push(chars.next().unwrap());
                }
                continue;
            }
            if c == '"' {
                quoted = !quoted;
            }
            if !quoted {
                match (c, chars.peek()) {
                    ('*', _) if code.trim().is_empty() => break,
                    ('/', Some('*')) => {
                        chars.next();
                        self.in_comment = true;
                        code.push(' ');
                        continue;
                    }
                    ('/', Some('/')) if code.is_empty() || code.ends_with(char::is_whitespace) => {
                        chars.next();
                        continuation = chars.peek() == Some(&'/');
                        break;
                    }
                    ('{', _) => self.braces += 1,
                    ('}', _) => self.braces = self.braces.saturating_sub(1),
                    _ => {}
                }
            }
            code.push(c);
        }

        let mut statement = std::mem::take(&mut self.continued_command);
        if !statement.is_empty() {
            statement.push(' ');
        }
        statement.push_str(code.trim());
        self.continuation = continuation;
        if continuation {
            self.continued_command = statement;
            return Ok(true);
        }
        let code = statement.trim();
        if matches!(code, "#delimit ;" | "#delim ;") {
            self.semicolon = true;
        } else if matches!(
            code.trim_end_matches(';').trim_end(),
            "#delimit cr" | "#delim cr"
        ) {
            self.semicolon = false;
        } else if code.trim_end_matches(';') == "end" {
            self.until_end = false;
        } else if !self.until_end {
            let mut words = code
                .trim_end_matches(';')
                .split_whitespace()
                .skip_while(|s| {
                    let prefix = s.trim_end_matches(':');
                    command_prefix(prefix, "quietly", 3)
                        || command_prefix(prefix, "capture", 3)
                        || command_prefix(prefix, "noisily", 3)
                });
            self.until_end = match words.next() {
                Some(word) if command_prefix(word, "program", 2) => match words.next() {
                    Some("dir" | "list" | "drop" | "properties") | None => false,
                    Some("define") if word == "program" => words.next().is_some(),
                    _ => return Err(full_block_command("program define")),
                },
                Some("input") => true,
                Some(word) if command_prefix(word, "input", 3) => {
                    return Err(full_block_command("input"));
                }
                Some(word) if word != "forvalues" && command_prefix(word, "forvalues", 4) => {
                    return Err(full_block_command("forvalues"));
                }
                Some(word) if word != "while" && command_prefix(word, "while", 2) => {
                    return Err(full_block_command("while"));
                }
                Some("mata" | "mata:" | "python" | "python:") => words.next().is_none(),
                _ => false,
            };
            if self.until_end {
                self.end_block_header_lines = self.lines;
            }
        }
        Ok(self.braces > 0 || self.until_end || self.semicolon || self.in_comment)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserve_blocks_and_ignore_braces_inside_strings_and_comments() {
        for code in [
            "forvalues i=1/2 {\n di `i'\n}",
            "if 1 {\n /* }\n  } */ di \"{\"\n}",
            "di \"{ // }\"",
            "di `\"quoted \"{\" value\"'",
            "di 1 ///\n + 2",
            "program ///\n define demo\n display 42\nend",
            "program define demo\ndi 1\nend",
            "cap program drop demo",
            "mata:\n2+2\nend",
            "input x\n1\nend",
            "#delimit ;\ndi 2;\n#delimit cr",
        ] {
            let text = format!("{code}\nexit\n").replace('\n', "\r\n");
            let mut input = text.as_bytes();
            assert_eq!(read_codeblock(&mut input).unwrap().as_deref(), Some(code));
            assert_eq!(read_codeblock(&mut input).unwrap().as_deref(), Some("exit"));
            assert!(read_codeblock(&mut input).unwrap().is_none());
        }
    }
    #[test]
    fn incomplete_input_is_never_executed() {
        for code in [
            "if 1 {\n",
            "program define demo\ndi 1",
            "display ///",
            "/* unfinished",
        ] {
            assert_eq!(
                read_codeblock(&mut code.as_bytes()).unwrap_err().kind(),
                io::ErrorKind::UnexpectedEof
            );
        }
    }

    #[test]
    fn reject_short_block_openers_before_submitting_any_line() {
        for (input, expected) in [
            ("pr de demo", "program define"),
            ("program de demo", "program define"),
            ("program demo", "program define"),
            ("prog define demo", "program define"),
            ("captur nois program ///\n de demo", "program define"),
            ("inp x", "input"),
            ("forv i=1/2 {", "forvalues"),
            ("wh 0 {", "while"),
        ] {
            let text = format!("{input}\n display 42\nend\n");
            let mut input = text.as_bytes();
            let err = read_codeblock(&mut input).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
            assert!(err.to_string().contains(expected), "{err}");
            assert_eq!(input, b" display 42\nend\n");
        }
    }

    #[test]
    fn first_program_line_is_numbered_one_after_a_continued_header() {
        let mut state = BlockState::default();
        assert!(state.continues("program ///").unwrap());
        assert_eq!(state.prompt(), "> ");
        assert!(state.continues("define demo").unwrap());
        assert_eq!(state.prompt(), "  1. ");
        assert!(state.continues(" display 44").unwrap());
        assert_eq!(state.prompt(), "  2. ");
        assert!(!state.continues("end").unwrap());
    }
}
