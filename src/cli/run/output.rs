use super::{Active, History, Result};
use stata_bridge::{StataError, StataSession, StataTask, ipc::MAX_IPC_FRAME_BYTES};
use std::{
    io::{self, Write},
    sync::Mutex,
};
use tempfile::NamedTempFile;

// include runs in the current local macro scope. Retain the private file
// until execution completes, but only journal the user's original text.
fn prepare(code: &str) -> Result<(String, Option<NamedTempFile>)> {
    if !code.contains(['\n', '\r']) && code.len() <= (MAX_IPC_FRAME_BYTES - 1024) / 6 {
        return Ok((code.into(), None));
    }
    let mut file = tempfile::Builder::new()
        .prefix("sb-")
        .suffix(".do")
        .tempfile()?;
    writeln!(file, "{code}")?;
    let path = file
        .path()
        .to_str()
        .filter(|p| !p.contains(['"', '`', '$', '\r', '\n']))
        .ok_or("Invalid temporary directory for Stata include")?;
    Ok((format!("include \"{path}\""), Some(file)))
}

fn wait<T>(
    task: &StataTask,
    mut read: impl FnMut() -> std::result::Result<T, StataError>,
) -> std::result::Result<T, StataError> {
    loop {
        match read() {
            Err(StataError::Timeout(_)) if !task.has_terminal_error() => continue,
            other => return other,
        }
    }
}

// Remove only a verified echo of this block and the trailing include prompt.
// A stream chunk can end anywhere, even inside a prompt.
struct Include {
    echo: Option<String>,
    pending: String,
}

impl Include {
    fn new(code: &str) -> Self {
        use std::fmt::Write;
        let mut echo = String::new();
        let mut state = super::input::BlockState::default();
        echo.push('\n');
        for line in code.lines() {
            let _ = writeln!(echo, "{}{line}", state.prompt());
            let _ = state.continues(line);
        }
        Self {
            echo: Some(echo),
            pending: String::new(),
        }
    }
    fn push(&mut self, text: &str) -> String {
        self.pending.push_str(text);
        if let Some(echo) = &self.echo {
            if self.pending.len() < echo.len() && echo.starts_with(&self.pending) {
                return String::new();
            }
            if self.pending.starts_with(echo) {
                self.pending.drain(..echo.len());
            }
            self.echo = None;
        }
        let keep = ["\n. ", "\n.", "\n"]
            .into_iter()
            .find(|s| self.pending.ends_with(s))
            .unwrap_or("");
        self.pending
            .drain(..self.pending.len() - keep.len())
            .collect()
    }
    fn finish(self) -> String {
        if self.pending == "\n. " {
            String::new()
        } else {
            self.pending
        }
    }
}

pub(super) fn execute(
    session: &mut StataSession,
    history: &mut History,
    active: &Mutex<Active>,
    code: &str,
) -> Result<i32> {
    let (command, source) = prepare(code)?;
    let (task, mut stream) = {
        let mut current = active.lock().unwrap();
        let submitted = if session.supports_journal_streaming() {
            let (task, output) = session.execute_journaled(command)?;
            (task, Some(output))
        } else if session.supports_streaming() {
            let (task, output) = session.execute_streaming(command)?;
            (task, Some(output))
        } else {
            (session.execute_async(command)?, None)
        };
        current.task = Some(submitted.0.clone());
        submitted
    };
    let mut stdout = io::stdout().lock();
    let mut filter = source.as_ref().map(|_| Include::new(code));
    let mut emit = |text: &str| -> Result<()> {
        if !text.is_empty() {
            history.append("text", text)?;
            stdout.write_all(text.as_bytes())?;
            stdout.flush()?;
        }
        Ok(())
    };
    let mut forward = |chunk: String| -> Result<()> {
        if let Some(filter) = filter.as_mut() {
            emit(&filter.push(&chunk))
        } else {
            emit(&chunk)
        }
    };
    if let Some(output) = &mut stream {
        while let Some(chunk) = wait(&task, || output.next_chunk())? {
            forward(chunk.output)?;
        }
    }
    let result = wait(&task, || task.wait())?;
    if stream.is_none() {
        forward(result.output)?
    }
    if let Some(filter) = filter {
        emit(&filter.finish())?
    }
    Ok(result.return_code)
}

#[cfg(test)]
mod tests {
    use super::Include;
    #[test]
    fn remove_only_matching_echo_across_arbitrary_splits() {
        for (code, stream, expected) in [
            ("di ///\n 1", "\n. di ///\n>  1\n1\n\n. ", "1\n"),
            (
                "if 1 {\ndi 2\n}",
                "\n. if 1 {\n  2. di 2\n  3. }\n2\n\n. ",
                "2\n",
            ),
            (
                "program define demo\nend",
                "\n. program define demo\n  1. end\n\n. ",
                "",
            ),
            ("if 1 {\n}", "\n. if 2 {\n中文\n\n. ", "\n. if 2 {\n中文\n"),
        ] {
            for (n, _) in stream.char_indices() {
                let mut filter = Include::new(code);
                assert_eq!(
                    filter.push(&stream[..n]) + &filter.push(&stream[n..]) + &filter.finish(),
                    expected
                );
            }
        }
    }
}
