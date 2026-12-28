//! Formal verification of safe identifiers and project-relative paths.
#![allow(unexpected_cfgs)]
use vstd::prelude::*;

verus! {

pub open spec fn is_ascii_alnum_or_underscore(b: u8) -> bool {
    (48u8 <= b && b <= 57u8)
        || (65u8 <= b && b <= 90u8)
        || (97u8 <= b && b <= 122u8)
        || b == 95u8
}

pub open spec fn is_safe_id_byte_spec(b: u8) -> bool {
    is_ascii_alnum_or_underscore(b) || b == 45u8
}

pub open spec fn valid_safe_id_bytes_spec(s: Seq<u8>) -> bool {
    1 <= s.len()
        && s.len() <= 128
        && is_ascii_alnum_or_underscore(s[0])
        && (forall|i: int| 0 <= i < s.len() ==> is_safe_id_byte_spec(#[trigger] s[i]))
}

pub fn is_valid_safe_id_bytes(bytes: &[u8]) -> (ok: bool)
    ensures
        ok == valid_safe_id_bytes_spec(bytes@),
        ok ==> bytes@.len() > 0
            && bytes@ != seq![46u8]
            && bytes@ != seq![46u8, 46u8]
            && (forall|i: int|
                0 <= i < bytes@.len() ==> bytes@[i] != 47u8 && bytes@[i] != 92u8 && bytes@[i] != 58u8),
{
    if bytes.len() == 0 || bytes.len() > 128 {
        return false;
    }
    let first = bytes[0];
    let first_ok = (48u8 <= first && first <= 57u8)
        || (65u8 <= first && first <= 90u8)
        || (97u8 <= first && first <= 122u8)
        || first == 95u8;
    if !first_ok {
        return false;
    }
    let mut idx: usize = 0;
    while idx < bytes.len()
        invariant
            0 <= idx <= bytes.len(),
            1 <= bytes.len() <= 128,
            is_ascii_alnum_or_underscore(bytes@[0]),
            forall|j: int| 0 <= j < idx ==> is_safe_id_byte_spec(#[trigger] bytes@[j]),
        decreases bytes.len() - idx,
    {
        let b = bytes[idx];
        let allowed = (48u8 <= b && b <= 57u8)
            || (65u8 <= b && b <= 90u8)
            || (97u8 <= b && b <= 122u8)
            || b == 95u8
            || b == 45u8;
        if !allowed {
            return false;
        }
        idx = idx + 1;
    }
    proof {
        assert(bytes@[0] != 46u8);
        assert(bytes@ != seq![46u8]);
        assert(bytes@ != seq![46u8, 46u8]);
        assert forall|i: int| 0 <= i < bytes@.len() implies bytes@[i] != 47u8 && bytes@[i] != 92u8 && bytes@[i] != 58u8 by {
            assert(is_safe_id_byte_spec(bytes@[i]));
        }
    }
    true
}

pub fn is_valid_safe_id(id: &str) -> (ok: bool)
    ensures
        ok == valid_safe_id_bytes_spec(vstd::utf8::encode_utf8(id@)),
{
    is_valid_safe_id_bytes(id.as_bytes())
}

pub open spec fn git_metadata_spec(comp: Seq<u8>) -> bool {
    comp.len() == 4
        && comp[0] == 46u8
        && (comp[1] == 103u8 || comp[1] == 71u8)
        && (comp[2] == 105u8 || comp[2] == 73u8)
        && (comp[3] == 116u8 || comp[3] == 84u8)
}

pub open spec fn safe_path_byte_spec(b: u8) -> bool {
    32u8 <= b && b <= 126u8 && b != 92u8 && b != 58u8
}

pub open spec fn is_component_range(s: Seq<u8>, start: int, end: int) -> bool {
    0 <= start
        && start <= end
        && end <= s.len()
        && (start == 0 || s[start - 1] == 47u8)
        && (end == s.len() || s[end] == 47u8)
        && (forall|k: int| start <= k < end ==> s[k] != 47u8)
}

pub open spec fn valid_component_spec(comp: Seq<u8>) -> bool {
    comp.len() > 0
        && comp != seq![46u8]
        && comp != seq![46u8, 46u8]
        && !git_metadata_spec(comp)
}

pub open spec fn valid_relative_path_bytes_spec(s: Seq<u8>, allow_dot: bool) -> bool {
    if allow_dot && s == seq![46u8] {
        true
    } else {
        1 <= s.len()
            && s.len() <= 4096
            && (forall|i: int| 0 <= i < s.len() ==> safe_path_byte_spec(#[trigger] s[i]))
            && (forall|a: int, b: int|
                #[trigger] is_component_range(s, a, b) ==> valid_component_spec(s.subrange(a, b)))
    }
}

fn check_segment(bytes: &[u8], start: usize, end: usize) -> (ok: bool)
    requires
        start <= end,
        end <= bytes.len(),
    ensures
        ok == valid_component_spec(bytes@.subrange(start as int, end as int)),
{
    let len = end - start;
    if len == 0 {
        return false;
    }
    if len == 1 && bytes[start] == 46u8 {
        assert(bytes@.subrange(start as int, end as int) =~= seq![46u8]);
        return false;
    }
    if len == 2 && bytes[start] == 46u8 && bytes[start + 1] == 46u8 {
        assert(bytes@.subrange(start as int, end as int) =~= seq![46u8, 46u8]);
        return false;
    }
    if len == 4
        && bytes[start] == 46u8
        && (bytes[start + 1] == 103u8 || bytes[start + 1] == 71u8)
        && (bytes[start + 2] == 105u8 || bytes[start + 2] == 73u8)
        && (bytes[start + 3] == 116u8 || bytes[start + 3] == 84u8)
    {
        assert(git_metadata_spec(bytes@.subrange(start as int, end as int)));
        return false;
    }
    proof {
        let sub = bytes@.subrange(start as int, end as int);
        assert(sub.len() == len as int);
        if sub == seq![46u8] {
            assert(sub[0] == bytes@[start as int]);
            assert(len == 1 && bytes@[start as int] == 46u8);
        }
        if sub == seq![46u8, 46u8] {
            assert(sub[0] == bytes@[start as int]);
            assert(sub[1] == bytes@[(start + 1) as int]);
            assert(len == 2 && bytes@[start as int] == 46u8 && bytes@[(start + 1) as int] == 46u8);
        }
        if git_metadata_spec(sub) {
            assert(sub[0] == bytes@[start as int]);
            assert(sub[1] == bytes@[(start + 1) as int]);
            assert(sub[2] == bytes@[(start + 2) as int]);
            assert(sub[3] == bytes@[(start + 3) as int]);
        }
    }
    true
}

pub fn is_valid_relative_path_bytes(bytes: &[u8], allow_dot: bool) -> (ok: bool)
    ensures
        ok == valid_relative_path_bytes_spec(bytes@, allow_dot),
{
    if allow_dot && bytes.len() == 1 && bytes[0] == 46u8 {
        assert(bytes@ =~= seq![46u8]);
        return true;
    }
    if bytes.len() == 0 || bytes.len() > 4096 {
        proof {
            if allow_dot && bytes@ == seq![46u8] {
                assert(false);
            }
        }
        return false;
    }
    if allow_dot && bytes.len() == 1 {
        proof {
            assert(bytes@[0] != 46u8);
            assert(bytes@ != seq![46u8]);
        }
    }
    let mut i: usize = 0;
    while i < bytes.len()
        invariant
            0 <= i <= bytes.len(),
            1 <= bytes.len() <= 4096,
            !(allow_dot && bytes@ == seq![46u8]),
            forall|j: int| 0 <= j < i ==> safe_path_byte_spec(#[trigger] bytes@[j]),
        decreases bytes.len() - i,
    {
        let b = bytes[i];
        if b < 32u8 || b > 126u8 || b == 92u8 || b == 58u8 {
            proof {
                assert(!safe_path_byte_spec(bytes@[i as int]));
            }
            return false;
        }
        i = i + 1;
    }

    let mut seg_start: usize = 0;
    let mut pos: usize = 0;
    while pos < bytes.len()
        invariant
            0 <= seg_start <= pos <= bytes.len(),
            1 <= bytes.len() <= 4096,
            !(allow_dot && bytes@ == seq![46u8]),
            forall|j: int| 0 <= j < bytes.len() ==> safe_path_byte_spec(#[trigger] bytes@[j]),
            seg_start == 0 || bytes@[seg_start - 1] == 47u8,
            forall|k: int| (seg_start as int) <= k < (pos as int) ==> bytes@[k] != 47u8,
            forall|a: int, b: int|
                #[trigger] is_component_range(bytes@, a, b) && a < (seg_start as int)
                    ==> valid_component_spec(bytes@.subrange(a, b)),
        decreases bytes.len() - pos,
    {
        if bytes[pos] == 47u8 {
            if !check_segment(bytes, seg_start, pos) {
                proof {
                    assert(is_component_range(bytes@, seg_start as int, pos as int));
                }
                return false;
            }
            proof {
                let old_start = seg_start as int;
                let cur = pos as int;
                let next_start = cur + 1;
                assert forall|a: int, b: int|
                    #[trigger] is_component_range(bytes@, a, b) && a < next_start
                    implies valid_component_spec(bytes@.subrange(a, b)) by
                {
                    if a < old_start {
                    } else {
                        if a > old_start {
                            assert(old_start <= a - 1 && a - 1 < cur);
                            assert(bytes@[a - 1] != 47u8);
                        }
                        assert(a == old_start);
                        if b < cur {
                            assert(old_start <= b && b < cur);
                            assert(bytes@[b] != 47u8);
                        }
                        if b > cur {
                            assert(a <= cur && cur < b);
                            assert(bytes@[cur] != 47u8);
                        }
                        assert(b == cur);
                    }
                }
            }
            seg_start = pos + 1;
        }
        pos = pos + 1;
    }
    if !check_segment(bytes, seg_start, bytes.len()) {
        proof {
            assert(is_component_range(bytes@, seg_start as int, bytes.len() as int));
        }
        return false;
    }
    proof {
        assert forall|a: int, b: int|
            #[trigger] is_component_range(bytes@, a, b)
            implies valid_component_spec(bytes@.subrange(a, b)) by
        {
            if a < (seg_start as int) {
            } else {
                if a > (seg_start as int) {
                    assert((seg_start as int) <= a - 1 && a - 1 < (bytes.len() as int));
                    assert(bytes@[a - 1] != 47u8);
                }
                assert(a == (seg_start as int));
                if b < (bytes.len() as int) {
                    assert((seg_start as int) <= b && b < (bytes.len() as int));
                    assert(bytes@[b] != 47u8);
                }
                assert(b == (bytes.len() as int));
            }
        }
    }
    true
}

pub fn is_valid_relative_path(rel: &str, allow_dot: bool) -> (ok: bool)
    ensures
        ok == valid_relative_path_bytes_spec(vstd::utf8::encode_utf8(rel@), allow_dot),
{
    is_valid_relative_path_bytes(rel.as_bytes(), allow_dot)
}

/// Decides whether a workspace directory entry should be skipped during
/// recursive file scans or disposable workspace copies.
/// A `target` directory is skipped only when Cargo marked it with `CACHEDIR.TAG`,
/// so ordinary Rust source modules named `target/` are still scanned.
pub fn should_skip_workspace_dir(
    rel_parent: &str,
    dir_name: &str,
    has_cachedir_tag: bool,
) -> (skip: bool)
    ensures
        skip
            == (dir_name@ == ".git"@
                || (dir_name@ == "target"@ && has_cachedir_tag)
                || dir_name@ == "node_modules"@
                || dir_name@ == "__pycache__"@
                || (rel_parent@ == ".chrono-harness"@
                    && (dir_name@ == "state"@ || dir_name@ == "bin"@))),
{
    dir_name == ".git"
        || (dir_name == "target" && has_cachedir_tag)
        || dir_name == "node_modules"
        || dir_name == "__pycache__"
        || (rel_parent == ".chrono-harness" && (dir_name == "state" || dir_name == "bin"))
}

} // verus!
