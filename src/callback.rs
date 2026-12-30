//! Callback plumbing shared by every native that queues work.

use samp::amx::Amx;
use samp::args::Args;
use samp::callback::Callback;

use std::time::Duration;

use samp::throttle::Throttle;

use crate::logger::Logger;

/// `" (N more since the last report)"`, or nothing when none were held back.
pub fn suppressed_tail(suppressed: u64) -> String {
    if suppressed == 0 {
        String::new()
    } else {
        format!(" ({suppressed} more since the last report)")
    }
}

/// Fires the `OnQueryError` forward in every script that defines it.
///
/// The order is the forward's:
/// `OnQueryError(errorid, const error[], const callback[], const query[], connId)`.
pub fn fire_on_query_error(
    error_id: i32,
    error_msg: &str,
    callback: &str,
    query: &str,
    conn_id: i32,
) {
    samp::amx::broadcast(
        "OnQueryError",
        (error_id, error_msg, callback, query, conn_id),
    );
}

/// Calls `callback`, reporting what the server would print for its own call.
///
/// An AMX error inside the public - a stack overflow, an array index out of
/// bounds - comes back from `amx_Exec` to whoever called it. For a callback
/// that is the plugin, and dropping the error made a crashing callback look
/// like one that was never called.
pub fn invoke(callback: &Callback) {
    if let Some(Err(error)) = callback.invoke() {
        Logger::error(&format!(
            "Run time error in callback {}: {error}",
            callback.name()
        ));
    }
}

/// The callback a native was asked to call: `name`, the arguments `format`
/// describes starting at argument `start`, and the script that called the
/// native, which is the one it will be called in.
///
/// Lenient on purpose, as the plugin always was: a specifier other than `d`,
/// `i`, `f` or `s` is skipped, and a missing argument reads as `0` or an empty
/// string - refusing them would turn a typo that used to work into a query
/// that no longer runs. Both are reported, at most once a second.
pub fn capture(amx: &Amx, args: &mut Args, name: String, format: &str, start: usize) -> Callback {
    args.seek(start);
    let (callback, issues) = Callback::capture_lenient(amx, args, name, format);
    if !issues.is_empty() {
        static REPORTED: Throttle = Throttle::new(Duration::from_secs(1));
        if let Some(suppressed) = REPORTED.check() {
            Logger::warn(&format!(
                "callback '{}' format \"{format}\": {issues}{}",
                callback.name(),
                suppressed_tail(suppressed)
            ));
        }
    }
    callback
}
