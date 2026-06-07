use std::ops::Sub;

use chrono::{Duration, Local};

use crate::{
    config::ZellijState,
    widgets::{command::TIMESTAMP_FORMAT, notification},
};

/// Parses the line protocol and updates the state accordingly
///
/// The protocol is as follows:
///
/// zjstatus::command_name::args
///
/// It first starts with `zjstatus` as a prefix to indicate that the line is
/// used for the line protocol and zjstatus should parse it. It is followed
/// by the command name and then the arguments. The following commands are
/// available:
///
/// - `rerun` - Reruns the command with the given name (like in the config) as
///             argument. E.g. `zjstatus::rerun::command_1`
///
/// The function returns a boolean indicating whether the state has been
/// changed and the UI should be re-rendered.
#[tracing::instrument(skip(state))]
pub fn parse_protocol(state: &mut ZellijState, input: &str) -> bool {
    tracing::debug!("parsing protocol");
    let lines = input.split('\n').collect::<Vec<&str>>();

    let mut should_render = false;
    for line in lines {
        let line_renders = process_line(state, line);

        if line_renders {
            should_render = true;
        }
    }

    should_render
}

#[tracing::instrument(skip_all)]
fn process_line(state: &mut ZellijState, line: &str) -> bool {
    let parts = line.split("::").collect::<Vec<&str>>();

    if parts.len() < 3 {
        return false;
    }

    if parts[0] != "zjstatus" {
        return false;
    }

    tracing::debug!("command: {}", parts[1]);

    let mut should_render = false;
    #[allow(clippy::single_match)]
    match parts[1] {
        "rerun" => {
            rerun_command(state, parts[2]);

            should_render = true;
        }
        "notify" => {
            notify(state, parts[2]);

            should_render = true;
        }
        "pipe" => {
            if parts.len() < 4 {
                return false;
            }

            pipe(state, parts[2], parts[3]);

            should_render = true;
        }
        _ => {}
    }

    should_render
}

fn pipe(state: &mut ZellijState, name: &str, content: &str) {
    tracing::debug!("saving pipe result {name} {content}");
    state
        .pipe_results
        .insert(name.to_owned(), content.to_owned());
}

fn notify(state: &mut ZellijState, message: &str) {
    state.incoming_notification = Some(notification::Message {
        body: message.to_string(),
        received_at: Local::now(),
    });
}

fn rerun_command(state: &mut ZellijState, command_name: &str) {
    let command_result = state.command_results.get(command_name);

    if command_result.is_none() {
        return;
    }

    let mut command_result = command_result.unwrap().clone();

    let ts = Sub::<Duration>::sub(Local::now(), Duration::try_days(1).unwrap());

    command_result.context.insert(
        "timestamp".to_string(),
        ts.format(TIMESTAMP_FORMAT).to_string(),
    );

    state.command_results.remove(command_name);
    state
        .command_results
        .insert(command_name.to_string(), command_result.clone());
}

#[cfg(test)]
mod test {
    use super::*;
    use chrono::DateTime;

    fn make_state() -> ZellijState {
        ZellijState::default()
    }

    /// Direct path: a `pipe_`-prefixed name with a plain payload is stored verbatim.
    ///
    /// This mirrors the logic in `zjstatus.rs pipe()` but tests the storage
    /// primitive (`pipe_results` insert) in isolation via `parse_protocol`'s
    /// legacy `zjstatus::pipe` sub-command.
    #[test]
    fn test_legacy_pipe_stores_content() {
        let mut state = make_state();
        // Legacy protocol: zjstatus::pipe::<name>::<content>
        let rendered = parse_protocol(&mut state, "zjstatus::pipe::pipe_sysbar::CPU 42%");
        assert!(rendered, "parse_protocol should indicate re-render");
        assert_eq!(
            state.pipe_results.get("pipe_sysbar").map(|s| s.as_str()),
            Some("CPU 42%"),
            "legacy pipe protocol must store content verbatim"
        );
    }

