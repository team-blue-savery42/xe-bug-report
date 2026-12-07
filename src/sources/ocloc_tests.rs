// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/ocloc.rs`.

use super::*;

fn exited(code: i32, output: &str) -> ChildResult {
    ChildResult {
        outcome: ChildOutcome::Exited(code),
        output: output.as_bytes().to_vec(),
        truncated: false,
        elapsed: Duration::ZERO,
    }
}

fn outcome(outcome: ChildOutcome) -> ChildResult {
    ChildResult { outcome, ..exited(0, "") }
}

#[test]
fn the_ocloc_version_or_why_there_is_none() {
    assert_eq!(format_version(&exited(0, "26.35.39758\n")), "ocloc --version:\n  26.35.39758\n");
    assert_eq!(format_version(&outcome(ChildOutcome::NotFound)), "ocloc --version: ocloc not installed\n");
    assert_eq!(format_version(&exited(2, "bad\n")), "ocloc --version: exit code 2\n  bad\n");
    assert!(format_version(&outcome(ChildOutcome::TimedOut)).contains("did not finish within 10 s"));
    assert!(
        format_version(&outcome(ChildOutcome::SpawnFailed("denied".into())))
            .contains("could not start: denied")
    );
}

#[test]
fn ocloc_queries_show_the_answer_an_empty_answer_or_the_reason() {
    let text = format_queries(&[
        ("OCL_DRIVER_VERSION", Ok("26.40.40196\0".to_owned())),
        ("IGC_REVISION", Ok("\0".to_owned())),
        ("NEO_REVISION", Err("exit code 1".to_owned())),
    ]);
    assert_eq!(
        text,
        "\nocloc query (the build's own record of its release and revisions):\n  OCL_DRIVER_VERSION: 26.40.40196\n  \
         IGC_REVISION: (empty: this build did not record it)\n  NEO_REVISION: exit code 1\n"
    );
}

#[test]
fn the_report_names_every_query_and_fits_its_time() {
    assert_eq!(via(), "ocloc --version; ocloc query OCL_DRIVER_VERSION, NEO_REVISION, IGC_REVISION");
    let calls = u32::try_from(QUERIES.len() + 1).unwrap();
    assert!(CHILD_TIMEOUT * calls < REPORT_TIMEOUT);
}
