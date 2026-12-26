use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};

use stata_bridge::protocol::WorkerMessage;

const CONTROL_CAPACITY: usize = 512;

/// Coordinates the single IPC writer, control reader, and runtime output producer.
#[derive(Default)]
pub(super) struct Outbox {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    control: VecDeque<WorkerMessage>,
    task: VecDeque<TaskMessage>,
    control_enqueued: u64,
    control_taken: u64,
    prefer_control: bool,
    closed: bool,
}

struct TaskMessage {
    message: WorkerMessage,
    // A final response must follow both its chunks and the control replies
    // produced before completion, including an accepted Interrupt.
    after_control: Option<u64>,
}

impl Outbox {
    /// Called only by the control reader, before it takes the task lock.
    /// When full, stop reading requests and let the stdin pipe apply backpressure.
    pub(super) fn wait_for_control_slot(&self) {
        let state = self.state.lock().unwrap();
        drop(
            self.changed
                .wait_while(state, |state| state.control.len() == CONTROL_CAPACITY)
                .unwrap(),
        );
    }

    /// Only the control reader produces control messages. It reserved a slot
    /// before handling the request, so publishing a reply cannot block.
    pub(super) fn control(&self, message: WorkerMessage) {
        let mut state = self.state.lock().unwrap();
        debug_assert!(state.control.len() < CONTROL_CAPACITY);
        state.control.push_back(message);
        state.control_enqueued += 1;
        self.changed.notify_all();
    }

    /// The runtime admits only one task until its final frame is taken by the
    /// writer. The capture's byte and fragment limits bound this lane without
    /// making the native reader wait for the host to drain the pipe.
    pub(super) fn task(&self, message: WorkerMessage, finished: bool) {
        let mut state = self.state.lock().unwrap();
        let after_control = finished.then_some(state.control_enqueued);
        state.task.push_back(TaskMessage {
            message,
            after_control,
        });
        self.changed.notify_all();
    }

    pub(super) fn close(&self) {
        self.state.lock().unwrap().closed = true;
        self.changed.notify_all();
    }

    pub(super) fn next(&self) -> Option<(WorkerMessage, bool)> {
        let mut state = self.state.lock().unwrap();
        loop {
            let task = state.task.front();
            let task_ready = task.is_some_and(|item| {
                item.after_control
                    .is_none_or(|prior| prior <= state.control_taken)
            });
            // Alternate when both lanes can progress. One blocked pipe frame
            // is unavoidable, but a backlog of output cannot starve control.
            if !state.control.is_empty() && (state.prefer_control || !task_ready) {
                let message = state.control.pop_front().unwrap();
                state.control_taken += 1;
                state.prefer_control = false;
                self.changed.notify_all();
                return Some((message, false));
            }
            if task_ready {
                let task = state.task.pop_front().unwrap();
                state.prefer_control = true;
                return Some((task.message, task.after_control.is_some()));
            }
            if state.closed {
                return None;
            }
            state = self.changed.wait(state).unwrap();
        }
    }
}
