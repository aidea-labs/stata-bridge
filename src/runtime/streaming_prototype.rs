//! The mock has an explicitly synchronized, draining output buffer.
//! These tests exercise Bridge's reader without loading the Stata library.

use std::cell::RefCell;
use std::ffi::{CString, c_char};
use std::io;
use std::sync::{Mutex, MutexGuard, mpsc};
use std::thread;
use std::time::Duration;

use super::{StataResult, run_streaming_capture};
use crate::protocol::MAX_STREAM_BYTES;

const TIMEOUT: Duration = Duration::from_secs(8);
static SESSION: Mutex<()> = Mutex::new(());
static PENDING_OUTPUT: Mutex<Vec<u8>> = Mutex::new(Vec::new());

thread_local! {
    static LAST_READ: RefCell<CString> = RefCell::new(CString::default());
}

unsafe extern "C" fn read_mock_output() -> *mut c_char {
    let bytes = std::mem::take(&mut *PENDING_OUTPUT.lock().unwrap());
    LAST_READ.with(|slot| {
        let mut value = slot.borrow_mut();
        *value = CString::new(bytes).expect("mock output must not contain NUL bytes");
        value.as_ptr().cast_mut()
    })
}

struct MockSession {
    _guard: MutexGuard<'static, ()>,
    rows: usize,
}

impl MockSession {
    fn new() -> Self {
        Self {
            _guard: SESSION.lock().unwrap(),
            rows: 3,
        }
    }

    fn write(&self, bytes: impl AsRef<[u8]>) {
        PENDING_OUTPUT
            .lock()
            .unwrap()
            .extend_from_slice(bytes.as_ref());
    }

    fn execute(
        &mut self,
        on_output: impl FnMut(&str) -> io::Result<()> + Send,
        run: impl FnOnce(&mut Self) -> io::Result<i32>,
    ) -> io::Result<StataResult> {
        PENDING_OUTPUT.lock().unwrap().clear();
        run_streaming_capture(read_mock_output, on_output, false, |start| {
            start.send(()).map_err(io::Error::other)?;
            run(self)
        })
    }
}

#[test]
fn delivers_unicode_before_completion_and_keeps_all_12500_rows() {
    let (output, chunks) = mpsc::channel();
    let (continue_character, wait_for_prefix) = mpsc::channel();
    let (release, wait_for_marker) = mpsc::channel();
    let burst: String = (1..=12_500)
        .map(|row| format!("{row:05}|{}|同一行同一行\n", "x".repeat(185)))
        .collect();
    assert!(burst.len() > 2 * 1024 * 1024);

    thread::scope(|scope| {
        let burst = &burst;
        let worker = scope.spawn(move || {
            let mut session = MockSession::new();
            session.execute(
                move |chunk| output.send(chunk.to_owned()).map_err(io::Error::other),
                |session| {
                    session.write("第一段 ");
                    session.write(&"🧪".as_bytes()[..2]);
                    wait_for_prefix
                        .recv_timeout(TIMEOUT)
                        .map_err(io::Error::other)?;
                    session.write(&"🧪\n".as_bytes()[2..]);
                    wait_for_marker
                        .recv_timeout(TIMEOUT)
                        .map_err(io::Error::other)?;
                    session.write(burst);
                    session.write("第二段 完成\n");
                    Ok(0)
                },
            )
        });

        // Neither fragment can arrive after the command returns because the
        // simulated command waits for the controller to acknowledge each.
        let prefix = chunks.recv_timeout(TIMEOUT).unwrap();
        assert_eq!(prefix, "第一段 ");
        continue_character.send(()).unwrap();
        let marker = chunks.recv_timeout(TIMEOUT).unwrap();
        assert_eq!(marker, "🧪\n");
        release.send(()).unwrap();

        let result = worker.join().unwrap().unwrap();
        let remaining: String = chunks.into_iter().collect();
        let transcript = prefix + &marker + &remaining;
        assert_eq!(result.return_code, 0);
        assert_eq!(transcript, format!("第一段 🧪\n{burst}第二段 完成\n"));
        assert_eq!(result.output, transcript);
    });
}

#[test]
fn simulated_break_and_stata_error_leave_session_usable() {
    let (started, waiting) = mpsc::channel();
    let (interrupt, interrupted) = mpsc::channel();

    thread::scope(|scope| {
        let worker = scope.spawn(move || {
            let mut session = MockSession::new();
            let broken = session
                .execute(
                    |chunk| started.send(chunk.to_owned()).map_err(io::Error::other),
                    |session| {
                        session.write("等待中断\n");
                        interrupted
                            .recv_timeout(TIMEOUT)
                            .map_err(io::Error::other)?;
                        session.write("已中断\n");
                        Ok(1)
                    },
                )
                .unwrap();
            assert_eq!(broken.return_code, 1);
            assert_eq!(broken.output, "等待中断\n已中断\n");

            let failed = session
                .execute(
                    |_| Ok(()),
                    |session| {
                        session.write("r(459);\n");
                        Ok(459)
                    },
                )
                .unwrap();
            assert_eq!(failed.return_code, 459);
            assert_eq!(failed.output, "r(459);\n");

            let recovered = session
                .execute(
                    |_| Ok(()),
                    |session| {
                        session.write(format!("{} rows remain\n", session.rows));
                        Ok(0)
                    },
                )
                .unwrap();
            assert_eq!(recovered.return_code, 0);
            assert_eq!(recovered.output, "3 rows remain\n");
        });

        assert_eq!(waiting.recv_timeout(TIMEOUT).unwrap(), "等待中断\n");
        interrupt.send(()).unwrap();
        worker.join().unwrap();
    });
}

#[test]
fn capture_limit_rejects_a_burst_and_the_next_command_can_run() {
    let mut session = MockSession::new();
    let error = session
        .execute(
            |_| Ok(()),
            |session| {
                session.write(vec![b'x'; MAX_STREAM_BYTES + 1]);
                Ok(0)
            },
        )
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);

    let empty = session
        .execute(|_| panic!("unexpected output"), |_| Ok(0))
        .unwrap();
    assert_eq!(empty.return_code, 0);
    assert!(empty.output.is_empty());
}
