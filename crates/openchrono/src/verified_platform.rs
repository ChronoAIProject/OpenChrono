//! Supported host platforms and top-level CLI subcommand routing.
#![allow(unexpected_cfgs)]
use vstd::prelude::*;

verus! {

pub open spec fn supported_platform_spec(os: Seq<char>, arch: Seq<char>) -> bool {
    (os == "linux"@ && arch == "x86_64"@) || (os == "macos"@ && arch == "aarch64"@)
}

pub fn is_supported_platform(os: &str, arch: &str) -> (supported: bool)
    ensures
        supported == supported_platform_spec(os@, arch@),
{
    (os == "linux" && arch == "x86_64") || (os == "macos" && arch == "aarch64")
}

pub open spec fn matching_release_build_spec(
    github_ref_matches_tag: bool,
    crate_tree_nonempty: bool,
    crate_tree_matches_tag_tree: bool,
    crate_worktree_clean: bool,
) -> bool {
    (github_ref_matches_tag || (crate_tree_nonempty && crate_tree_matches_tag_tree))
        && crate_worktree_clean
}

pub fn is_matching_release_build(
    github_ref_matches_tag: bool,
    crate_tree_nonempty: bool,
    crate_tree_matches_tag_tree: bool,
    crate_worktree_clean: bool,
) -> (exact: bool)
    ensures
        exact == matching_release_build_spec(
            github_ref_matches_tag,
            crate_tree_nonempty,
            crate_tree_matches_tag_tree,
            crate_worktree_clean,
        ),
{
    (github_ref_matches_tag || (crate_tree_nonempty && crate_tree_matches_tag_tree))
        && crate_worktree_clean
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandRoute {
    Version,
    Help,
    Gates,
    Logs,
    Plan,
    Check,
    Verus,
    Rehearse,
    Kit,
    Ci,
    FrontendScan,
    Unknown,
}

pub open spec fn route_spec(arg: Option<&str>) -> CommandRoute {
    match arg {
        None => CommandRoute::Help,
        Some(s) => {
            if s@ == "--version"@ || s@ == "-V"@ || s@ == "version"@ {
                CommandRoute::Version
            } else if s@ == "--help"@ || s@ == "-h"@ || s@ == "help"@ {
                CommandRoute::Help
            } else if s@ == "gates"@ {
                CommandRoute::Gates
            } else if s@ == "logs"@ {
                CommandRoute::Logs
            } else if s@ == "plan"@ {
                CommandRoute::Plan
            } else if s@ == "check"@ {
                CommandRoute::Check
            } else if s@ == "verus"@ {
                CommandRoute::Verus
            } else if s@ == "rehearse"@ {
                CommandRoute::Rehearse
            } else if s@ == "kit"@ {
                CommandRoute::Kit
            } else if s@ == "ci"@ {
                CommandRoute::Ci
            } else if s@ == "frontend-scan"@ {
                CommandRoute::FrontendScan
            } else {
                CommandRoute::Unknown
            }
        }
    }
}

pub fn classify_top_command(arg: Option<&str>) -> (route: CommandRoute)
    ensures
        route == route_spec(arg),
{
    match arg {
        None => CommandRoute::Help,
        Some(s) => {
            if s == "--version" || s == "-V" || s == "version" {
                CommandRoute::Version
            } else if s == "--help" || s == "-h" || s == "help" {
                CommandRoute::Help
            } else if s == "gates" {
                CommandRoute::Gates
            } else if s == "logs" {
                CommandRoute::Logs
            } else if s == "plan" {
                CommandRoute::Plan
            } else if s == "check" {
                CommandRoute::Check
            } else if s == "verus" {
                CommandRoute::Verus
            } else if s == "rehearse" {
                CommandRoute::Rehearse
            } else if s == "kit" {
                CommandRoute::Kit
            } else if s == "ci" {
                CommandRoute::Ci
            } else if s == "frontend-scan" {
                CommandRoute::FrontendScan
            } else {
                CommandRoute::Unknown
            }
        }
    }
}

} // verus!
