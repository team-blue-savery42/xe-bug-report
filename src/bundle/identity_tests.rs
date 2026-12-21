// SPDX-License-Identifier: MIT
//! Unit tests for `src/bundle/identity.rs`.

use super::*;

fn context(host: &str, user: &str) -> redact::Context {
    redact::Context { hostnames: vec![host.to_owned()], user_names: vec![user.to_owned()] }
}

#[test]
fn a_finished_lookup_is_complete() {
    let resolved = from_lookup(Some(context("full", "alice")), || panic!("the fallback must not run"));
    assert!(!resolved.partial);
    assert_eq!(resolved.context, context("full", "alice"));
}

#[test]
fn a_missed_lookup_uses_the_fallback_and_is_partial() {
    let resolved = from_lookup(None, || context("lookup-free", "bob"));
    assert!(resolved.partial);
    assert_eq!(resolved.context, context("lookup-free", "bob"));
}

fn quick() -> redact::Context {
    context("full", "alice")
}

fn slow() -> redact::Context {
    std::thread::sleep(Duration::from_secs(2));
    context("full", "alice")
}

fn lookup_free() -> redact::Context {
    context("lookup-free", "bob")
}

#[test]
fn resolve_falls_back_only_when_the_lookup_misses_its_limit() {
    let resolved = resolve_identity(IDENTITY_LIMIT, quick, lookup_free);
    assert!(!resolved.partial);
    assert_eq!(resolved.context, context("full", "alice"));
    let resolved = resolve_identity(Duration::from_millis(10), slow, lookup_free);
    assert!(resolved.partial);
    assert_eq!(resolved.context, context("lookup-free", "bob"));
}
