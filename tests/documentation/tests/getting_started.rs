//! Compile the complete tutorial files verbatim and run both CLI examples.

#![allow(
    dead_code,
    reason = "Build scripts and the HTTP server are compile-only."
)]

mod cli_build {
    include!(concat!(env!("OUT_DIR"), "/cli-build.rs"));
}

mod registered_build {
    include!(concat!(env!("OUT_DIR"), "/registered-build.rs"));
}

mod server {
    include!(concat!(env!("OUT_DIR"), "/server-main.rs"));
}

mod cli {
    include!(concat!(env!("OUT_DIR"), "/cli-main.rs"));

    #[test]
    fn runs_published_example() {
        assert_eq!(
            std::process::Termination::report(main()),
            std::process::ExitCode::SUCCESS,
        );
    }
}

mod static_cli {
    include!(concat!(env!("OUT_DIR"), "/static-main.rs"));

    #[test]
    fn runs_published_example() {
        assert_eq!(
            std::process::Termination::report(main()),
            std::process::ExitCode::SUCCESS,
        );
    }
}

mod typed_static_cli {
    include!(concat!(env!("OUT_DIR"), "/typed-static-main.rs"));

    #[test]
    fn runs_published_example() {
        assert_eq!(
            std::process::Termination::report(main()),
            std::process::ExitCode::SUCCESS,
        );
    }
}