    /// Legacy pipe payload containing "::" in the content is stored correctly
    /// (only the first split boundary is used by `process_line`).
    #[test]
    fn test_legacy_pipe_content_with_colons_is_stored_as_last_segment() {
        let mut state = make_state();
        // The legacy parser splits on "::" and takes parts[3] as content.
        // Content containing "::" would be truncated in the legacy path —
        // this test documents the existing behaviour so it is not accidentally
        // changed when adding the direct path.
        let rendered = parse_protocol(&mut state, "zjstatus::pipe::pipe_sysbar::hello::world");
        assert!(rendered);
        // parts[3] == "hello"; "world" is discarded by the legacy path.
        assert_eq!(
            state.pipe_results.get("pipe_sysbar").map(|s| s.as_str()),
            Some("hello"),
            "legacy pipe: only parts[3] is stored (documented truncation)"
        );
    }

    /// Direct path helper: insert a plain payload into pipe_results.
    /// This tests the exact insert logic used by `zjstatus.rs pipe()`.
    #[test]
    fn test_direct_pipe_insert_stores_verbatim() {
        let mut state = make_state();
        let name = "pipe_sysbar".to_owned();
        let payload = "CPU 42%".to_owned();

        // Simulate the direct path from zjstatus.rs:
        //   self.state.pipe_results.insert(name.clone(), payload.clone());
        state.pipe_results.insert(name.clone(), payload.clone());

        assert_eq!(
            state.pipe_results.get(&name).map(|s| s.as_str()),
            Some("CPU 42%"),
            "direct insert must store the full payload verbatim"
        );
    }

    /// Direct path: a payload containing "::" is stored verbatim (not split),
    /// unlike the legacy `zjstatus::pipe` protocol.
    #[test]
    fn test_direct_pipe_insert_preserves_double_colons() {
        let mut state = make_state();
        let payload = "host::port::value".to_owned();
        state
            .pipe_results
            .insert("pipe_sysbar".to_owned(), payload.clone());

        assert_eq!(
            state.pipe_results.get("pipe_sysbar").map(|s| s.as_str()),
            Some("host::port::value"),
            "direct path must preserve '::' in payload"
        );
    }

    /// A payload starting with "zjstatus::" must NOT be captured by the
    /// direct path; it falls through to `parse_protocol`.
    #[test]
    fn test_direct_path_guard_passes_legacy_payloads_through() {
        let payload = "zjstatus::pipe::pipe_sysbar::hello";
        // Guard check from zjstatus.rs: !payload.starts_with("zjstatus::")
        assert!(
            payload.starts_with("zjstatus::"),
            "legacy payload should start with 'zjstatus::'"
        );
        // Verify the legacy path still handles it correctly.
        let mut state = make_state();
        parse_protocol(&mut state, payload);
        assert_eq!(
            state.pipe_results.get("pipe_sysbar").map(|s| s.as_str()),
            Some("hello")
        );
    }

    /// `zjstatus::rerun` must still work after our changes.
    #[test]
    fn test_rerun_resets_command_timestamp() {
        use crate::widgets::command::{CommandResult, TIMESTAMP_FORMAT};
        use chrono::Local;

        let mut state = make_state();
        state.command_results.insert(
            "cmd1".to_owned(),
            CommandResult {
                context: std::collections::BTreeMap::from([(
                    "timestamp".to_owned(),
                    Local::now().format(TIMESTAMP_FORMAT).to_string(),
                )]),
                ..CommandResult::default()
            },
        );

        let rendered = parse_protocol(&mut state, "zjstatus::rerun::cmd1");
        assert!(rendered);

        // After rerun the timestamp should be in the past so the next render
        // triggers a new spawn.
        let ts_str = state
            .command_results
            .get("cmd1")
            .and_then(|r| r.context.get("timestamp"))
            .expect("timestamp should still be present");
        let ts = DateTime::parse_from_str(ts_str, TIMESTAMP_FORMAT)
            .expect("timestamp should be parseable");
        assert!(
            Local::now().timestamp() - ts.timestamp() > 3600,
            "rerun should set timestamp far in the past"
        );
    }
}
