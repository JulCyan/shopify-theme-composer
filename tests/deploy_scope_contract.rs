#![cfg(unix)]

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;

use shopify_theme_composer::deploy::options::{
    FeatureSlugSource, SourceClass, derive_scoped_feature_slug_with_git, parse_deploy_arguments,
    resolve_source_scope, validate_pre_registry,
};

fn parsed(values: &[&str]) -> shopify_theme_composer::deploy::options::PreRegistryDeployOptions {
    validate_pre_registry(
        parse_deploy_arguments(values.iter().map(OsString::from).collect())
            .expect("parse deploy options"),
    )
    .expect("validate pre-registry options")
}

#[test]
fn dev_and_main_force_default_slug_without_running_derived_validation() {
    for class in ["dev", "main"] {
        for slug in ["", "default"] {
            let options = parsed(&[
                "--store=alpha-store",
                &format!("--source-class={class}"),
                &format!("--feature-slug={slug}"),
            ]);
            let scope = resolve_source_scope(&options, "alpha-store", None)
                .expect("resolve fixed source scope");
            assert_eq!(scope.feature_slug, "default");
            assert_eq!(
                scope.feature_slug_source,
                FeatureSlugSource::DefaultFeatureSlug
            );
            assert_eq!(scope.expected_source_branch, class);
            assert_eq!(scope.deploy_branch, format!("deploy/{class}/store/default"));
        }
        let invalid = parsed(&[
            "--store=alpha-store",
            &format!("--source-class={class}"),
            "--feature-slug=other",
        ]);
        assert!(resolve_source_scope(&invalid, "alpha-store", None).is_err());
    }
}

#[test]
fn derived_slug_is_wider_than_deploy_branch_and_explicit_branch_can_close_the_gap() {
    let automatic = parsed(&["--store=alpha-store", "--source-class=config"]);
    assert!(
        resolve_source_scope(&automatic, "alpha-store", Some("config/特性.一/")).is_err(),
        "wide derived slug cannot enter an automatic strict deploy branch"
    );

    let explicit_branch = parsed(&[
        "--store=alpha-store",
        "--source-class=config",
        "--deploy-branch=deploy/connector/store/neutral_slug",
    ]);
    let scope = resolve_source_scope(
        &explicit_branch,
        "alpha-store",
        Some("\u{205f}config/特性.一/\u{3000}"),
    )
    .expect("explicit strict branch accepts wider source slug");
    assert_eq!(scope.source_class, SourceClass::Config);
    assert_eq!(scope.feature_slug, "特性.一");
    assert_eq!(scope.feature_slug_source, FeatureSlugSource::SourceBranch);
    assert_eq!(scope.expected_source_branch, "config/特性.一");
    assert_eq!(scope.deploy_branch, "deploy/connector/store/neutral_slug");
}

#[test]
fn explicit_slug_skips_derived_grammar_but_branch_store_code_and_segments_stay_strict() {
    let options = parsed(&[
        "--store=alpha-store",
        "--source-class=release",
        "--feature-slug=显式.slug",
        "--deploy-branch=deploy/other/store/release_slug",
    ]);
    let scope = resolve_source_scope(&options, "alpha-store", None)
        .expect("explicit source slug does not use derived validator");
    assert_eq!(scope.feature_slug, "显式.slug");
    assert_eq!(
        scope.feature_slug_source,
        FeatureSlugSource::ExplicitFeatureSlug
    );
    assert_eq!(scope.expected_source_branch, "release/显式.slug");

    for invalid in [
        "deploy/other/wrong/release_slug",
        "deploy/other/store/with.dot",
        "deploy/other/store/with space",
        "deploy/other/store/extra/segment",
        "other/other/store/release_slug",
    ] {
        let candidate = parsed(&[
            "--store=alpha-store",
            "--source-class=release",
            "--feature-slug=explicit",
            &format!("--deploy-branch={invalid}"),
        ]);
        assert!(
            resolve_source_scope(&candidate, "alpha-store", None).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn derived_slug_rejects_only_the_frozen_unsafe_set() {
    let options = parsed(&[
        "--store=alpha-store",
        "--source-class=config",
        "--deploy-branch=deploy/other/store/safe",
    ]);
    for invalid in [
        "config/",
        "config/.",
        "config/..",
        "config/has space",
        "config/has:colon",
        "config/has[bracket",
        "release/safe",
    ] {
        assert!(
            resolve_source_scope(&options, "alpha-store", Some(invalid)).is_err(),
            "{invalid}"
        );
    }
    for valid in ["config/has\ttab", "config/has.dot", "config/特性"] {
        let scope = resolve_source_scope(&options, "alpha-store", Some(valid))
            .expect("wide derived source slug");
        assert_eq!(scope.feature_slug, &valid["config/".len()..]);
    }
}

#[test]
fn preliminary_branch_child_uses_exact_argv_null_stdin_and_unicode_trim() {
    let fixture = tempfile::tempdir().expect("create fake Git fixture");
    let git = fixture.path().join("git");
    fs::write(
        &git,
        r#"#!/bin/sh
set -u
fixture_dir=${0%/*}
if IFS= read -r ignored; then stdin=data; else stdin=eof; fi
printf '%s\t%s\t%s\t%s\n' "$1" "$3" "${4-}" "$stdin" >> "$fixture_dir/log"
printf '\342\201\237config/feature.slug/\343\200\200\n'
printf '%s\n' 'tainted-preliminary-output' >&2
"#,
    )
    .expect("write fake Git");
    fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).expect("chmod fake Git");
    fs::write(fixture.path().join("log"), b"").expect("create fake log");

    let slug = derive_scoped_feature_slug_with_git(fixture.path(), SourceClass::Config, &git)
        .expect("derive scoped slug");

    assert_eq!(slug, "feature.slug");
    assert_eq!(
        fs::read_to_string(fixture.path().join("log")).expect("read fake log"),
        "-C\tbranch\t--show-current\teof\n"
    );
}
