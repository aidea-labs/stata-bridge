use super::{ExecutionError, History, Result, RunOutput};
use crate::{StataError, StataOutput, StataSession, StataTask, ipc::MAX_IPC_FRAME_BYTES};
use std::io::Write;
use tempfile::NamedTempFile;

// include runs in the current local macro scope. Retain the private file
// until execution completes, but only journal the user's original text.
pub(super) fn prepare(code: &str) -> Result<(String, Option<NamedTempFile>)> {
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
        Self {
            echo: Some(format!("\n{}", super::input::command_transcript(code))),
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

pub(super) fn submit(
    session: &mut StataSession,
    command: String,
) -> Result<(StataTask, Option<StataOutput>)> {
    if session.supports_journal_streaming() {
        let (task, stream) = session.execute_journaled(command)?;
        Ok((task, Some(stream)))
    } else if session.supports_streaming() {
        let (task, stream) = session.execute_streaming(command)?;
        Ok((task, Some(stream)))
    } else {
        Ok((session.execute_async(command)?, None))
    }
}

pub(super) struct RelayResult {
    pub return_code: i32,
    pub sink_error: Option<std::io::Error>,
    pub history_error: Option<ExecutionError>,
}

pub(super) fn relay(
    history: &mut History,
    run_id: u64,
    code: &str,
    via_include: bool,
    task: StataTask,
    mut stream: Option<StataOutput>,
    mut on_output: impl FnMut(RunOutput<'_>) -> std::io::Result<()>,
) -> Result<RelayResult> {
    // A failed output consumer must not hide the worker's final return code.
    // Keep draining and delivering to the other consumer until the task ends.
    let mut sink_error = None;
    let mut history_error = None;
    let mut sequence = history.next_sequence();
    let mut filter = via_include.then(|| Include::new(code));
    let mut emit = |text: &str| {
        if !text.is_empty() {
            if history_error.is_none() {
                history_error = history.append("text", text).err();
            }
            if sink_error.is_none() {
                sink_error = on_output(RunOutput {
                    run_id,
                    sequence,
                    text,
                })
                .err();
            }
            sequence += 1;
        }
    };
    let mut forward = |chunk: String| {
        if let Some(filter) = filter.as_mut() {
            emit(&filter.push(&chunk))
        } else {
            emit(&chunk)
        }
    };
    if let Some(output) = &mut stream {
        while let Some(chunk) = wait(&task, || output.next_chunk())? {
            forward(chunk.output);
        }
    }
    let result = wait(&task, || task.wait())?;
    if stream.is_none() {
        forward(result.output);
    }
    if let Some(filter) = filter {
        emit(&filter.finish());
    }
    Ok(RelayResult {
        return_code: result.return_code,
        sink_error,
        history_error,
    })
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
