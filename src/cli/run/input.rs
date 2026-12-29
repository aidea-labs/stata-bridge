use rustyline::{DefaultEditor, error::ReadlineError};
use stata_bridge::execution::collect_block;
use std::collections::VecDeque;
use std::io;

#[derive(Default)]
pub(super) struct Paste(VecDeque<String>);

impl Paste {
    pub(super) fn read(&mut self, editor: &mut DefaultEditor) -> io::Result<Option<String>> {
        let result = collect_block(|prompt| {
            if let Some(line) = self.0.pop_front() {
                return Ok(Some(line));
            }
            match editor.readline(prompt) {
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
