use serde::{de::DeserializeOwned, Serialize};
use std::io::{self, BufRead, Write};

/// Write a JSON message followed by a newline.
pub fn write_message<W: Write, T: Serialize>(
    writer: &mut W,
    message: &T,
) -> io::Result<()> {
    let data = serde_json::to_vec(message)?;

    writer.write_all(&data)?;
    writer.write_all(b"\n")?;
    writer.flush()?;

    Ok(())
}

/// Read a single JSON message from a buffered reader.
///
/// Returns None when the communication channel is closed.
pub fn read_message<R: BufRead, T: DeserializeOwned>(
    reader: &mut R,
) -> io::Result<Option<T>> {
    let mut line = String::new();

    if reader.read_line(&mut line)? == 0 {
        return Ok(None);
    }

    let message = serde_json::from_str(&line)?;

    Ok(Some(message))
}
