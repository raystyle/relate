//! Entry-point unit tests (moved out of main.rs to keep both under the
//! repo's 1k-line file budget).

mod default_mode_tests {
    use crate::{default_mode, Mode};

    /// The ADR-0426 decision table: a terminal is a human's (the table,
    /// whatever the agent mode — the flag never rewrites the human view);
    /// a pipe is JSONL for human pipelines (ADR-0107) and `toon` when
    /// agent ergonomics are in effect (ADR-0407's ladder).
    #[test]
    fn terminal_defaults_to_table_pipe_to_jsonl_and_agent_pipe_to_toon() {
        assert_eq!(default_mode(true, false), Mode::Table);
        assert_eq!(default_mode(true, true), Mode::Table);
        assert_eq!(default_mode(false, false), Mode::Jsonl);
        assert_eq!(default_mode(false, true), Mode::Toon);
    }
}

mod classify_session_tests {
    use crate::classify_session;
    use crate::flags::SessionInput;
    use crate::session::Session;

    #[test]
    fn bare_tty_opens_the_shell_and_bare_pipe_prints_help() {
        let stmt = SessionInput::Statement("RETURN 1".to_string());
        for tty in [false, true] {
            assert!(matches!(
                classify_session(&stmt, tty),
                Some(Session::Oneshot("RETURN 1"))
            ));
        }
        assert!(matches!(
            classify_session(&SessionInput::ExplicitQuery, true),
            Some(Session::Repl)
        ));
        assert!(matches!(
            classify_session(&SessionInput::ExplicitQuery, false),
            Some(Session::Stdin)
        ));
        assert!(matches!(
            classify_session(&SessionInput::Bare, true),
            Some(Session::Repl)
        ));
        assert!(classify_session(&SessionInput::Bare, false).is_none());
    }
}
