//! Formal verification of local check adjudication, Chrono Harness report and
//! process receipts, CI authority and checkout admission, clean worktree artifact
//! allowances, Git object IDs, Verus JSON outcomes, digest-pinned GHCR rehearsal
//! image references, Docker Compose isolation models, and plugin bundle rules.
#![allow(unexpected_cfgs)]
use vstd::prelude::*;

verus! {

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalCheckVerdict {
    Passed,
    UnverifiedEmptySelection,
    UnverifiedNoChanges,
    Failed,
}

pub fn is_strict_zero_i64(is_integer: bool, value: Option<i64>) -> (ok: bool)
    ensures
        ok == (is_integer && value == Some(0i64)),
{
    match value {
        Some(v) => is_integer && v == 0,
        None => false,
    }
}

pub fn is_process_receipt_passing(
    exit_code_zero: bool,
    no_failure: bool,
    no_exit_signal: bool,
    owned_work_joined: bool,
    stdout_complete: bool,
    stderr_complete: bool,
    digests_match: bool,
) -> (ok: bool)
    ensures
        ok == (exit_code_zero
            && no_failure
            && no_exit_signal
            && owned_work_joined
            && stdout_complete
            && stderr_complete
            && digests_match),
{
    exit_code_zero
        && no_failure
        && no_exit_signal
        && owned_work_joined
        && stdout_complete
        && stderr_complete
        && digests_match
}

pub open spec fn is_lower_hex_spec(b: u8) -> bool {
    (48u8 <= b && b <= 57u8) || (97u8 <= b && b <= 102u8)
}

pub open spec fn valid_git_oid_bytes_spec(s: Seq<u8>) -> bool {
    (s.len() == 40 || s.len() == 64)
        && (forall|i: int| 0 <= i < s.len() ==> is_lower_hex_spec(#[trigger] s[i]))
}

pub fn is_git_commit_oid_bytes(bytes: &[u8]) -> (ok: bool)
    ensures
        ok == valid_git_oid_bytes_spec(bytes@),
{
    if bytes.len() != 40 && bytes.len() != 64 {
        return false;
    }
    let mut i: usize = 0;
    while i < bytes.len()
        invariant
            0 <= i <= bytes.len(),
            bytes.len() == 40 || bytes.len() == 64,
            forall|j: int| 0 <= j < i ==> is_lower_hex_spec(#[trigger] bytes@[j]),
        decreases bytes.len() - i,
    {
        let b = bytes[i];
        let hex_ok = (48u8 <= b && b <= 57u8) || (97u8 <= b && b <= 102u8);
        if !hex_ok {
            proof {
                assert(!is_lower_hex_spec(bytes@[i as int]));
            }
            return false;
        }
        i = i + 1;
    }
    true
}

/// Validates a lowercase hexadecimal SHA-1 (40 chars) or SHA-256 (64 chars) Git object ID.
pub fn is_git_commit_oid(oid: &str) -> (ok: bool)
    ensures
        ok == valid_git_oid_bytes_spec(vstd::utf8::encode_utf8(oid@)),
{
    is_git_commit_oid_bytes(oid.as_bytes())
}

pub open spec fn slice_eq_spec(a: Seq<u8>, b: Seq<u8>) -> bool {
    a.len() == b.len() && (forall|i: int| 0 <= i < a.len() ==> a[i] == b[i])
}

pub open spec fn slice_starts_with_spec(a: Seq<u8>, prefix: Seq<u8>) -> bool {
    prefix.len() <= a.len() && (forall|i: int| 0 <= i < prefix.len() ==> a[i] == prefix[i])
}

fn bytes_eq_check(a: &[u8], b: &[u8]) -> (eq: bool)
    ensures
        eq == (a@ == b@),
{
    if a.len() != b.len() {
        return false;
    }
    let mut i: usize = 0;
    while i < a.len()
        invariant
            0 <= i <= a.len(),
            a.len() == b.len(),
            forall|j: int| 0 <= j < i ==> a@[j] == b@[j],
        decreases a.len() - i,
    {
        if a[i] != b[i] {
            return false;
        }
        i = i + 1;
    }
    assert(a@ =~= b@);
    true
}

fn bytes_starts_with_check(a: &[u8], prefix: &[u8]) -> (ok: bool)
    ensures
        ok == slice_starts_with_spec(a@, prefix@),
{
    if prefix.len() > a.len() {
        return false;
    }
    let mut i: usize = 0;
    while i < prefix.len()
        invariant
            0 <= i <= prefix.len(),
            prefix.len() <= a.len(),
            forall|j: int| 0 <= j < i ==> a@[j] == prefix@[j],
        decreases prefix.len() - i,
    {
        if a[i] != prefix[i] {
            return false;
        }
        i = i + 1;
    }
    true
}

pub open spec fn porcelain_record_allowed_spec(
    rec: Seq<u8>,
    exact_allow: Seq<&str>,
    dir_prefixes: Seq<&str>,
) -> bool {
    rec.len() > 3
        && rec[0] == 63u8
        && rec[1] == 63u8
        && rec[2] == 32u8
        && ((exists|k: int|
            0 <= k < exact_allow.len()
                && rec.subrange(3, rec.len() as int)
                    == vstd::utf8::encode_utf8((#[trigger] exact_allow[k])@))
            || (exists|k: int|
                0 <= k < dir_prefixes.len()
                    && slice_starts_with_spec(
                        rec.subrange(3, rec.len() as int),
                        vstd::utf8::encode_utf8((#[trigger] dir_prefixes[k])@),
                    )))
}

/// Checks one `git status --porcelain=v1 -z` record: tracked modifications always fail,
/// and untracked (`?? <path>`) entries pass iff `<path>` matches an exact untracked
/// artifact path or a directory prefix authorized in both `config.json` and `check.json`.
pub fn is_untracked_artifact_allowed(
    record: &str,
    exact_allow: &[&str],
    dir_prefixes: &[&str],
) -> (ok: bool)
    ensures
        ok == porcelain_record_allowed_spec(
            vstd::utf8::encode_utf8(record@),
            exact_allow@,
            dir_prefixes@,
        ),
{
    let b = record.as_bytes();
    if b.len() <= 3 || b[0] != 63u8 || b[1] != 63u8 || b[2] != 32u8 {
        return false;
    }
    let path_bytes = &b[3..];
    proof {
        assert(path_bytes@ =~= b@.subrange(3, b@.len() as int));
    }
    let mut i: usize = 0;
    while i < exact_allow.len()
        invariant
            0 <= i <= exact_allow.len(),
            b@ == vstd::utf8::encode_utf8(record@),
            b@.len() > 3,
            b@[0] == 63u8,
            b@[1] == 63u8,
            b@[2] == 32u8,
            path_bytes@ == b@.subrange(3, b@.len() as int),
            forall|k: int|
                0 <= k < i ==> path_bytes@ != vstd::utf8::encode_utf8((#[trigger] exact_allow@[k])@),
        decreases exact_allow.len() - i,
    {
        if bytes_eq_check(path_bytes, exact_allow[i].as_bytes()) {
            proof {
                let witness = exact_allow@[i as int];
                assert(path_bytes@ == vstd::utf8::encode_utf8(witness@));
            }
            return true;
        }
        i = i + 1;
    }
    let mut d: usize = 0;
    while d < dir_prefixes.len()
        invariant
            0 <= d <= dir_prefixes.len(),
            b@ == vstd::utf8::encode_utf8(record@),
            b@.len() > 3,
            b@[0] == 63u8,
            b@[1] == 63u8,
            b@[2] == 32u8,
            path_bytes@ == b@.subrange(3, b@.len() as int),
            forall|k: int|
                0 <= k < exact_allow.len()
                    ==> path_bytes@ != vstd::utf8::encode_utf8((#[trigger] exact_allow@[k])@),
            forall|k: int|
                0 <= k < d
                    ==> !slice_starts_with_spec(
                        path_bytes@,
                        vstd::utf8::encode_utf8((#[trigger] dir_prefixes@[k])@),
                    ),
        decreases dir_prefixes.len() - d,
    {
        if bytes_starts_with_check(path_bytes, dir_prefixes[d].as_bytes()) {
            proof {
                let witness = dir_prefixes@[d as int];
                assert(slice_starts_with_spec(path_bytes@, vstd::utf8::encode_utf8(witness@)));
            }
            return true;
        }
        d = d + 1;
    }
    false
}

/// Decides whether a direct `openchrono verus` execution established a non-vacuous
/// whole-crate proof under the pinned Verus release.
#[allow(
    clippy::too_many_arguments,
    reason = "Direct Verus result contract binds all ten independent compiler and pin predicates explicitly"
)]
pub fn is_verus_run_verified(
    exit_zero: bool,
    has_version: bool,
    has_commit: bool,
    pin_matches: bool,
    reported_success: bool,
    errors_zero: bool,
    verifying_entire_crate: bool,
    no_compiler_error: bool,
    no_vir_error: bool,
    verified_items: usize,
) -> (ok: bool)
    ensures
        ok == (exit_zero
            && has_version
            && has_commit
            && pin_matches
            && reported_success
            && errors_zero
            && verifying_entire_crate
            && no_compiler_error
            && no_vir_error
            && verified_items > 0),
{
    exit_zero
        && has_version
        && has_commit
        && pin_matches
        && reported_success
        && errors_zero
        && verifying_entire_crate
        && no_compiler_error
        && no_vir_error
        && verified_items > 0
}

pub open spec fn is_ghcr_repo_byte_spec(b: u8) -> bool {
    (97u8 <= b && b <= 122u8)
        || (48u8 <= b && b <= 57u8)
        || b == 46u8
        || b == 95u8
        || b == 47u8
        || b == 45u8
}

pub open spec fn ghcr_prefix_spec() -> Seq<u8> {
    seq![103u8, 104u8, 99u8, 114u8, 46u8, 105u8, 111u8, 47u8]
}

pub open spec fn sha256_sep_spec() -> Seq<u8> {
    seq![64u8, 115u8, 104u8, 97u8, 50u8, 53u8, 54u8, 58u8]
}

pub open spec fn valid_ghcr_digest_image_bytes_spec(s: Seq<u8>) -> bool {
    s.len() >= 83
        && s.subrange(0, 8) == ghcr_prefix_spec()
        && s.subrange((s.len() - 72) as int, (s.len() - 64) as int) == sha256_sep_spec()
        && s[8] != 47u8
        && s[(s.len() - 73) as int] != 47u8
        && (forall|i: int| 8 <= i < s.len() - 72 ==> is_ghcr_repo_byte_spec(#[trigger] s[i]))
        && (forall|i: int|
            8 <= i < s.len() - 73 ==> !(#[trigger] s[i] == 47u8 && s[i + 1] == 47u8))
        && (exists|i: int| 8 < i < s.len() - 73 && #[trigger] s[i] == 47u8)
        && (forall|i: int| s.len() - 64 <= i < s.len() ==> is_lower_hex_spec(#[trigger] s[i]))
}

pub fn is_valid_ghcr_digest_image_bytes(bytes: &[u8]) -> (ok: bool)
    ensures
        ok == valid_ghcr_digest_image_bytes_spec(bytes@),
{
    if bytes.len() < 83 {
        return false;
    }
    if bytes[0] != 103u8
        || bytes[1] != 104u8
        || bytes[2] != 99u8
        || bytes[3] != 114u8
        || bytes[4] != 46u8
        || bytes[5] != 105u8
        || bytes[6] != 111u8
        || bytes[7] != 47u8
    {
        proof {
            let p = bytes@.subrange(0, 8);
            if p == ghcr_prefix_spec() {
                assert(p[0] == bytes@[0]);
                assert(p[1] == bytes@[1]);
                assert(p[2] == bytes@[2]);
                assert(p[3] == bytes@[3]);
                assert(p[4] == bytes@[4]);
                assert(p[5] == bytes@[5]);
                assert(p[6] == bytes@[6]);
                assert(p[7] == bytes@[7]);
            }
        }
        return false;
    }
    let sep_start = bytes.len() - 72;
    if bytes[sep_start] != 64u8
        || bytes[sep_start + 1] != 115u8
        || bytes[sep_start + 2] != 104u8
        || bytes[sep_start + 3] != 97u8
        || bytes[sep_start + 4] != 50u8
        || bytes[sep_start + 5] != 53u8
        || bytes[sep_start + 6] != 54u8
        || bytes[sep_start + 7] != 58u8
    {
        proof {
            let sp = bytes@.subrange(sep_start as int, (sep_start + 8) as int);
            if sp == sha256_sep_spec() {
                assert(sp[0] == bytes@[sep_start as int]);
                assert(sp[1] == bytes@[(sep_start + 1) as int]);
                assert(sp[2] == bytes@[(sep_start + 2) as int]);
                assert(sp[3] == bytes@[(sep_start + 3) as int]);
                assert(sp[4] == bytes@[(sep_start + 4) as int]);
                assert(sp[5] == bytes@[(sep_start + 5) as int]);
                assert(sp[6] == bytes@[(sep_start + 6) as int]);
                assert(sp[7] == bytes@[(sep_start + 7) as int]);
            }
        }
        return false;
    }
    if bytes[8] == 47u8 || bytes[sep_start - 1] == 47u8 {
        return false;
    }
    let mut i: usize = 8;
    let mut saw_slash: bool = false;
    while i < sep_start
        invariant
            8 <= i <= sep_start,
            bytes.len() >= 83,
            sep_start == bytes.len() - 72,
            bytes@[8] != 47u8,
            bytes@[(sep_start - 1) as int] != 47u8,
            forall|j: int| 8 <= j < i ==> is_ghcr_repo_byte_spec(#[trigger] bytes@[j]),
            forall|j: int|
                8 <= j < i ==> (j < sep_start - 1 ==> !(#[trigger] bytes@[j] == 47u8
                    && bytes@[j + 1] == 47u8)),
            saw_slash
                == (exists|j: int|
                    8 < j < i && j < sep_start - 1 && #[trigger] bytes@[j] == 47u8),
        decreases sep_start - i,
    {
        let b = bytes[i];
        let repo_ok = (97u8 <= b && b <= 122u8)
            || (48u8 <= b && b <= 57u8)
            || b == 46u8
            || b == 95u8
            || b == 47u8
            || b == 45u8;
        if !repo_ok {
            proof {
                assert(!is_ghcr_repo_byte_spec(bytes@[i as int]));
            }
            return false;
        }
        if b == 47u8 {
            if i + 1 < sep_start && bytes[i + 1] == 47u8 {
                return false;
            }
            saw_slash = true;
            proof {
                assert(bytes@[i as int] == 47u8);
            }
        }
        i = i + 1;
    }
    if !saw_slash {
        return false;
    }
    let hex_start = bytes.len() - 64;
    let mut h: usize = hex_start;
    while h < bytes.len()
        invariant
            hex_start <= h <= bytes.len(),
            bytes.len() >= 83,
            hex_start == bytes.len() - 64,
            forall|j: int| hex_start <= j < h ==> is_lower_hex_spec(#[trigger] bytes@[j]),
        decreases bytes.len() - h,
    {
        let b = bytes[h];
        let hex_ok = (48u8 <= b && b <= 57u8) || (97u8 <= b && b <= 102u8);
        if !hex_ok {
            proof {
                assert(!is_lower_hex_spec(bytes@[h as int]));
            }
            return false;
        }
        h = h + 1;
    }
    proof {
        assert(bytes@.subrange(0, 8) =~= ghcr_prefix_spec());
        assert(bytes@.subrange((bytes@.len() - 72) as int, (bytes@.len() - 64) as int) =~= sha256_sep_spec());
    }
    true
}

/// Validates a digest-pinned public GHCR image (`ghcr.io/<owner>/<repo>@sha256:<64-lower-hex>`).
pub fn is_valid_ghcr_digest_image(image: &str) -> (ok: bool)
    ensures
        ok == valid_ghcr_digest_image_bytes_spec(vstd::utf8::encode_utf8(image@)),
{
    is_valid_ghcr_digest_image_bytes(image.as_bytes())
}

pub open spec fn is_mongo_tag_byte_spec(b: u8) -> bool {
    (97u8 <= b && b <= 122u8)
        || (65u8 <= b && b <= 90u8)
        || (48u8 <= b && b <= 57u8)
        || b == 46u8
        || b == 95u8
        || b == 45u8
}

pub open spec fn mongo_prefix_spec() -> Seq<u8> {
    seq![109u8, 111u8, 110u8, 103u8, 111u8, 58u8]
}

pub open spec fn valid_official_mongo_image_bytes_spec(s: Seq<u8>) -> bool {
    s.len() >= 7
        && s.subrange(0, 6) == mongo_prefix_spec()
        && (forall|i: int| 6 <= i < s.len() ==> is_mongo_tag_byte_spec(#[trigger] s[i]))
}

pub fn is_valid_official_mongo_image_bytes(bytes: &[u8]) -> (ok: bool)
    ensures
        ok == valid_official_mongo_image_bytes_spec(bytes@),
{
    if bytes.len() < 7 {
        return false;
    }
    if bytes[0] != 109u8
        || bytes[1] != 111u8
        || bytes[2] != 110u8
        || bytes[3] != 103u8
        || bytes[4] != 111u8
        || bytes[5] != 58u8
    {
        proof {
            let p = bytes@.subrange(0, 6);
            if p == mongo_prefix_spec() {
                assert(p[0] == bytes@[0]);
                assert(p[1] == bytes@[1]);
                assert(p[2] == bytes@[2]);
                assert(p[3] == bytes@[3]);
                assert(p[4] == bytes@[4]);
                assert(p[5] == bytes@[5]);
            }
        }
        return false;
    }
    let mut i: usize = 6;
    while i < bytes.len()
        invariant
            6 <= i <= bytes.len(),
            bytes.len() >= 7,
            forall|j: int| 6 <= j < i ==> is_mongo_tag_byte_spec(#[trigger] bytes@[j]),
        decreases bytes.len() - i,
    {
        let b = bytes[i];
        let tag_ok = (97u8 <= b && b <= 122u8)
            || (65u8 <= b && b <= 90u8)
            || (48u8 <= b && b <= 57u8)
            || b == 46u8
            || b == 95u8
            || b == 45u8;
        if !tag_ok {
            proof {
                assert(!is_mongo_tag_byte_spec(bytes@[i as int]));
            }
            return false;
        }
        i = i + 1;
    }
    proof {
        assert(bytes@.subrange(0, 6) =~= mongo_prefix_spec());
    }
    true
}

/// Validates an official `mongo:<tag>` image reference without registry host/path slashes.
pub fn is_valid_official_mongo_image(image: &str) -> (ok: bool)
    ensures
        ok == valid_official_mongo_image_bytes_spec(vstd::utf8::encode_utf8(image@)),
{
    is_valid_official_mongo_image_bytes(image.as_bytes())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckoutResolutionFacts {
    pub has_git_or_dispatch_override: bool,
    pub is_git_tracked: bool,
    pub toplevel_matches_git_folder: bool,
    pub has_nested_ci_registration: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckoutResolutionVerdict {
    Admitted,
    OverridePresent,
    ToplevelMismatch,
    NestedRegistration,
}

pub fn decide_checkout_resolution(f: &CheckoutResolutionFacts) -> (v: CheckoutResolutionVerdict)
    ensures
        (v == CheckoutResolutionVerdict::Admitted)
            == (!f.has_git_or_dispatch_override
                && (!f.is_git_tracked
                    || (f.toplevel_matches_git_folder && !f.has_nested_ci_registration))),
{
    if f.has_git_or_dispatch_override {
        CheckoutResolutionVerdict::OverridePresent
    } else if f.is_git_tracked && !f.toplevel_matches_git_folder {
        CheckoutResolutionVerdict::ToplevelMismatch
    } else if f.is_git_tracked && f.has_nested_ci_registration {
        CheckoutResolutionVerdict::NestedRegistration
    } else {
        CheckoutResolutionVerdict::Admitted
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthorityFacts {
    pub cannot_query_git_index: bool,
    pub cannot_query_committed_head: bool,
    pub missing_tracked_entry: bool,
    pub has_host_config: bool,
    pub has_default_profile: bool,
    pub has_driver: bool,
    pub selected_entry_regular_file: bool,
    pub driver_is_executable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorityVerdict {
    NoneRegistered,
    Harness,
    Driver,
    GitIndexUnavailable,
    CommittedHeadUnavailable,
    TrackedRegistrationMissing,
    IncompleteHarness,
    CompetingEntries,
    EntryMissingOrIrregular,
    DriverNotExecutable,
}

pub fn decide_ci_authority(f: &AuthorityFacts) -> (v: AuthorityVerdict)
    ensures
        (v == AuthorityVerdict::Harness)
            == (!f.cannot_query_git_index
                && !f.cannot_query_committed_head
                && !f.missing_tracked_entry
                && f.has_host_config
                && !f.has_driver
                && f.selected_entry_regular_file),
        (v == AuthorityVerdict::Driver)
            == (!f.cannot_query_git_index
                && !f.cannot_query_committed_head
                && !f.missing_tracked_entry
                && !f.has_host_config
                && !f.has_default_profile
                && f.has_driver
                && f.selected_entry_regular_file
                && f.driver_is_executable),
        (v == AuthorityVerdict::NoneRegistered)
            == (!f.cannot_query_git_index
                && !f.cannot_query_committed_head
                && !f.missing_tracked_entry
                && !f.has_host_config
                && !f.has_default_profile
                && !f.has_driver),
{
    if f.cannot_query_git_index {
        AuthorityVerdict::GitIndexUnavailable
    } else if f.cannot_query_committed_head {
        AuthorityVerdict::CommittedHeadUnavailable
    } else if f.missing_tracked_entry {
        AuthorityVerdict::TrackedRegistrationMissing
    } else if f.has_default_profile && !f.has_host_config {
        AuthorityVerdict::IncompleteHarness
    } else if f.has_host_config && f.has_driver {
        AuthorityVerdict::CompetingEntries
    } else if !f.has_host_config && !f.has_driver {
        AuthorityVerdict::NoneRegistered
    } else if !f.selected_entry_regular_file {
        AuthorityVerdict::EntryMissingOrIrregular
    } else if f.has_driver {
        if !f.driver_is_executable {
            AuthorityVerdict::DriverNotExecutable
        } else {
            AuthorityVerdict::Driver
        }
    } else {
        AuthorityVerdict::Harness
    }
}

pub open spec fn ascii_lower_byte_spec(b: u8) -> u8 {
    if 65u8 <= b && b <= 90u8 {
        (b + 32) as u8
    } else {
        b
    }
}

pub open spec fn starts_with_ascii_state_dir_at_16_spec(b: Seq<u8>) -> bool {
    b.len() >= 22
        && ascii_lower_byte_spec(b[16]) == 115u8
        && ascii_lower_byte_spec(b[17]) == 116u8
        && ascii_lower_byte_spec(b[18]) == 97u8
        && ascii_lower_byte_spec(b[19]) == 116u8
        && ascii_lower_byte_spec(b[20]) == 101u8
        && b[21] == 47u8
}

pub open spec fn admitted_profile_rel_bytes_spec(b: Seq<u8>) -> bool {
    b.len() > 16
        && slice_starts_with_spec(b, vstd::utf8::encode_utf8(".chrono-harness/"@))
        && !starts_with_ascii_state_dir_at_16_spec(b)
        && b != vstd::utf8::encode_utf8(".chrono-harness/config.json"@)
}

fn ascii_lower_u8(b: u8) -> (r: u8)
    ensures
        r == ascii_lower_byte_spec(b),
{
    if 65u8 <= b && b <= 90u8 {
        b + 32u8
    } else {
        b
    }
}

/// Validates that `canonical_check.profile` lives under `.chrono-harness/`, is not inside
/// `.chrono-harness/state/` (case-insensitively), and is distinct from `.chrono-harness/config.json`.
pub fn is_admitted_profile_rel_path(rel: &str) -> (ok: bool)
    ensures
        ok == admitted_profile_rel_bytes_spec(vstd::utf8::encode_utf8(rel@)),
{
    let b = rel.as_bytes();
    if b.len() <= 16 {
        return false;
    }
    if !bytes_starts_with_check(b, ".chrono-harness/".as_bytes()) {
        return false;
    }
    if b.len() >= 22
        && ascii_lower_u8(b[16]) == 115u8
        && ascii_lower_u8(b[17]) == 116u8
        && ascii_lower_u8(b[18]) == 97u8
        && ascii_lower_u8(b[19]) == 116u8
        && ascii_lower_u8(b[20]) == 101u8
        && b[21] == 47u8
    {
        return false;
    }
    if bytes_eq_check(b, ".chrono-harness/config.json".as_bytes()) {
        return false;
    }
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HarnessRegistrationFacts {
    pub schema_is_v5: bool,
    pub status_is_active: bool,
    pub enforcement_is_enabled: bool,
    pub runner_matches_canonical: bool,
    pub operation_is_validate_delta: bool,
    pub argv_matches_canonical: bool,
    pub has_local_input_operation: bool,
    pub profile_under_harness_dir: bool,
    pub profile_outside_state_dir: bool,
    pub profile_not_host_config: bool,
    pub profile_schema_is_v2: bool,
    pub profile_schema_is_v3: bool,
    pub report_under_state_dir: bool,
    pub policy_is_object: bool,
    pub has_units_key: bool,
    pub units_nonempty_and_objects: bool,
}

pub fn admit_harness_registration(f: &HarnessRegistrationFacts) -> (ok: bool)
    ensures
        ok
            == (f.schema_is_v5
                && f.status_is_active
                && f.enforcement_is_enabled
                && f.runner_matches_canonical
                && f.operation_is_validate_delta
                && f.argv_matches_canonical
                && f.has_local_input_operation
                && f.profile_under_harness_dir
                && f.profile_outside_state_dir
                && f.profile_not_host_config
                && (f.profile_schema_is_v2 || f.profile_schema_is_v3)
                && f.report_under_state_dir
                && f.policy_is_object
                && (!(f.profile_schema_is_v3 || f.has_units_key) || f.units_nonempty_and_objects)),
{
    f.schema_is_v5
        && f.status_is_active
        && f.enforcement_is_enabled
        && f.runner_matches_canonical
        && f.operation_is_validate_delta
        && f.argv_matches_canonical
        && f.has_local_input_operation
        && f.profile_under_harness_dir
        && f.profile_outside_state_dir
        && f.profile_not_host_config
        && (f.profile_schema_is_v2 || f.profile_schema_is_v3)
        && f.report_under_state_dir
        && f.policy_is_object
        && (!(f.profile_schema_is_v3 || f.has_units_key) || f.units_nonempty_and_objects)
}

pub fn admit_referenced_state_blob(
    under_state_dir: bool,
    length_matches: bool,
    sha256_matches: bool,
) -> (ok: bool)
    ensures
        ok == (under_state_dir && length_matches && sha256_matches),
{
    under_state_dir && length_matches && sha256_matches
}

pub open spec fn op_mid_bytes_spec() -> Seq<u8> {
    seq![46u8, 111u8, 112u8, 101u8, 114u8, 97u8, 116u8, 105u8, 111u8, 110u8, 45u8]
}

pub open spec fn res_suf_bytes_spec() -> Seq<u8> {
    seq![47u8, 114u8, 101u8, 115u8, 117u8, 108u8, 116u8, 46u8, 106u8, 115u8, 111u8, 110u8]
}

pub open spec fn valid_operation_result_path_bytes_spec(p: Seq<u8>, d: Seq<u8>) -> bool {
    p.len() >= d.len() + 24
        && p.subrange(0, d.len() as int) == d
        && p.subrange(d.len() as int, (d.len() + 11) as int) == op_mid_bytes_spec()
        && p.subrange((p.len() - 12) as int, p.len() as int) == res_suf_bytes_spec()
        && (forall|i: int|
            (d.len() + 11) <= i < (p.len() - 12) ==> (48u8 <= #[trigger] p[i] && p[i] <= 57u8))
}

pub fn is_operation_result_path_bytes(p: &[u8], d: &[u8]) -> (ok: bool)
    ensures
        ok == valid_operation_result_path_bytes_spec(p@, d@),
{
    if p.len() < 24 || d.len() > p.len() - 24 {
        return false;
    }
    let op_mid: [u8; 11] = [
        46u8, 111u8, 112u8, 101u8, 114u8, 97u8, 116u8, 105u8, 111u8, 110u8, 45u8,
    ];
    let res_suf: [u8; 12] = [
        47u8, 114u8, 101u8, 115u8, 117u8, 108u8, 116u8, 46u8, 106u8, 115u8, 111u8, 110u8,
    ];
    let p_dir = &p[..d.len()];
    proof {
        assert(p_dir@ =~= p@.subrange(0, d@.len() as int));
    }
    if !bytes_eq_check(p_dir, d) {
        return false;
    }
    let p_mid = &p[d.len()..d.len() + 11];
    proof {
        assert(p_mid@ =~= p@.subrange(d@.len() as int, (d@.len() + 11) as int));
        assert(op_mid@ =~= op_mid_bytes_spec());
    }
    if !bytes_eq_check(p_mid, &op_mid) {
        return false;
    }
    let suf_start = p.len() - 12;
    let p_suf = &p[suf_start..];
    proof {
        assert(p_suf@ =~= p@.subrange((p@.len() - 12) as int, p@.len() as int));
        assert(res_suf@ =~= res_suf_bytes_spec());
    }
    if !bytes_eq_check(p_suf, &res_suf) {
        return false;
    }
    let digits_start = d.len() + 11;
    let mut k: usize = digits_start;
    while k < suf_start
        invariant
            digits_start <= k <= suf_start,
            digits_start == d.len() + 11,
            suf_start == p.len() - 12,
            p.len() >= d.len() + 24,
            forall|j: int| (digits_start as int) <= j < k ==> (48u8 <= #[trigger] p@[j] && p@[j] <= 57u8),
        decreases suf_start - k,
    {
        let b = p[k];
        if !(48u8 <= b && b <= 57u8) {
            return false;
        }
        k = k + 1;
    }
    true
}

/// Validates `<directory>.operation-<digits>/result.json` operation-state paths.
pub fn is_operation_result_path(path: &str, directory: &str) -> (ok: bool)
    ensures
        ok
            == valid_operation_result_path_bytes_spec(
                vstd::utf8::encode_utf8(path@),
                vstd::utf8::encode_utf8(directory@),
            ),
{
    is_operation_result_path_bytes(path.as_bytes(), directory.as_bytes())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OperationReceiptFacts {
    pub path_valid: bool,
    pub unique_operation: bool,
    pub in_executed_set: bool,
    pub schema_is_v1: bool,
    pub state_is_completed: bool,
    pub status_is_passed: bool,
    pub has_no_error: bool,
    pub receipt_fields_match_executed: bool,
    pub process_receipt_passed: bool,
}

pub open spec fn operation_receipt_valid_spec(op: OperationReceiptFacts) -> bool {
    op.path_valid
        && op.unique_operation
        && op.in_executed_set
        && op.schema_is_v1
        && op.state_is_completed
        && op.status_is_passed
        && op.has_no_error
        && op.receipt_fields_match_executed
        && op.process_receipt_passed
}

pub open spec fn all_operation_receipts_valid_spec(ops: Seq<OperationReceiptFacts>) -> bool {
    forall|i: int| 0 <= i < ops.len() ==> operation_receipt_valid_spec(#[trigger] ops[i])
}

pub fn is_operation_receipt_valid(op: &OperationReceiptFacts) -> (ok: bool)
    ensures
        ok == operation_receipt_valid_spec(*op),
{
    op.path_valid
        && op.unique_operation
        && op.in_executed_set
        && op.schema_is_v1
        && op.state_is_completed
        && op.status_is_passed
        && op.has_no_error
        && op.receipt_fields_match_executed
        && op.process_receipt_passed
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalExecutionFacts {
    pub op_state_path_matches: bool,
    pub schema_is_v1: bool,
    pub is_terminal: bool,
    pub state_is_returned: bool,
    pub plan_id_matches: bool,
    pub plan_orig_path_matches: bool,
    pub stored_plan_matches_embedded: bool,
    pub tests_count_matches_selected: bool,
    pub all_selected_tests_passed: bool,
    pub operations_count_matches_executed: bool,
}

pub open spec fn terminal_execution_valid_spec(t: TerminalExecutionFacts) -> bool {
    t.op_state_path_matches
        && t.schema_is_v1
        && t.is_terminal
        && t.state_is_returned
        && t.plan_id_matches
        && t.plan_orig_path_matches
        && t.stored_plan_matches_embedded
        && t.tests_count_matches_selected
        && t.all_selected_tests_passed
        && t.operations_count_matches_executed
}

pub fn is_terminal_execution_valid(t: &TerminalExecutionFacts) -> (ok: bool)
    ensures
        ok == terminal_execution_valid_spec(*t),
{
    t.op_state_path_matches
        && t.schema_is_v1
        && t.is_terminal
        && t.state_is_returned
        && t.plan_id_matches
        && t.plan_orig_path_matches
        && t.stored_plan_matches_embedded
        && t.tests_count_matches_selected
        && t.all_selected_tests_passed
        && t.operations_count_matches_executed
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HarnessReportFacts {
    pub report_schema_is_v1: bool,
    pub no_transport_failure: bool,
    pub pub_schema_is_v1: bool,
    pub pub_exit_code_zero: bool,
    pub pub_no_snapshot_failure: bool,
    pub pub_slot_matches_report_path: bool,
    pub request_ids_match: bool,
    pub request_id_is_hex64: bool,
    pub req_protocol_is_judge_v1: bool,
    pub res_protocol_is_judge_v1: bool,
    pub req_scope_is_none: bool,
    pub req_candidate_matches_head: bool,
    pub entry_cwd_matches_root: bool,
    pub req_host_root_matches_root: bool,
    pub entry_argv_matches: bool,
    pub req_config_path_matches_host: bool,
    pub req_config_sha_matches_profile: bool,
    pub prep_host_sha_matches: bool,
    pub prep_profile_sha_matches: bool,
    pub prep_selection_is_all: bool,
    pub prep_res_scope_is_null: bool,
    pub prep_req_source_is_local: bool,
    pub prep_res_source_is_local: bool,
    pub prep_candidate_matches_head: bool,
    pub prep_base_matches_req_base: bool,
    pub prep_initial_matches_req_initial: bool,
    pub response_status_is_passed: bool,
    pub judge_process_passed: bool,
    pub is_initial: bool,
    pub caller_supplied_base: bool,
    pub req_base_is_null: bool,
    pub initial_commit_has_tree_header: bool,
    pub initial_commit_has_no_parent: bool,
    pub delta_base_is_valid_oid: bool,
    pub delta_base_commit_exists: bool,
    pub delta_base_differs_from_head: bool,
    pub delta_base_matches_caller: bool,
    pub changed_paths_nonempty: bool,
    pub empty_delta_trees_valid_and_equal: bool,
    pub evidence_base_matches_req: bool,
    pub evidence_candidate_matches_head: bool,
    pub evidence_mode_matches_initial: bool,
    pub execution_evidence_schema_is_v2: bool,
    pub evidence_scope_matches_profile_schema: bool,
    pub no_test_is_blocked: bool,
    pub policy_has_units: bool,
    pub units_object_nonempty: bool,
    pub grouped_acceptance_is_global: bool,
    pub grouped_assigned_elsewhere_empty: bool,
    pub grouped_execution_scope_is_null: bool,
    pub grouped_selected_matches_global: bool,
    pub ungrouped_schema_is_v2: bool,
    pub ungrouped_has_no_unit_fields: bool,
    pub plan_schema_is_v2: bool,
    pub plan_id_is_hex64: bool,
    pub plan_binding_base_matches: bool,
    pub plan_binding_candidate_matches: bool,
    pub plan_binding_run_matches: bool,
    pub plan_binding_config_matches: bool,
    pub plan_binding_entry_matches: bool,
    pub plan_root_matches: bool,
    pub plan_selected_matches_selected: bool,
    pub plan_operations_match_operations: bool,
    pub selected_tests_covered_by_operations: bool,
    pub results_ids_unique: bool,
    pub ci_inventory_passed: bool,
    pub every_result_passed_or_not_required: bool,
    pub executed_ops_unique: bool,
    pub executed_matches_operations: bool,
    pub executed_results_and_receipts_valid: bool,
    pub selected_count: usize,
    pub operations_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HarnessReportVerdict {
    Passed,
    UnverifiedEmptySelection,
    UnverifiedNoChanges,
    InvalidInitialBase,
    BaseMismatch,
    InvalidReport,
}

pub open spec fn harness_envelope_valid_spec(f: HarnessReportFacts) -> bool {
    f.report_schema_is_v1
        && f.no_transport_failure
        && f.pub_schema_is_v1
        && f.pub_exit_code_zero
        && f.pub_no_snapshot_failure
        && f.pub_slot_matches_report_path
        && f.request_ids_match
        && f.request_id_is_hex64
        && f.req_protocol_is_judge_v1
        && f.res_protocol_is_judge_v1
        && f.req_scope_is_none
        && f.req_candidate_matches_head
        && f.entry_cwd_matches_root
        && f.req_host_root_matches_root
        && f.entry_argv_matches
        && f.req_config_path_matches_host
        && f.req_config_sha_matches_profile
        && f.prep_host_sha_matches
        && f.prep_profile_sha_matches
        && f.prep_selection_is_all
        && f.prep_res_scope_is_null
        && f.prep_req_source_is_local
        && f.prep_res_source_is_local
        && f.prep_candidate_matches_head
        && f.prep_base_matches_req_base
        && f.prep_initial_matches_req_initial
        && f.response_status_is_passed
        && f.judge_process_passed
}

pub open spec fn harness_lineage_valid_spec(f: HarnessReportFacts) -> bool {
    if f.is_initial {
        !f.caller_supplied_base
            && f.req_base_is_null
            && f.initial_commit_has_tree_header
            && f.initial_commit_has_no_parent
    } else {
        f.delta_base_is_valid_oid
            && f.delta_base_commit_exists
            && f.delta_base_differs_from_head
            && f.delta_base_matches_caller
    }
}

pub open spec fn harness_empty_delta_valid_spec(f: HarnessReportFacts) -> bool {
    f.changed_paths_nonempty
        || (!f.is_initial
            && f.selected_count == 0
            && f.operations_count == 0
            && f.empty_delta_trees_valid_and_equal)
}

pub open spec fn harness_grouping_valid_spec(f: HarnessReportFacts) -> bool {
    if f.policy_has_units {
        f.units_object_nonempty
            && f.grouped_acceptance_is_global
            && f.grouped_assigned_elsewhere_empty
            && f.grouped_execution_scope_is_null
            && f.grouped_selected_matches_global
    } else {
        f.ungrouped_schema_is_v2 && f.ungrouped_has_no_unit_fields
    }
}

pub open spec fn harness_evidence_and_plan_valid_spec(f: HarnessReportFacts) -> bool {
    f.evidence_base_matches_req
        && f.evidence_candidate_matches_head
        && f.evidence_mode_matches_initial
        && f.execution_evidence_schema_is_v2
        && f.evidence_scope_matches_profile_schema
        && f.no_test_is_blocked
        && harness_grouping_valid_spec(f)
        && f.plan_schema_is_v2
        && f.plan_id_is_hex64
        && f.plan_binding_base_matches
        && f.plan_binding_candidate_matches
        && f.plan_binding_run_matches
        && f.plan_binding_config_matches
        && f.plan_binding_entry_matches
        && f.plan_root_matches
        && f.plan_selected_matches_selected
        && f.plan_operations_match_operations
        && f.selected_tests_covered_by_operations
        && f.results_ids_unique
        && f.ci_inventory_passed
        && f.every_result_passed_or_not_required
        && f.executed_ops_unique
        && f.executed_matches_operations
        && f.executed_results_and_receipts_valid
        && ((f.selected_count == 0) == (f.operations_count == 0))
}

pub open spec fn harness_same_commit_no_changes_spec(f: HarnessReportFacts) -> bool {
    !f.is_initial
        && f.delta_base_is_valid_oid
        && f.delta_base_commit_exists
        && !f.delta_base_differs_from_head
        && f.delta_base_matches_caller
        && !f.changed_paths_nonempty
        && f.selected_count == 0
        && f.operations_count == 0
        && f.empty_delta_trees_valid_and_equal
}

pub open spec fn harness_report_facts_valid_spec(f: HarnessReportFacts) -> bool {
    harness_envelope_valid_spec(f)
        && harness_lineage_valid_spec(f)
        && harness_empty_delta_valid_spec(f)
        && harness_evidence_and_plan_valid_spec(f)
}

/// Complete verified adjudication of a `chrono-check-report/v1` and its stored
/// `chrono-project-execution-result/v1` + `chrono-project-operation-result/v1` receipts.
/// Returns `Passed` iff every report, lineage, plan, result, terminal-execution and
/// per-operation receipt condition holds and at least one operation ran.
/// Selecting zero operations yields `UnverifiedEmptySelection` (exit 3), and comparing
/// a commit against itself with zero changed paths yields `UnverifiedNoChanges` (exit 3).
pub fn admit_harness_report(
    f: &HarnessReportFacts,
    term: &TerminalExecutionFacts,
    ops: &[OperationReceiptFacts],
) -> (verdict: HarnessReportVerdict)
    ensures
        (verdict == HarnessReportVerdict::Passed)
            == (harness_report_facts_valid_spec(*f)
                && terminal_execution_valid_spec(*term)
                && f.operations_count > 0
                && ops@.len() == (f.operations_count as int)
                && all_operation_receipts_valid_spec(ops@)),
        (verdict == HarnessReportVerdict::UnverifiedEmptySelection)
            == (harness_report_facts_valid_spec(*f)
                && terminal_execution_valid_spec(*term)
                && f.operations_count == 0
                && ops@.len() == 0),
        (verdict == HarnessReportVerdict::UnverifiedNoChanges)
            == (harness_envelope_valid_spec(*f)
                && harness_same_commit_no_changes_spec(*f)
                && harness_evidence_and_plan_valid_spec(*f)
                && terminal_execution_valid_spec(*term)
                && ops@.len() == 0),
{
    let env_ok = f.report_schema_is_v1
        && f.no_transport_failure
        && f.pub_schema_is_v1
        && f.pub_exit_code_zero
        && f.pub_no_snapshot_failure
        && f.pub_slot_matches_report_path
        && f.request_ids_match
        && f.request_id_is_hex64
        && f.req_protocol_is_judge_v1
        && f.res_protocol_is_judge_v1
        && f.req_scope_is_none
        && f.req_candidate_matches_head
        && f.entry_cwd_matches_root
        && f.req_host_root_matches_root
        && f.entry_argv_matches
        && f.req_config_path_matches_host
        && f.req_config_sha_matches_profile
        && f.prep_host_sha_matches
        && f.prep_profile_sha_matches
        && f.prep_selection_is_all
        && f.prep_res_scope_is_null
        && f.prep_req_source_is_local
        && f.prep_res_source_is_local
        && f.prep_candidate_matches_head
        && f.prep_base_matches_req_base
        && f.prep_initial_matches_req_initial
        && f.response_status_is_passed
        && f.judge_process_passed;
    if !env_ok {
        return HarnessReportVerdict::InvalidReport;
    }

    if f.is_initial {
        if f.caller_supplied_base
            || !f.req_base_is_null
            || !f.initial_commit_has_tree_header
            || !f.initial_commit_has_no_parent
        {
            return HarnessReportVerdict::InvalidInitialBase;
        }
    } else if !f.delta_base_is_valid_oid
        || !f.delta_base_commit_exists
        || !f.delta_base_matches_caller
        || (!f.delta_base_differs_from_head
            && (f.changed_paths_nonempty
                || f.selected_count != 0
                || f.operations_count != 0
                || !f.empty_delta_trees_valid_and_equal))
    {
        return HarnessReportVerdict::BaseMismatch;
    }

    let empty_delta_ok = f.changed_paths_nonempty
        || (!f.is_initial
            && f.selected_count == 0
            && f.operations_count == 0
            && f.empty_delta_trees_valid_and_equal);
    if !empty_delta_ok {
        return HarnessReportVerdict::InvalidReport;
    }

    let grouping_ok = if f.policy_has_units {
        f.units_object_nonempty
            && f.grouped_acceptance_is_global
            && f.grouped_assigned_elsewhere_empty
            && f.grouped_execution_scope_is_null
            && f.grouped_selected_matches_global
    } else {
        f.ungrouped_schema_is_v2 && f.ungrouped_has_no_unit_fields
    };

    let ev_plan_ok = f.evidence_base_matches_req
        && f.evidence_candidate_matches_head
        && f.evidence_mode_matches_initial
        && f.execution_evidence_schema_is_v2
        && f.evidence_scope_matches_profile_schema
        && f.no_test_is_blocked
        && grouping_ok
        && f.plan_schema_is_v2
        && f.plan_id_is_hex64
        && f.plan_binding_base_matches
        && f.plan_binding_candidate_matches
        && f.plan_binding_run_matches
        && f.plan_binding_config_matches
        && f.plan_binding_entry_matches
        && f.plan_root_matches
        && f.plan_selected_matches_selected
        && f.plan_operations_match_operations
        && f.selected_tests_covered_by_operations
        && f.results_ids_unique
        && f.ci_inventory_passed
        && f.every_result_passed_or_not_required
        && f.executed_ops_unique
        && f.executed_matches_operations
        && f.executed_results_and_receipts_valid
        && ((f.selected_count == 0) == (f.operations_count == 0));
    if !ev_plan_ok {
        return HarnessReportVerdict::InvalidReport;
    }

    if !is_terminal_execution_valid(term) {
        return HarnessReportVerdict::InvalidReport;
    }
    if ops.len() != f.operations_count {
        return HarnessReportVerdict::InvalidReport;
    }
    if f.operations_count == 0 {
        if !f.is_initial && !f.delta_base_differs_from_head {
            return HarnessReportVerdict::UnverifiedNoChanges;
        }
        return HarnessReportVerdict::UnverifiedEmptySelection;
    }
    let mut i: usize = 0;
    while i < ops.len()
        invariant
            0 <= i <= ops.len(),
            f.operations_count > 0,
            ops.len() == f.operations_count,
            harness_report_facts_valid_spec(*f),
            terminal_execution_valid_spec(*term),
            forall|j: int| 0 <= j < i ==> operation_receipt_valid_spec(#[trigger] ops@[j]),
        decreases ops.len() - i,
    {
        if !is_operation_receipt_valid(&ops[i]) {
            return HarnessReportVerdict::InvalidReport;
        }
        i = i + 1;
    }
    HarnessReportVerdict::Passed
}

/// Classifies a `git ls-files -v` tag byte: only `'H'` (`72u8`, normal cached
/// tracked file without `--assume-unchanged` or `--skip-worktree`) is clean.
pub fn is_clean_ls_files_v_tag(tag_byte: u8) -> (clean: bool)
    ensures
        clean == (tag_byte == 72u8),
{
    tag_byte == 72u8
}

/// Classifies whether a `git ls-files -v` tag byte denotes a hidden index flag
/// (`'S'` = `83u8` `--skip-worktree`, or `'a'..='z'` = `97u8..=122u8` `--assume-unchanged`).
/// Unmerged (`'M'`) and dirty worktree tags (`'C'`, `'R'`, `'K'`) are reported as dirty
/// worktrees rather than hidden index flags.
pub fn is_hidden_ls_files_v_tag(tag_byte: u8) -> (hidden: bool)
    ensures
        hidden == (tag_byte == 83u8 || (97u8 <= tag_byte && tag_byte <= 122u8)),
{
    tag_byte == 83u8 || (97u8 <= tag_byte && tag_byte <= 122u8)
}

/// Checks that when a comparison base had a registered verifier, a legacy
/// `.agents/skills/verify/verify` replacement must exist in `HEAD` rather than
/// being an untracked or gitignored leftover file.
pub fn admit_driver_passthrough(
    base_had_verifier: bool,
    driver_in_head: bool,
) -> (ok: bool)
    ensures
        ok == (!base_had_verifier || driver_in_head),
{
    !base_had_verifier || driver_in_head
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HarnessPreflightFacts {
    pub has_committed_head: bool,
    pub source_is_local: bool,
    pub no_hidden_index_flags: bool,
    pub worktree_is_clean: bool,
    pub registrations_committed_in_head: bool,
    pub argv_matches_registered: bool,
    pub runner_is_executable_file: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HarnessPreflightVerdict {
    Admitted,
    MissingHead,
    NonLocalSource,
    HiddenIndexFlags,
    DirtyWorktree,
    UncommittedRegistration,
    ProfileMismatch,
    RunnerUnavailable,
}

pub fn decide_harness_preflight(f: &HarnessPreflightFacts) -> (v: HarnessPreflightVerdict)
    ensures
        (v == HarnessPreflightVerdict::Admitted)
            == (f.has_committed_head
                && f.source_is_local
                && f.no_hidden_index_flags
                && f.worktree_is_clean
                && f.registrations_committed_in_head
                && f.argv_matches_registered
                && f.runner_is_executable_file),
{
    if !f.has_committed_head {
        HarnessPreflightVerdict::MissingHead
    } else if !f.source_is_local {
        HarnessPreflightVerdict::NonLocalSource
    } else if !f.no_hidden_index_flags {
        HarnessPreflightVerdict::HiddenIndexFlags
    } else if !f.worktree_is_clean {
        HarnessPreflightVerdict::DirtyWorktree
    } else if !f.argv_matches_registered {
        HarnessPreflightVerdict::ProfileMismatch
    } else if !f.runner_is_executable_file {
        HarnessPreflightVerdict::RunnerUnavailable
    } else if !f.registrations_committed_in_head {
        HarnessPreflightVerdict::UncommittedRegistration
    } else {
        HarnessPreflightVerdict::Admitted
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HarnessPublicationFacts {
    pub report_identity_changed: bool,
    pub report_sha_changed: bool,
    pub schema_is_check_report_v1: bool,
    pub single_matching_locator: bool,
    pub retained_under_state_dir: bool,
    pub retained_bytes_match_slot: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HarnessPublicationVerdict {
    Admitted,
    StaleReport,
    UnsupportedSchema,
    InvalidLocatorOrCopy,
}

pub fn decide_harness_publication(f: &HarnessPublicationFacts) -> (v: HarnessPublicationVerdict)
    ensures
        (v == HarnessPublicationVerdict::Admitted)
            == (f.report_identity_changed
                && f.report_sha_changed
                && f.schema_is_check_report_v1
                && f.single_matching_locator
                && f.retained_under_state_dir
                && f.retained_bytes_match_slot),
{
    if !f.report_identity_changed || !f.report_sha_changed {
        HarnessPublicationVerdict::StaleReport
    } else if !f.schema_is_check_report_v1 {
        HarnessPublicationVerdict::UnsupportedSchema
    } else if !f.single_matching_locator
        || !f.retained_under_state_dir
        || !f.retained_bytes_match_slot
    {
        HarnessPublicationVerdict::InvalidLocatorOrCopy
    } else {
        HarnessPublicationVerdict::Admitted
    }
}

pub fn admit_post_check_stability(
    post_worktree_clean: bool,
    post_no_hidden_index_flags: bool,
    host_config_unchanged: bool,
    profile_unchanged: bool,
) -> (ok: bool)
    ensures
        ok
            == (post_worktree_clean
                && post_no_hidden_index_flags
                && host_config_unchanged
                && profile_unchanged),
{
    post_worktree_clean
        && post_no_hidden_index_flags
        && host_config_unchanged
        && profile_unchanged
}

pub fn admit_unchanged_ci_state(
    checkout_unchanged: bool,
    authority_unchanged: bool,
    host_id_unchanged: bool,
    head_unchanged: bool,
) -> (ok: bool)
    ensures
        ok
            == (checkout_unchanged
                && authority_unchanged
                && host_id_unchanged
                && head_unchanged),
{
    checkout_unchanged && authority_unchanged && host_id_unchanged && head_unchanged
}

pub fn is_distinct_file_inode(a_dev: u64, a_ino: u64, b_dev: u64, b_ino: u64) -> (ok: bool)
    ensures
        ok == (a_dev != b_dev || a_ino != b_ino),
{
    a_dev != b_dev || a_ino != b_ino
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DockerBuilderFacts {
    pub driver_is_docker: bool,
    pub endpoint_nodes: usize,
    pub endpoint_mismatch_count: usize,
}

pub fn admit_integrated_docker_builder(f: &DockerBuilderFacts) -> (ok: bool)
    ensures
        ok == (f.driver_is_docker && f.endpoint_nodes == 1 && f.endpoint_mismatch_count == 0),
{
    f.driver_is_docker && f.endpoint_nodes == 1 && f.endpoint_mismatch_count == 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComposeModelFacts {
    pub is_top_object: bool,
    pub no_unexpected_compose_keys: bool,
    pub project_name_matches: bool,
    pub top_volumes_empty: bool,
    pub single_default_network: bool,
    pub network_not_external: bool,
    pub network_name_matches: bool,
    pub exact_three_services: bool,
    pub cd_build_context_matches: bool,
    pub cd_dockerfile_matches: bool,
    pub cd_has_no_prebuilt_image: bool,
    pub idp_build_context_matches: bool,
    pub idp_dockerfile_matches: bool,
    pub idp_has_no_prebuilt_image: bool,
    pub mongo_has_no_build: bool,
    pub mongo_image_is_official_tag: bool,
    pub no_network_mode: bool,
    pub no_container_name: bool,
    pub no_privileged_container: bool,
    pub no_service_secrets: bool,
    pub no_service_configs: bool,
    pub volumes_fields_valid: bool,
    pub total_service_volumes: usize,
    pub ports_fields_valid: bool,
    pub total_service_ports: usize,
    pub all_ports_loopback_127_0_0_1: bool,
    pub all_ports_dynamic_unpublished: bool,
    pub seed_volume_target_is_seed: bool,
    pub seed_volume_type_is_bind: bool,
    pub seed_volume_source_matches_dev: bool,
    pub seed_volume_is_read_only: bool,
    pub idp_port_target_is_9000: bool,
    pub cd_port_target_is_8080: bool,
    pub kube_backend_is_fake: bool,
    pub atlas_backend_is_fake: bool,
    pub nyxid_url_is_fake_idp: bool,
    pub mongodb_uri_is_local_mongo: bool,
}

pub open spec fn compose_model_valid_spec(f: ComposeModelFacts) -> bool {
    f.is_top_object
        && f.no_unexpected_compose_keys
        && f.project_name_matches
        && f.top_volumes_empty
        && f.single_default_network
        && f.network_not_external
        && f.network_name_matches
        && f.exact_three_services
        && f.cd_build_context_matches
        && f.cd_dockerfile_matches
        && f.cd_has_no_prebuilt_image
        && f.idp_build_context_matches
        && f.idp_dockerfile_matches
        && f.idp_has_no_prebuilt_image
        && f.mongo_has_no_build
        && f.mongo_image_is_official_tag
        && f.no_network_mode
        && f.no_container_name
        && f.no_privileged_container
        && f.no_service_secrets
        && f.no_service_configs
        && f.volumes_fields_valid
        && f.total_service_volumes == 1
        && f.ports_fields_valid
        && f.total_service_ports == 2
        && f.all_ports_loopback_127_0_0_1
        && f.all_ports_dynamic_unpublished
        && f.seed_volume_target_is_seed
        && f.seed_volume_type_is_bind
        && f.seed_volume_source_matches_dev
        && f.seed_volume_is_read_only
        && f.idp_port_target_is_9000
        && f.cd_port_target_is_8080
        && f.kube_backend_is_fake
        && f.atlas_backend_is_fake
        && f.nyxid_url_is_fake_idp
        && f.mongodb_uri_is_local_mongo
}

pub fn admit_compose_model(f: &ComposeModelFacts) -> (ok: bool)
    ensures
        ok == compose_model_valid_spec(*f),
{
    // Execute complete Compose isolation checks:
    f.is_top_object
        && f.no_unexpected_compose_keys
        && f.project_name_matches
        && f.top_volumes_empty
        && f.single_default_network
        && f.network_not_external
        && f.network_name_matches
        && f.exact_three_services
        && f.cd_build_context_matches
        && f.cd_dockerfile_matches
        && f.cd_has_no_prebuilt_image
        && f.idp_build_context_matches
        && f.idp_dockerfile_matches
        && f.idp_has_no_prebuilt_image
        && f.mongo_has_no_build
        && f.mongo_image_is_official_tag
        && f.no_network_mode
        && f.no_container_name
        && f.no_privileged_container
        && f.no_service_secrets
        && f.no_service_configs
        && f.volumes_fields_valid
        && f.total_service_volumes == 1
        && f.ports_fields_valid
        && f.total_service_ports == 2
        && f.all_ports_loopback_127_0_0_1
        && f.all_ports_dynamic_unpublished
        && f.seed_volume_target_is_seed
        && f.seed_volume_type_is_bind
        && f.seed_volume_source_matches_dev
        // Read-only seed mount invariant:
        && f.seed_volume_is_read_only
        && f.idp_port_target_is_9000
        && f.cd_port_target_is_8080
        && f.kube_backend_is_fake
        && f.atlas_backend_is_fake
        && f.nyxid_url_is_fake_idp
        && f.mongodb_uri_is_local_mongo
}

pub open spec fn loopback_prefix_bytes_spec() -> Seq<u8> {
    seq![49u8, 50u8, 55u8, 46u8, 48u8, 46u8, 48u8, 46u8, 49u8, 58u8]
}

pub open spec fn valid_loopback_host_port_bytes_spec(b: Seq<u8>) -> bool {
    b.len() >= 11
        && b.subrange(0, 10) == loopback_prefix_bytes_spec()
        && (forall|i: int| 10 <= i < b.len() ==> (48u8 <= #[trigger] b[i] && b[i] <= 57u8))
}

pub fn is_loopback_host_port_bytes(b: &[u8]) -> (ok: bool)
    ensures
        ok == valid_loopback_host_port_bytes_spec(b@),
{
    if b.len() < 11 {
        return false;
    }
    let prefix: [u8; 10] = [49u8, 50u8, 55u8, 46u8, 48u8, 46u8, 48u8, 46u8, 49u8, 58u8];
    let head = &b[..10];
    proof {
        assert(head@ =~= b@.subrange(0, 10));
        assert(prefix@ =~= loopback_prefix_bytes_spec());
    }
    if !bytes_eq_check(head, &prefix) {
        return false;
    }
    let mut i: usize = 10;
    while i < b.len()
        invariant
            10 <= i <= b.len(),
            b.len() >= 11,
            b@.subrange(0, 10) == loopback_prefix_bytes_spec(),
            forall|j: int| 10 <= j < i ==> (48u8 <= #[trigger] b@[j] && b@[j] <= 57u8),
        decreases b.len() - i,
    {
        if !(48u8 <= b[i] && b[i] <= 57u8) {
            return false;
        }
        i = i + 1;
    }
    true
}

/// Validates `127.0.0.1:<digits>` loopback host-port socket addresses.
pub fn is_loopback_host_port(addr: &str) -> (ok: bool)
    ensures
        ok == valid_loopback_host_port_bytes_spec(vstd::utf8::encode_utf8(addr@)),
{
    is_loopback_host_port_bytes(addr.as_bytes())
}

pub fn admit_local_docker_context(
    no_docker_host_env: bool,
    no_buildx_builder_env: bool,
    context_show_ok: bool,
    context_nonempty: bool,
    inspect_ok: bool,
    single_context_entry: bool,
    host_is_unix_socket: bool,
) -> (ok: bool)
    ensures
        ok
            == (no_docker_host_env
                && no_buildx_builder_env
                && context_show_ok
                && context_nonempty
                && inspect_ok
                && single_context_entry
                && host_is_unix_socket),
{
    no_docker_host_env
        && no_buildx_builder_env
        && context_show_ok
        && context_nonempty
        && inspect_ok
        && single_context_entry
        && host_is_unix_socket
}

pub fn admit_rehearsal_readiness(
    jwks_exit_zero: bool,
    ready_exit_zero: bool,
    ready_status_is_ok: bool,
) -> (ok: bool)
    ensures
        ok == (jwks_exit_zero && ready_exit_zero && ready_status_is_ok),
{
    jwks_exit_zero && ready_exit_zero && ready_status_is_ok
}

/// Verifies synthetic personal-account privileges, non-empty account `subject`,
/// and initial `404 app_not_found` response before sending any mutating `PUT` or
/// `PATCH` rehearsal requests.
pub fn admit_rehearsal_pre_write(
    account_can_deploy: bool,
    account_not_admin: bool,
    account_subject_nonempty: bool,
    missing_is_app_not_found: bool,
) -> (ok: bool)
    ensures
        ok
            == (account_can_deploy
                && account_not_admin
                && account_subject_nonempty
                && missing_is_app_not_found),
{
    account_can_deploy
        && account_not_admin
        && account_subject_nonempty
        && missing_is_app_not_found
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RehearsalExchangeFacts {
    pub account_can_deploy: bool,
    pub account_not_admin: bool,
    pub account_subject_nonempty: bool,
    pub missing_is_app_not_found: bool,
    pub created_gen_is_1: bool,
    pub created_owner_matches_account_subject: bool,
    pub created_project_matches: bool,
    pub created_name_matches: bool,
    pub updated_gen_is_2: bool,
    pub stale_is_stale_generation: bool,
    pub final_gen_is_2: bool,
    pub final_owner_matches_account_subject: bool,
    pub final_project_matches: bool,
    pub final_name_matches: bool,
    pub final_image_matches: bool,
    pub final_digest_matches: bool,
    pub final_health_path_matches: bool,
    pub final_routes_match: bool,
    pub final_port_is_8080: bool,
    pub status_has_phase: bool,
    pub status_has_pods_array: bool,
}

pub fn admit_rehearsal_exchange(f: &RehearsalExchangeFacts) -> (ok: bool)
    ensures
        ok
            == (f.account_can_deploy
                && f.account_not_admin
                && f.account_subject_nonempty
                && f.missing_is_app_not_found
                && f.created_gen_is_1
                && f.created_owner_matches_account_subject
                && f.created_project_matches
                && f.created_name_matches
                && f.updated_gen_is_2
                && f.stale_is_stale_generation
                && f.final_gen_is_2
                && f.final_owner_matches_account_subject
                && f.final_project_matches
                && f.final_name_matches
                && f.final_image_matches
                && f.final_digest_matches
                && f.final_health_path_matches
                && f.final_routes_match
                && f.final_port_is_8080
                && f.status_has_phase
                && f.status_has_pods_array),
{
    f.account_can_deploy
        && f.account_not_admin
        && f.account_subject_nonempty
        && f.missing_is_app_not_found
        && f.created_gen_is_1
        && f.created_owner_matches_account_subject
        && f.created_project_matches
        && f.created_name_matches
        && f.updated_gen_is_2
        && f.stale_is_stale_generation
        && f.final_gen_is_2
        && f.final_owner_matches_account_subject
        && f.final_project_matches
        && f.final_name_matches
        && f.final_image_matches
        && f.final_digest_matches
        && f.final_health_path_matches
        && f.final_routes_match
        && f.final_port_is_8080
        && f.status_has_phase
        && f.status_has_pods_array
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PluginManifestFacts {
    pub root_has_agent_plugins_schema: bool,
    pub root_has_nonempty_version: bool,
    pub root_name_is_openchrono: bool,
    pub claude_name_is_openchrono: bool,
    pub claude_omits_version: bool,
    pub claude_mp_single_plugin: bool,
    pub claude_mp_name_is_openchrono: bool,
    pub claude_mp_source_is_dot_slash: bool,
    pub claude_mp_omits_version: bool,
    pub codex_mp_single_plugin: bool,
    pub codex_mp_name_is_openchrono: bool,
    pub codex_mp_source_is_local_dot_slash: bool,
    pub codex_mp_omits_version: bool,
}

pub fn admit_plugin_manifests(f: &PluginManifestFacts) -> (ok: bool)
    ensures
        ok
            == (f.root_has_agent_plugins_schema
                && f.root_has_nonempty_version
                && f.root_name_is_openchrono
                && f.claude_name_is_openchrono
                && f.claude_omits_version
                && f.claude_mp_single_plugin
                && f.claude_mp_name_is_openchrono
                && f.claude_mp_source_is_dot_slash
                && f.claude_mp_omits_version
                && f.codex_mp_single_plugin
                && f.codex_mp_name_is_openchrono
                && f.codex_mp_source_is_local_dot_slash
                && f.codex_mp_omits_version),
{
    f.root_has_agent_plugins_schema
        && f.root_has_nonempty_version
        && f.root_name_is_openchrono
        && f.claude_name_is_openchrono
        && f.claude_omits_version
        && f.claude_mp_single_plugin
        && f.claude_mp_name_is_openchrono
        && f.claude_mp_source_is_dot_slash
        && f.claude_mp_omits_version
        && f.codex_mp_single_plugin
        && f.codex_mp_name_is_openchrono
        && f.codex_mp_source_is_local_dot_slash
        && f.codex_mp_omits_version
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PluginReleasePinFacts {
    pub sample_pin_valid: bool,
    pub readme_en_names_plugin_tag: bool,
    pub readme_zh_names_plugin_tag: bool,
    pub readme_en_avoids_binary_branch_clone: bool,
    pub readme_zh_avoids_binary_branch_clone: bool,
    pub readme_en_pins_match_sample: bool,
    pub readme_zh_pins_match_sample: bool,
    pub guideline_names_pinned_version: bool,
    pub sample_readme_names_pinned_version: bool,
    pub host_mise_matches_sample: bool,
    pub plugin_tag_required: bool,
    pub plugin_tag_present: bool,
    pub plugin_tag_is_annotated: bool,
    pub plugin_tag_pins_match_sample: bool,
}

pub fn admit_plugin_release_pins(f: &PluginReleasePinFacts) -> (ok: bool)
    ensures
        ok
            == (f.sample_pin_valid
                && f.readme_en_names_plugin_tag
                && f.readme_zh_names_plugin_tag
                && f.readme_en_avoids_binary_branch_clone
                && f.readme_zh_avoids_binary_branch_clone
                && f.readme_en_pins_match_sample
                && f.readme_zh_pins_match_sample
                && f.guideline_names_pinned_version
                && f.sample_readme_names_pinned_version
                && f.host_mise_matches_sample
                && (!f.plugin_tag_required || f.plugin_tag_present)
                && (!f.plugin_tag_present
                    || (f.plugin_tag_is_annotated && f.plugin_tag_pins_match_sample))),
{
    f.sample_pin_valid
        && f.readme_en_names_plugin_tag
        && f.readme_zh_names_plugin_tag
        && f.readme_en_avoids_binary_branch_clone
        && f.readme_zh_avoids_binary_branch_clone
        && f.readme_en_pins_match_sample
        && f.readme_zh_pins_match_sample
        && f.guideline_names_pinned_version
        && f.sample_readme_names_pinned_version
        && f.host_mise_matches_sample
        && (!f.plugin_tag_required || f.plugin_tag_present)
        && (!f.plugin_tag_present
            || (f.plugin_tag_is_annotated && f.plugin_tag_pins_match_sample))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PluginSkillFacts {
    pub en_links_to_zh: bool,
    pub zh_links_to_en: bool,
    pub en_links_to_chrono_harness: bool,
    pub zh_links_to_chrono_harness: bool,
    pub missing_guideline_links: usize,
    pub invalid_frontmatters: usize,
    pub missing_readme_skill_links: usize,
    pub missing_shared_guideline_refs: usize,
}

pub fn admit_plugin_skills(f: &PluginSkillFacts) -> (ok: bool)
    ensures
        ok
            == (f.en_links_to_zh
                && f.zh_links_to_en
                && f.en_links_to_chrono_harness
                && f.zh_links_to_chrono_harness
                && f.missing_guideline_links == 0
                && f.invalid_frontmatters == 0
                && f.missing_readme_skill_links == 0
                && f.missing_shared_guideline_refs == 0),
{
    f.en_links_to_zh
        && f.zh_links_to_en
        && f.en_links_to_chrono_harness
        && f.zh_links_to_chrono_harness
        && f.missing_guideline_links == 0
        && f.invalid_frontmatters == 0
        && f.missing_readme_skill_links == 0
        && f.missing_shared_guideline_refs == 0
}

pub fn admit_markdown_links(broken_files: usize, broken_anchors: usize) -> (ok: bool)
    ensures
        ok == (broken_files == 0 && broken_anchors == 0),
{
    broken_files == 0 && broken_anchors == 0
}

pub fn admit_skill_roster(unmatched_skill_dirs: usize) -> (ok: bool)
    ensures
        ok == (unmatched_skill_dirs == 0),
{
    unmatched_skill_dirs == 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LicenseInventoryFacts {
    pub resolved_packages_nonempty: bool,
    pub table_header_present: bool,
    pub unlicensed_packages: usize,
    pub malformed_table_rows: usize,
    pub duplicate_table_rows: usize,
    pub unsorted_table_rows: usize,
    pub missing_packages: usize,
    pub extra_packages: usize,
    pub mismatched_licenses: usize,
}

pub open spec fn valid_backtick_cell_bytes_spec(b: Seq<u8>) -> bool {
    b.len() >= 3
        && b[0] == 96u8
        && b[b.len() - 1] == 96u8
        && (forall|i: int| 1 <= i < b.len() - 1 ==> b[i] != 96u8)
}

pub fn is_valid_backtick_cell_bytes(bytes: &[u8]) -> (ok: bool)
    ensures
        ok == valid_backtick_cell_bytes_spec(bytes@),
{
    if bytes.len() < 3 {
        return false;
    }
    if bytes[0] != 96u8 || bytes[bytes.len() - 1] != 96u8 {
        return false;
    }
    let end: usize = bytes.len() - 1;
    let mut i: usize = 1;
    while i < end
        invariant
            1 <= i <= end,
            end == bytes.len() - 1,
            bytes.len() >= 3,
            bytes@[0] == 96u8,
            bytes@[bytes@.len() - 1] == 96u8,
            forall|j: int| 1 <= j < i ==> bytes@[j] != 96u8,
        decreases end - i,
    {
        if bytes[i] == 96u8 {
            return false;
        }
        i = i + 1;
    }
    true
}

pub fn is_valid_backtick_cell(trimmed: &str) -> (ok: bool)
    ensures
        ok == valid_backtick_cell_bytes_spec(vstd::utf8::encode_utf8(trimmed@)),
{
    is_valid_backtick_cell_bytes(trimmed.as_bytes())
}

pub fn admit_license_inventory(f: &LicenseInventoryFacts) -> (ok: bool)
    ensures
        ok
            == (f.resolved_packages_nonempty
                && f.table_header_present
                && f.unlicensed_packages == 0
                && f.malformed_table_rows == 0
                && f.duplicate_table_rows == 0
                && f.unsorted_table_rows == 0
                && f.missing_packages == 0
                && f.extra_packages == 0
                && f.mismatched_licenses == 0),
{
    f.resolved_packages_nonempty
        && f.table_header_present
        && f.unlicensed_packages == 0
        && f.malformed_table_rows == 0
        && f.duplicate_table_rows == 0
        && f.unsorted_table_rows == 0
        && f.missing_packages == 0
        && f.extra_packages == 0
        && f.mismatched_licenses == 0
}

pub open spec fn is_ascii_digit_byte_spec(b: u8) -> bool {
    48u8 <= b && b <= 57u8
}

pub open spec fn is_prerelease_tag_byte_spec(b: u8) -> bool {
    (48u8 <= b && b <= 57u8)
        || (65u8 <= b && b <= 90u8)
        || (97u8 <= b && b <= 122u8)
        || b == 46u8
        || b == 45u8
}

pub open spec fn valid_release_tag_at_spec(
    b: Seq<u8>,
    dot1: int,
    dot2: int,
    dash: int,
) -> bool {
    b.len() >= 6
        && b[0] == 118u8
        && 2 <= dot1
        && dot1 + 1 < dot2
        && dot2 + 1 < dash
        && dash <= b.len()
        && b[dot1] == 46u8
        && b[dot2] == 46u8
        && (forall|i: int| 1 <= i < dot1 ==> is_ascii_digit_byte_spec(#[trigger] b[i]))
        && (forall|i: int| dot1 + 1 <= i < dot2 ==> is_ascii_digit_byte_spec(#[trigger] b[i]))
        && (forall|i: int| dot2 + 1 <= i < dash ==> is_ascii_digit_byte_spec(#[trigger] b[i]))
        && (dash == b.len()
            || (dash + 1 < b.len()
                && b[dash] == 45u8
                && (forall|i: int|
                    dash + 1 <= i < b.len() ==> is_prerelease_tag_byte_spec(#[trigger] b[i]))))
}

pub open spec fn valid_release_tag_bytes_spec(b: Seq<u8>) -> bool {
    exists|dot1: int, dot2: int, dash: int| #[trigger]
        valid_release_tag_at_spec(b, dot1, dot2, dash)
}

pub open spec fn release_tag_is_prerelease_bytes_spec(b: Seq<u8>) -> bool {
    exists|dot1: int, dot2: int, dash: int|
        #[trigger] valid_release_tag_at_spec(b, dot1, dot2, dash) && dash < b.len()
}

pub fn parse_release_tag_bytes(bytes: &[u8]) -> (res: (bool, bool))
    ensures
        res.0 == valid_release_tag_bytes_spec(bytes@),
        res.0 ==> (res.1 == release_tag_is_prerelease_bytes_spec(bytes@)),
        !res.0 ==> !res.1,
{
    if bytes.len() < 6 || bytes[0] != 118u8 {
        return (false, false);
    }
    let mut p1: usize = 1;
    while p1 < bytes.len() && 48u8 <= bytes[p1] && bytes[p1] <= 57u8
        invariant
            1 <= p1 <= bytes.len(),
            bytes.len() >= 6,
            bytes@[0] == 118u8,
            forall|j: int| 1 <= j < p1 ==> is_ascii_digit_byte_spec(#[trigger] bytes@[j]),
        decreases bytes.len() - p1,
    {
        p1 = p1 + 1;
    }
    if p1 < 2 || p1 >= bytes.len() || bytes[p1] != 46u8 {
        proof {
            assert forall|d1: int, d2: int, dsh: int|
                !#[trigger] valid_release_tag_at_spec(bytes@, d1, d2, dsh) by {
                if valid_release_tag_at_spec(bytes@, d1, d2, dsh) {
                    if d1 < p1 as int {
                        assert(is_ascii_digit_byte_spec(bytes@[d1]));
                    } else if d1 > p1 as int {
                        assert(is_ascii_digit_byte_spec(bytes@[p1 as int]));
                    }
                }
            };
        }
        return (false, false);
    }

    let mut p2: usize = p1 + 1;
    while p2 < bytes.len() && 48u8 <= bytes[p2] && bytes[p2] <= 57u8
        invariant
            p1 + 1 <= p2 <= bytes.len(),
            2 <= p1 < bytes.len(),
            bytes@[0] == 118u8,
            bytes@[p1 as int] == 46u8,
            forall|j: int| 1 <= j < p1 ==> is_ascii_digit_byte_spec(#[trigger] bytes@[j]),
            forall|j: int| p1 + 1 <= j < p2 ==> is_ascii_digit_byte_spec(#[trigger] bytes@[j]),
        decreases bytes.len() - p2,
    {
        p2 = p2 + 1;
    }
    if p2 <= p1 + 1 || p2 >= bytes.len() || bytes[p2] != 46u8 {
        proof {
            assert forall|d1: int, d2: int, dsh: int|
                !#[trigger] valid_release_tag_at_spec(bytes@, d1, d2, dsh) by {
                if valid_release_tag_at_spec(bytes@, d1, d2, dsh) {
                    if d1 < p1 as int {
                        assert(is_ascii_digit_byte_spec(bytes@[d1]));
                    } else if d1 > p1 as int {
                        assert(is_ascii_digit_byte_spec(bytes@[p1 as int]));
                    } else {
                        if d2 < p2 as int {
                            assert(is_ascii_digit_byte_spec(bytes@[d2]));
                        } else if d2 > p2 as int {
                            assert(is_ascii_digit_byte_spec(bytes@[p2 as int]));
                        }
                    }
                }
            };
        }
        return (false, false);
    }

    let mut p3: usize = p2 + 1;
    while p3 < bytes.len() && 48u8 <= bytes[p3] && bytes[p3] <= 57u8
        invariant
            p2 + 1 <= p3 <= bytes.len(),
            2 <= p1 < p2,
            p2 < bytes.len(),
            bytes@[0] == 118u8,
            bytes@[p1 as int] == 46u8,
            bytes@[p2 as int] == 46u8,
            forall|j: int| 1 <= j < p1 ==> is_ascii_digit_byte_spec(#[trigger] bytes@[j]),
            forall|j: int| p1 + 1 <= j < p2 ==> is_ascii_digit_byte_spec(#[trigger] bytes@[j]),
            forall|j: int| p2 + 1 <= j < p3 ==> is_ascii_digit_byte_spec(#[trigger] bytes@[j]),
        decreases bytes.len() - p3,
    {
        p3 = p3 + 1;
    }
    if p3 <= p2 + 1 {
        proof {
            assert forall|d1: int, d2: int, dsh: int|
                !#[trigger] valid_release_tag_at_spec(bytes@, d1, d2, dsh) by {
                if valid_release_tag_at_spec(bytes@, d1, d2, dsh) {
                    if d1 < p1 as int {
                        assert(is_ascii_digit_byte_spec(bytes@[d1]));
                    } else if d1 > p1 as int {
                        assert(is_ascii_digit_byte_spec(bytes@[p1 as int]));
                    } else if d2 < p2 as int {
                        assert(is_ascii_digit_byte_spec(bytes@[d2]));
                    } else if d2 > p2 as int {
                        assert(is_ascii_digit_byte_spec(bytes@[p2 as int]));
                    } else {
                        assert(is_ascii_digit_byte_spec(bytes@[p3 as int]));
                    }
                }
            };
        }
        return (false, false);
    }

    if p3 == bytes.len() {
        proof {
            assert(valid_release_tag_at_spec(bytes@, p1 as int, p2 as int, p3 as int));
            assert forall|d1: int, d2: int, dsh: int|
                #[trigger] valid_release_tag_at_spec(bytes@, d1, d2, dsh)
                implies dsh == bytes@.len() by {
                if d1 < p1 as int {
                    assert(is_ascii_digit_byte_spec(bytes@[d1]));
                } else if d1 > p1 as int {
                    assert(is_ascii_digit_byte_spec(bytes@[p1 as int]));
                } else if d2 < p2 as int {
                    assert(is_ascii_digit_byte_spec(bytes@[d2]));
                } else if d2 > p2 as int {
                    assert(is_ascii_digit_byte_spec(bytes@[p2 as int]));
                } else if dsh < p3 as int {
                    assert(is_ascii_digit_byte_spec(bytes@[dsh]));
                }
            };
        }
        return (true, false);
    }

    if bytes[p3] != 45u8 || p3 + 1 >= bytes.len() {
        proof {
            assert forall|d1: int, d2: int, dsh: int|
                !#[trigger] valid_release_tag_at_spec(bytes@, d1, d2, dsh) by {
                if valid_release_tag_at_spec(bytes@, d1, d2, dsh) {
                    if d1 < p1 as int {
                        assert(is_ascii_digit_byte_spec(bytes@[d1]));
                    } else if d1 > p1 as int {
                        assert(is_ascii_digit_byte_spec(bytes@[p1 as int]));
                    } else if d2 < p2 as int {
                        assert(is_ascii_digit_byte_spec(bytes@[d2]));
                    } else if d2 > p2 as int {
                        assert(is_ascii_digit_byte_spec(bytes@[p2 as int]));
                    } else if dsh < p3 as int {
                        assert(is_ascii_digit_byte_spec(bytes@[dsh]));
                    } else if dsh > p3 as int {
                        assert(is_ascii_digit_byte_spec(bytes@[p3 as int]));
                    }
                }
            };
        }
        return (false, false);
    }

    let mut k: usize = p3 + 1;
    while k < bytes.len()
        invariant
            p3 + 1 <= k <= bytes.len(),
            2 <= p1 < p2,
            p2 + 1 < p3,
            p3 + 1 < bytes.len(),
            bytes@[0] == 118u8,
            bytes@[p1 as int] == 46u8,
            bytes@[p2 as int] == 46u8,
            bytes@[p3 as int] == 45u8,
            forall|j: int| 1 <= j < p1 ==> is_ascii_digit_byte_spec(#[trigger] bytes@[j]),
            forall|j: int| p1 + 1 <= j < p2 ==> is_ascii_digit_byte_spec(#[trigger] bytes@[j]),
            forall|j: int| p2 + 1 <= j < p3 ==> is_ascii_digit_byte_spec(#[trigger] bytes@[j]),
            forall|j: int| p3 + 1 <= j < k ==> is_prerelease_tag_byte_spec(#[trigger] bytes@[j]),
        decreases bytes.len() - k,
    {
        let b = bytes[k];
        let ok_b = (48u8 <= b && b <= 57u8)
            || (65u8 <= b && b <= 90u8)
            || (97u8 <= b && b <= 122u8)
            || b == 46u8
            || b == 45u8;
        if !ok_b {
            proof {
                assert forall|d1: int, d2: int, dsh: int|
                    !#[trigger] valid_release_tag_at_spec(bytes@, d1, d2, dsh) by {
                    if valid_release_tag_at_spec(bytes@, d1, d2, dsh) {
                        if d1 < p1 as int {
                            assert(is_ascii_digit_byte_spec(bytes@[d1]));
                        } else if d1 > p1 as int {
                            assert(is_ascii_digit_byte_spec(bytes@[p1 as int]));
                        } else if d2 < p2 as int {
                            assert(is_ascii_digit_byte_spec(bytes@[d2]));
                        } else if d2 > p2 as int {
                            assert(is_ascii_digit_byte_spec(bytes@[p2 as int]));
                        } else if dsh < p3 as int {
                            assert(is_ascii_digit_byte_spec(bytes@[dsh]));
                        } else if dsh > p3 as int {
                            assert(is_ascii_digit_byte_spec(bytes@[p3 as int]));
                        } else {
                            assert(is_prerelease_tag_byte_spec(bytes@[k as int]));
                        }
                    }
                };
            }
            return (false, false);
        }
        k = k + 1;
    }

    proof {
        assert(valid_release_tag_at_spec(bytes@, p1 as int, p2 as int, p3 as int));
    }
    (true, true)
}

pub fn parse_release_tag(tag: &str) -> (res: (bool, bool))
    ensures
        res.0 == valid_release_tag_bytes_spec(vstd::utf8::encode_utf8(tag@)),
        res.0 ==> (res.1 == release_tag_is_prerelease_bytes_spec(vstd::utf8::encode_utf8(tag@))),
        !res.0 ==> !res.1,
{
    parse_release_tag_bytes(tag.as_bytes())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReleaseTagFacts {
    pub tag_format_valid: bool,
    pub tag_is_prerelease: bool,
    pub plugin_manifest_matches_tag: bool,
    pub claude_manifests_omit_version: bool,
    pub crate_version_matches_tag: bool,
    pub git_object_is_annotated_tag: bool,
    pub head_oid_valid: bool,
    pub tagged_commit_matches_head: bool,
    pub head_is_main_ancestor: bool,
    pub has_completed_passing_check_run: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseTagVerdict {
    AdmitStable,
    AdmitPrerelease,
    Refuse,
}

pub open spec fn release_tag_admitted_spec(f: &ReleaseTagFacts) -> bool {
    f.tag_format_valid
        && f.plugin_manifest_matches_tag
        && f.claude_manifests_omit_version
        && f.crate_version_matches_tag
        && f.git_object_is_annotated_tag
        && f.head_oid_valid
        && f.tagged_commit_matches_head
        && f.head_is_main_ancestor
        && f.has_completed_passing_check_run
}

pub fn decide_release_tag(f: &ReleaseTagFacts) -> (verdict: ReleaseTagVerdict)
    ensures
        (verdict == ReleaseTagVerdict::AdmitStable)
            <==> (release_tag_admitted_spec(f) && !f.tag_is_prerelease),
        (verdict == ReleaseTagVerdict::AdmitPrerelease)
            <==> (release_tag_admitted_spec(f) && f.tag_is_prerelease),
        (verdict == ReleaseTagVerdict::Refuse) <==> !release_tag_admitted_spec(f),
{
    let ok = f.tag_format_valid
        && f.plugin_manifest_matches_tag
        && f.claude_manifests_omit_version
        && f.crate_version_matches_tag
        && f.git_object_is_annotated_tag
        && f.head_oid_valid
        && f.tagged_commit_matches_head
        && f.head_is_main_ancestor
        && f.has_completed_passing_check_run;
    if !ok {
        ReleaseTagVerdict::Refuse
    } else if f.tag_is_prerelease {
        ReleaseTagVerdict::AdmitPrerelease
    } else {
        ReleaseTagVerdict::AdmitStable
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReleasePublishFacts {
    pub tag_format_valid: bool,
    pub tag_is_prerelease: bool,
    pub prerelease_arg_valid: bool,
    pub prerelease_arg_matches_tag: bool,
    pub linux_binary_present: bool,
    pub linux_sha256_matches: bool,
    pub macos_binary_present: bool,
    pub macos_sha256_matches: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleasePublishVerdict {
    PublishStable,
    PublishPrerelease,
    Refuse,
}

pub open spec fn release_publish_admitted_spec(f: &ReleasePublishFacts) -> bool {
    f.tag_format_valid
        && f.prerelease_arg_valid
        && f.prerelease_arg_matches_tag
        && f.linux_binary_present
        && f.linux_sha256_matches
        && f.macos_binary_present
        && f.macos_sha256_matches
}

pub fn decide_release_publish(f: &ReleasePublishFacts) -> (verdict: ReleasePublishVerdict)
    ensures
        (verdict == ReleasePublishVerdict::PublishStable)
            <==> (release_publish_admitted_spec(f) && !f.tag_is_prerelease),
        (verdict == ReleasePublishVerdict::PublishPrerelease)
            <==> (release_publish_admitted_spec(f) && f.tag_is_prerelease),
        (verdict == ReleasePublishVerdict::Refuse) <==> !release_publish_admitted_spec(f),
{
    let ok = f.tag_format_valid
        && f.prerelease_arg_valid
        && f.prerelease_arg_matches_tag
        && f.linux_binary_present
        && f.linux_sha256_matches
        && f.macos_binary_present
        && f.macos_sha256_matches;
    if !ok {
        ReleasePublishVerdict::Refuse
    } else if f.tag_is_prerelease {
        ReleasePublishVerdict::PublishPrerelease
    } else {
        ReleasePublishVerdict::PublishStable
    }
}

pub fn admit_auto_merge_inputs(
    repo_nonempty: bool,
    pr_id_nonempty: bool,
    pr_number_digits: bool,
    head_sha_valid: bool,
) -> (ok: bool)
    ensures
        ok == (repo_nonempty && pr_id_nonempty && pr_number_digits && head_sha_valid),
{
    repo_nonempty && pr_id_nonempty && pr_number_digits && head_sha_valid
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LandedPollStep {
    Merged,
    StopNoMerge,
    WaitRetry,
}

pub fn decide_landed_poll_step(
    merged: bool,
    state_is_open: bool,
    has_auto_merge: bool,
    check_still_running_for_head: bool,
    stop_when_check_running: bool,
) -> (step: LandedPollStep)
    ensures
        (step == LandedPollStep::Merged) <==> merged,
        (step == LandedPollStep::StopNoMerge)
            <==> (!merged
                && (!state_is_open
                    || !has_auto_merge
                    || (stop_when_check_running && check_still_running_for_head))),
        (step == LandedPollStep::WaitRetry)
            <==> (!merged
                && state_is_open
                && has_auto_merge
                && !(stop_when_check_running && check_still_running_for_head)),
{
    if merged {
        LandedPollStep::Merged
    } else if !state_is_open
        || !has_auto_merge
        || (stop_when_check_running && check_still_running_for_head)
    {
        LandedPollStep::StopNoMerge
    } else {
        LandedPollStep::WaitRetry
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LandedCheckFacts {
    pub head_sha_valid: bool,
    pub merge_sha_valid: bool,
    pub tip_sha_valid: bool,
    pub target_matches_rechecked_tip: bool,
    pub existing_workflow_runs: usize,
    pub existing_check_runs: usize,
    pub first_parent_sha_valid: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LandedCheckVerdict {
    Dispatch,
    AlreadyCheckedOrMoved,
    InvalidInput,
}

pub fn decide_landed_check_dispatch(f: &LandedCheckFacts) -> (verdict: LandedCheckVerdict)
    ensures
        (verdict == LandedCheckVerdict::Dispatch)
            <==> (f.head_sha_valid
                && f.merge_sha_valid
                && f.tip_sha_valid
                && f.target_matches_rechecked_tip
                && f.existing_workflow_runs == 0
                && f.existing_check_runs == 0
                && f.first_parent_sha_valid),
        (verdict == LandedCheckVerdict::AlreadyCheckedOrMoved)
            <==> (f.head_sha_valid
                && f.merge_sha_valid
                && f.tip_sha_valid
                && (!f.target_matches_rechecked_tip
                    || f.existing_workflow_runs > 0
                    || f.existing_check_runs > 0)),
        (verdict == LandedCheckVerdict::InvalidInput)
            <==> (!f.head_sha_valid
                || !f.merge_sha_valid
                || !f.tip_sha_valid
                || (f.target_matches_rechecked_tip
                    && f.existing_workflow_runs == 0
                    && f.existing_check_runs == 0
                    && !f.first_parent_sha_valid)),
{
    if !f.head_sha_valid || !f.merge_sha_valid || !f.tip_sha_valid {
        LandedCheckVerdict::InvalidInput
    } else if !f.target_matches_rechecked_tip
        || f.existing_workflow_runs > 0
        || f.existing_check_runs > 0
    {
        LandedCheckVerdict::AlreadyCheckedOrMoved
    } else if !f.first_parent_sha_valid {
        LandedCheckVerdict::InvalidInput
    } else {
        LandedCheckVerdict::Dispatch
    }
}

pub fn admit_documented_proven_functions(
    proven_inventory_nonempty: bool,
    missing_documented_functions: usize,
) -> (ok: bool)
    ensures
        ok == (proven_inventory_nonempty && missing_documented_functions == 0),
{
    proven_inventory_nonempty && missing_documented_functions == 0
}

} // verus!
