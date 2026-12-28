//! Formal verification of local check adjudication, Chrono Harness process receipts,
//! clean worktree artifact allowances, Git object IDs, Verus JSON outcomes, and
//! digest-pinned GHCR rehearsal image references.
#![allow(unexpected_cfgs)]
use vstd::prelude::*;

verus! {

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalCheckVerdict {
    Passed,
    UnverifiedEmptySelection,
    Failed,
}

pub open spec fn all_receipts_passed_spec(receipts: Seq<bool>) -> bool {
    forall|i: int| 0 <= i < receipts.len() ==> receipts[i] == true
}

/// A local check passes iff at least one operation was selected and every
/// selected operation has a matching passing receipt. Selecting zero operations
/// yields `UnverifiedEmptySelection` (exit 3), never `Passed`.
pub fn adjudicate_local_check(
    selected_operations: usize,
    receipts_passing: &[bool],
) -> (verdict: LocalCheckVerdict)
    ensures
        (verdict == LocalCheckVerdict::Passed)
            == (selected_operations > 0
                && receipts_passing@.len() == (selected_operations as int)
                && all_receipts_passed_spec(receipts_passing@)),
        (verdict == LocalCheckVerdict::UnverifiedEmptySelection)
            == (selected_operations == 0 && receipts_passing@.len() == 0),
{
    if selected_operations == 0 {
        if receipts_passing.len() == 0 {
            return LocalCheckVerdict::UnverifiedEmptySelection;
        } else {
            return LocalCheckVerdict::Failed;
        }
    }
    if receipts_passing.len() != selected_operations {
        return LocalCheckVerdict::Failed;
    }
    let mut i: usize = 0;
    while i < receipts_passing.len()
        invariant
            0 <= i <= receipts_passing.len(),
            selected_operations > 0,
            receipts_passing.len() == selected_operations,
            forall|j: int| 0 <= j < i ==> receipts_passing@[j] == true,
        decreases receipts_passing.len() - i,
    {
        if !receipts_passing[i] {
            return LocalCheckVerdict::Failed;
        }
        i = i + 1;
    }
    LocalCheckVerdict::Passed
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
                && rec.subrange(3, rec.len() as int) == vstd::utf8::encode_utf8((#[trigger] exact_allow[k])@))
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
    s.len() >= 81
        && s.subrange(0, 8) == ghcr_prefix_spec()
        && s.subrange((s.len() - 72) as int, (s.len() - 64) as int) == sha256_sep_spec()
        && (forall|i: int| 8 <= i < s.len() - 72 ==> is_ghcr_repo_byte_spec(#[trigger] s[i]))
        && (forall|i: int| s.len() - 64 <= i < s.len() ==> is_lower_hex_spec(#[trigger] s[i]))
}

pub fn is_valid_ghcr_digest_image_bytes(bytes: &[u8]) -> (ok: bool)
    ensures
        ok == valid_ghcr_digest_image_bytes_spec(bytes@),
{
    if bytes.len() < 81 {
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
    let mut i: usize = 8;
    while i < sep_start
        invariant
            8 <= i <= sep_start,
            bytes.len() >= 81,
            sep_start == bytes.len() - 72,
            forall|j: int| 8 <= j < i ==> is_ghcr_repo_byte_spec(#[trigger] bytes@[j]),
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
        i = i + 1;
    }
    let hex_start = bytes.len() - 64;
    let mut h: usize = hex_start;
    while h < bytes.len()
        invariant
            hex_start <= h <= bytes.len(),
            bytes.len() >= 81,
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

/// Validates a digest-pinned public GHCR image (`ghcr.io/<repo>@sha256:<64-lower-hex>`).
pub fn is_valid_ghcr_digest_image(image: &str) -> (ok: bool)
    ensures
        ok == valid_ghcr_digest_image_bytes_spec(vstd::utf8::encode_utf8(image@)),
{
    is_valid_ghcr_digest_image_bytes(image.as_bytes())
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

} // verus!
