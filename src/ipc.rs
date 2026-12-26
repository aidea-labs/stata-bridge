use serde::{Serialize, de::DeserializeOwned};
use std::io::{self, BufRead, Write};

/// Maximum encoded JSON frame size, excluding its terminating newline.
///
/// This accommodates an 8 MiB streaming transcript even if every byte needs
/// six JSON bytes, and leaves room for the envelope and existing sync output.
pub const MAX_IPC_FRAME_BYTES: usize = 64 * 1024 * 1024;

/// Write a JSON message followed by a newline.
pub fn write_message<W: Write, T: Serialize>(writer: &mut W, message: &T) -> io::Result<()> {
    let data = serde_json::to_vec(message)?;
    if data.len() > MAX_IPC_FRAME_BYTES {
        return Err(oversized_frame());
    }
    writer.write_all(&data)?;
    writer.write_all(b"\n")?;
    writer.flush()
}

/// Read a bounded JSON Lines message. An incomplete or oversized frame makes
/// the connection unusable. Returns None on clean EOF between frames.
pub fn read_message<R: BufRead, T: DeserializeOwned>(reader: &mut R) -> io::Result<Option<T>> {
    let mut frame = Vec::new();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return end_of_input(&frame);
        }
        let (consumed, complete) = append_frame(&mut frame, available)?;
        reader.consume(consumed);
        if complete {
            return decode_frame(&frame).map(Some);
        }
    }
}

pub(crate) fn append_frame(frame: &mut Vec<u8>, available: &[u8]) -> io::Result<(usize, bool)> {
    let newline = available.iter().position(|&byte| byte == b'\n');
    let count = newline.unwrap_or(available.len());
    if count > MAX_IPC_FRAME_BYTES - frame.len() {
        return Err(oversized_frame());
    }
    if count > frame.capacity() - frame.len() && frame.capacity() > MAX_IPC_FRAME_BYTES / 2 {
        // Avoid Vec's geometric growth allocating a capacity above the ceiling.
        frame
            .try_reserve_exact(MAX_IPC_FRAME_BYTES - frame.len())
            .map_err(io::Error::other)?;
    }
    frame.extend_from_slice(&available[..count]);
    Ok((count + usize::from(newline.is_some()), newline.is_some()))
}

pub(crate) fn end_of_input<T>(partial: &[u8]) -> io::Result<Option<T>> {
    if partial.is_empty() {
        Ok(None)
    } else {
        Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "IPC closed mid-frame",
        ))
    }
}

pub(crate) fn decode_frame<T: DeserializeOwned>(frame: &[u8]) -> io::Result<T> {
    serde_json::from_slice(frame).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn oversized_frame() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "JSON Lines frame exceeds 64 MiB",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufReader, Read};

    #[test]
    fn oversized_unterminated_frame_stops_at_the_limit() {
        let size = MAX_IPC_FRAME_BYTES as u64;
        let mut reader = BufReader::new(io::repeat(b'x').take(size * 2));
        let result = read_message::<_, serde_json::Value>(&mut reader);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
        // The next buffer was inspected, but the rest of the line was never read.
        assert!(reader.get_ref().limit() >= size - reader.capacity() as u64);
    }

    #[test]
    fn newline_does_not_count_against_the_limit() {
        let mut frame = vec![b'x'; MAX_IPC_FRAME_BYTES];
        assert_eq!(append_frame(&mut frame, b"\nnext").unwrap(), (1, true));
        assert!(append_frame(&mut frame, b"x\n").is_err());
        assert_eq!(frame.len(), MAX_IPC_FRAME_BYTES);
    }
}
