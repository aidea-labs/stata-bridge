use rustyline::{DefaultEditor, error::ReadlineError};
use std::collections::VecDeque;
use std::io::{self, BufRead};

#[derive(Default)]
pub(super) struct Paste(VecDeque<String>);

impl Paste {
    pub(super) fn read(&mut self, editor: &mut DefaultEditor) -> io::Result<Option<String>> {
        collect_block(|state| {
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
        })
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
        if !state.continues(&line) {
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
    compound_quotes: usize,
    braces: usize,
    until_end: bool,
    semicolon: bool,
    in_comment: bool,
}

impl BlockState {
    pub(super) fn prompt(&self) -> String {
        if self.lines == 0 {
            ". ".into()
        } else if self.continuation {
            "> ".into()
        } else {
            let n = if self.until_end {
                self.lines
            } else {
                self.lines + 1
            };
            format!("{n:3}. ")
        }
    }

    pub(super) fn continues(&mut self, line: &str) -> bool {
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

        let code = code.trim();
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
            let mut words = code.split_whitespace().skip_while(|s| {
                matches!(
                    s.trim_end_matches(':'),
                    "quietly" | "qui" | "capture" | "cap" | "noisily" | "noi"
                )
            });
            self.until_end = match words.next() {
                Some("program" | "prog") => {
                    !matches!(words.next(), Some("dir" | "list" | "drop") | None)
                }
                Some("input") => true,
                Some("mata" | "mata:" | "python" | "python:") => words.next().is_none(),
                _ => false,
            };
        }
        self.continuation = continuation;
        self.braces > 0 || self.until_end || self.semicolon || self.in_comment || continuation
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
}
