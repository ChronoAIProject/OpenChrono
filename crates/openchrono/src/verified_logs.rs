//! Formal verification of log field allowlists, declared-list membership,
//! second-barrier pattern checks, group caps, and record conservation.
#![allow(unexpected_cfgs)]
use vstd::prelude::*;

verus! {

pub const MAX_EVENT_LEN: usize = 64;
pub const MAX_METHOD_LEN: usize = 7;
pub const MAX_ROUTE_LEN: usize = 96;
pub const MAX_ROUTE_SEGMENT_LEN: usize = 32;
pub const MAX_LOG_GROUPS: usize = 32;
pub const MAX_DECLARED_ALLOWLIST: usize = 4096;

pub open spec fn safe_http_method_bytes_spec(m: Seq<u8>) -> bool {
    m == seq![71u8, 69u8, 84u8]
        || m == seq![72u8, 69u8, 65u8, 68u8]
        || m == seq![80u8, 79u8, 83u8, 84u8]
        || m == seq![80u8, 85u8, 84u8]
        || m == seq![80u8, 65u8, 84u8, 67u8, 72u8]
        || m == seq![68u8, 69u8, 76u8, 69u8, 84u8, 69u8]
        || m == seq![79u8, 80u8, 84u8, 73u8, 79u8, 78u8, 83u8]
}

pub fn is_safe_http_method_bytes(bytes: &[u8]) -> (ok: bool)
    ensures
        ok == safe_http_method_bytes_spec(bytes@),
        ok ==> 3 <= bytes@.len() <= (MAX_METHOD_LEN as int),
{
    let is_get = bytes.len() == 3 && bytes[0] == 71u8 && bytes[1] == 69u8 && bytes[2] == 84u8;
    let is_put = bytes.len() == 3 && bytes[0] == 80u8 && bytes[1] == 85u8 && bytes[2] == 84u8;
    let is_head = bytes.len() == 4
        && bytes[0] == 72u8
        && bytes[1] == 69u8
        && bytes[2] == 65u8
        && bytes[3] == 68u8;
    let is_post = bytes.len() == 4
        && bytes[0] == 80u8
        && bytes[1] == 79u8
        && bytes[2] == 83u8
        && bytes[3] == 84u8;
    let is_patch = bytes.len() == 5
        && bytes[0] == 80u8
        && bytes[1] == 65u8
        && bytes[2] == 84u8
        && bytes[3] == 67u8
        && bytes[4] == 72u8;
    let is_delete = bytes.len() == 6
        && bytes[0] == 68u8
        && bytes[1] == 69u8
        && bytes[2] == 76u8
        && bytes[3] == 69u8
        && bytes[4] == 84u8
        && bytes[5] == 69u8;
    let is_options = bytes.len() == 7
        && bytes[0] == 79u8
        && bytes[1] == 80u8
        && bytes[2] == 84u8
        && bytes[3] == 73u8
        && bytes[4] == 79u8
        && bytes[5] == 78u8
        && bytes[6] == 83u8;
    let ok = is_get || is_put || is_head || is_post || is_patch || is_delete || is_options;
    proof {
        if is_get {
            assert(bytes@ =~= seq![71u8, 69u8, 84u8]);
        }
        if is_put {
            assert(bytes@ =~= seq![80u8, 85u8, 84u8]);
        }
        if is_head {
            assert(bytes@ =~= seq![72u8, 69u8, 65u8, 68u8]);
        }
        if is_post {
            assert(bytes@ =~= seq![80u8, 79u8, 83u8, 84u8]);
        }
        if is_patch {
            assert(bytes@ =~= seq![80u8, 65u8, 84u8, 67u8, 72u8]);
        }
        if is_delete {
            assert(bytes@ =~= seq![68u8, 69u8, 76u8, 69u8, 84u8, 69u8]);
        }
        if is_options {
            assert(bytes@ =~= seq![79u8, 80u8, 84u8, 73u8, 79u8, 78u8, 83u8]);
        }
    }
    ok
}

pub fn is_safe_http_method(method: &str) -> (ok: bool)
    ensures
        ok == safe_http_method_bytes_spec(vstd::utf8::encode_utf8(method@)),
        ok ==> 3 <= vstd::utf8::encode_utf8(method@).len() <= (MAX_METHOD_LEN as int),
{
    is_safe_http_method_bytes(method.as_bytes())
}

pub fn is_safe_http_status(code: i64) -> (ok: bool)
    ensures
        ok == (100 <= code && code <= 599),
{
    100 <= code && code <= 599
}

pub open spec fn is_ascii_digit(b: u8) -> bool {
    48u8 <= b && b <= 57u8
}

pub open spec fn is_ascii_alpha(b: u8) -> bool {
    (65u8 <= b && b <= 90u8) || (97u8 <= b && b <= 122u8)
}

pub open spec fn is_ascii_hex(b: u8) -> bool {
    is_ascii_digit(b) || (65u8 <= b && b <= 70u8) || (97u8 <= b && b <= 102u8)
}

pub open spec fn is_ident_byte_spec(b: u8) -> bool {
    is_ascii_alpha(b) || is_ascii_digit(b) || b == 95u8
}

pub open spec fn safe_event_byte_spec(b: u8) -> bool {
    is_ascii_alpha(b) || is_ascii_digit(b) || b == 95u8 || b == 46u8 || b == 58u8 || b == 45u8
}

pub open spec fn jwt_prefix_spec(s: Seq<u8>) -> bool {
    s.len() >= 4 && s[0] == 101u8 && s[1] == 121u8 && s[2] == 74u8
}

/// Common credential prefixes (`sk_`, `pk_`, `rk_`, `ghp_`, `gho_`, `ghs_`, `AKIA`)
/// refused even if mistakenly placed in a declared allowlist.
pub open spec fn secret_token_prefix_spec(s: Seq<u8>) -> bool {
    (s.len() >= 4
        && (s[0] == 115u8 || s[0] == 112u8 || s[0] == 114u8)
        && s[1] == 107u8
        && s[2] == 95u8)
        || (s.len() >= 5
            && s[0] == 103u8
            && s[1] == 104u8
            && (s[2] == 112u8 || s[2] == 111u8 || s[2] == 115u8 || s[2] == 117u8 || s[2] == 114u8)
            && s[3] == 95u8)
        || (s.len() >= 8 && s[0] == 65u8 && s[1] == 75u8 && s[2] == 73u8 && s[3] == 65u8)
}

pub open spec fn all_hex_or_dash_spec(s: Seq<u8>) -> bool {
    forall|i: int| 0 <= i < s.len() ==> (is_ascii_hex(#[trigger] s[i]) || s[i] == 45u8)
}

pub open spec fn safe_event_bytes_spec(s: Seq<u8>) -> bool {
    1 <= s.len()
        && s.len() <= (MAX_EVENT_LEN as int)
        && is_ascii_alpha(s[0])
        && !jwt_prefix_spec(s)
        && !secret_token_prefix_spec(s)
        && !(s.len() >= 32 && all_hex_or_dash_spec(s))
        && (forall|i: int| 0 <= i < s.len() ==> safe_event_byte_spec(#[trigger] s[i]))
}

pub fn has_secret_token_prefix_bytes(bytes: &[u8]) -> (hit: bool)
    ensures
        hit == secret_token_prefix_spec(bytes@),
{
    let stripe_like = bytes.len() >= 4
        && (bytes[0] == 115u8 || bytes[0] == 112u8 || bytes[0] == 114u8)
        && bytes[1] == 107u8
        && bytes[2] == 95u8;
    let gh_like = bytes.len() >= 5
        && bytes[0] == 103u8
        && bytes[1] == 104u8
        && (bytes[2] == 112u8
            || bytes[2] == 111u8
            || bytes[2] == 115u8
            || bytes[2] == 117u8
            || bytes[2] == 114u8)
        && bytes[3] == 95u8;
    let aws_like = bytes.len() >= 8
        && bytes[0] == 65u8
        && bytes[1] == 75u8
        && bytes[2] == 73u8
        && bytes[3] == 65u8;
    stripe_like || gh_like || aws_like
}

/// Second-barrier pattern check for event identifiers: starts with an ASCII letter
/// (refusing phone/account numbers), has length 1..=64, contains no URL/whitespace/email
/// delimiters, and carries no JWT, hex-digest or secret-key prefix.
pub fn is_safe_event_bytes(bytes: &[u8]) -> (ok: bool)
    ensures
        ok == safe_event_bytes_spec(bytes@),
        ok ==> 1 <= bytes@.len() <= (MAX_EVENT_LEN as int)
            && (forall|i: int|
                0 <= i < bytes@.len() ==> bytes@[i] != 47u8
                    && bytes@[i] != 63u8
                    && bytes@[i] != 64u8
                    && bytes@[i] != 32u8),
{
    if bytes.len() == 0 || bytes.len() > MAX_EVENT_LEN {
        return false;
    }
    let b0 = bytes[0];
    let b0_ok = (65u8 <= b0 && b0 <= 90u8) || (97u8 <= b0 && b0 <= 122u8);
    if !b0_ok {
        return false;
    }
    if bytes.len() >= 4 && bytes[0] == 101u8 && bytes[1] == 121u8 && bytes[2] == 74u8 {
        return false;
    }
    if has_secret_token_prefix_bytes(bytes) {
        return false;
    }
    let mut i: usize = 0;
    let mut has_non_hex_or_dash = false;
    while i < bytes.len()
        invariant
            0 <= i <= bytes.len(),
            1 <= bytes.len() <= MAX_EVENT_LEN,
            forall|j: int| 0 <= j < i ==> safe_event_byte_spec(#[trigger] bytes@[j]),
            has_non_hex_or_dash
                == (exists|j: int|
                    0 <= j < i && !(is_ascii_hex(#[trigger] bytes@[j]) || bytes@[j] == 45u8)),
        decreases bytes.len() - i,
    {
        let b = bytes[i];
        let alpha = (65u8 <= b && b <= 90u8) || (97u8 <= b && b <= 122u8);
        let digit = 48u8 <= b && b <= 57u8;
        let allowed = alpha || digit || b == 95u8 || b == 46u8 || b == 58u8 || b == 45u8;
        if !allowed {
            return false;
        }
        let hex_or_dash =
            digit || (65u8 <= b && b <= 70u8) || (97u8 <= b && b <= 102u8) || b == 45u8;
        if !hex_or_dash {
            has_non_hex_or_dash = true;
        }
        i = i + 1;
    }
    if bytes.len() >= 32 && !has_non_hex_or_dash {
        proof {
            assert forall|j: int| 0 <= j < bytes@.len() implies (is_ascii_hex(#[trigger] bytes@[j])
                || bytes@[j] == 45u8) by {}
            assert(all_hex_or_dash_spec(bytes@));
        }
        return false;
    }
    proof {
        if bytes.len() >= 32 {
            let witness = choose|j: int|
                0 <= j < bytes@.len() && !(is_ascii_hex(#[trigger] bytes@[j]) || bytes@[j] == 45u8);
            assert(!(is_ascii_hex(bytes@[witness]) || bytes@[witness] == 45u8));
            assert(!all_hex_or_dash_spec(bytes@));
        }
        assert forall|j: int| 0 <= j < bytes@.len() implies bytes@[j] != 47u8
            && bytes@[j] != 63u8
            && bytes@[j] != 64u8
            && bytes@[j] != 32u8 by
        {
            assert(safe_event_byte_spec(bytes@[j]));
        }
    }
    true
}

pub fn is_safe_event(event: &str) -> (ok: bool)
    ensures
        ok == safe_event_bytes_spec(vstd::utf8::encode_utf8(event@)),
{
    is_safe_event_bytes(event.as_bytes())
}

pub open spec fn safe_route_char_spec(b: u8) -> bool {
    b == 47u8
        || is_ascii_alpha(b)
        || is_ascii_digit(b)
        || b == 95u8
        || b == 45u8
        || b == 46u8
        || b == 58u8
        || b == 123u8
        || b == 125u8
        || b == 42u8
}

pub open spec fn is_route_param_byte_spec(b: u8) -> bool {
    is_ident_byte_spec(b) || b == 45u8
}

pub open spec fn is_literal_route_byte_spec(b: u8) -> bool {
    is_ascii_alpha(b) || is_ascii_digit(b) || b == 95u8 || b == 45u8 || b == 46u8
}

pub open spec fn segment_all_hex_or_dash_spec(s: Seq<u8>, start: int, end: int) -> bool {
    forall|k: int| start <= k < end ==> (is_ascii_hex(#[trigger] s[k]) || s[k] == 45u8)
}

pub open spec fn segment_jwt_prefix_spec(s: Seq<u8>, start: int, end: int) -> bool {
    end - start >= 4 && s[start] == 101u8 && s[start + 1] == 121u8 && s[start + 2] == 74u8
}

pub open spec fn segment_secret_prefix_spec(s: Seq<u8>, start: int, end: int) -> bool {
    (end - start >= 4
        && (s[start] == 115u8 || s[start] == 112u8 || s[start] == 114u8)
        && s[start + 1] == 107u8
        && s[start + 2] == 95u8)
        || (end - start >= 5
            && s[start] == 103u8
            && s[start + 1] == 104u8
            && (s[start + 2] == 112u8
                || s[start + 2] == 111u8
                || s[start + 2] == 115u8
                || s[start + 2] == 117u8
                || s[start + 2] == 114u8)
            && s[start + 3] == 95u8)
}

pub open spec fn safe_route_segment_spec(s: Seq<u8>, start: int, end: int) -> bool {
    let len = end - start;
    1 <= len
        && len <= (MAX_ROUTE_SEGMENT_LEN as int)
        && !(len == 1 && s[start] == 46u8)
        && !(len == 2 && s[start] == 46u8 && s[start + 1] == 46u8)
        && if s[start] == 123u8 {
            len >= 3
                && s[end - 1] == 125u8
                && if s[start + 1] == 42u8 {
                    len >= 4
                        && (is_ascii_alpha(s[start + 2]) || s[start + 2] == 95u8)
                        && (forall|k: int|
                            start + 2 <= k < end - 1 ==> is_route_param_byte_spec(#[trigger] s[k]))
                } else {
                    (is_ascii_alpha(s[start + 1]) || s[start + 1] == 95u8)
                        && (forall|k: int|
                            start + 1 <= k < end - 1 ==> is_route_param_byte_spec(#[trigger] s[k]))
                }
        } else if s[start] == 58u8 {
            len >= 2
                && (is_ascii_alpha(s[start + 1]) || s[start + 1] == 95u8)
                && (forall|k: int| start + 1 <= k < end ==> is_route_param_byte_spec(#[trigger] s[k]))
        } else {
            (forall|k: int| start <= k < end ==> is_literal_route_byte_spec(#[trigger] s[k]))
                && (exists|k: int| start <= k < end && is_ascii_alpha(#[trigger] s[k]))
                && !(len >= 16 && segment_all_hex_or_dash_spec(s, start, end))
                && !segment_jwt_prefix_spec(s, start, end)
                && !segment_secret_prefix_spec(s, start, end)
        }
}

pub open spec fn is_route_segment_range(s: Seq<u8>, start: int, end: int) -> bool {
    1 <= start
        && start <= end
        && end <= s.len()
        && s[start - 1] == 47u8
        && (end == s.len() || s[end] == 47u8)
        && (forall|k: int| start <= k < end ==> s[k] != 47u8)
}

pub open spec fn safe_route_template_bytes_spec(s: Seq<u8>) -> bool {
    if s.len() == 1 {
        s[0] == 47u8
    } else {
        2 <= s.len()
            && s.len() <= (MAX_ROUTE_LEN as int)
            && s[0] == 47u8
            && s[s.len() - 1] != 47u8
            && (forall|a: int, b: int|
                #[trigger] is_route_segment_range(s, a, b) ==> safe_route_segment_spec(s, a, b))
    }
}

fn check_route_segment(bytes: &[u8], start: usize, end: usize) -> (ok: bool)
    requires
        start <= end,
        end <= bytes.len(),
        forall|k: int| (start as int) <= k < (end as int) ==> bytes@[k] != 47u8,
    ensures
        ok == safe_route_segment_spec(bytes@, start as int, end as int),
        ok ==> 1 <= end - start <= MAX_ROUTE_SEGMENT_LEN
            && (forall|k: int|
                (start as int) <= k < (end as int) ==> safe_route_char_spec(#[trigger] bytes@[k])),
{
    let len = end - start;
    if len == 0 || len > MAX_ROUTE_SEGMENT_LEN {
        return false;
    }
    if len == 1 && bytes[start] == 46u8 {
        return false;
    }
    if len == 2 && bytes[start] == 46u8 && bytes[start + 1] == 46u8 {
        return false;
    }
    // Case A: `{param}`, `{user-id}` or `{*path}` placeholder
    if bytes[start] == 123u8 {
        if len < 3 || bytes[end - 1] != 125u8 {
            return false;
        }
        let name_start: usize = if bytes[start + 1] == 42u8 {
            if len < 4 {
                return false;
            }
            start + 2
        } else {
            start + 1
        };
        let first = bytes[name_start];
        if !((65u8 <= first && first <= 90u8) || (97u8 <= first && first <= 122u8) || first == 95u8)
        {
            return false;
        }
        let mut p: usize = name_start;
        while p < end - 1
            invariant
                name_start <= p <= end - 1,
                end <= bytes.len(),
                bytes@[start as int] == 123u8,
                bytes@[(end - 1) as int] == 125u8,
                (name_start == start + 1 && bytes@[(start + 1) as int] != 42u8)
                    || (name_start == start + 2 && bytes@[(start + 1) as int] == 42u8),
                forall|k: int| (name_start as int) <= k < p ==> is_route_param_byte_spec(#[trigger] bytes@[k]),
            decreases (end - 1) - p,
        {
            let b = bytes[p];
            let ok_ch = (65u8 <= b && b <= 90u8)
                || (97u8 <= b && b <= 122u8)
                || (48u8 <= b && b <= 57u8)
                || b == 95u8
                || b == 45u8;
            if !ok_ch {
                proof {
                    assert(!is_route_param_byte_spec(bytes@[p as int]));
                }
                return false;
            }
            p = p + 1;
        }
        proof {
            assert forall|k: int| (start as int) <= k < (end as int) implies safe_route_char_spec(
                #[trigger] bytes@[k],
            ) by {
                if k == (start as int) {
                    assert(safe_route_char_spec(123u8));
                } else if k == (end - 1) as int {
                    assert(safe_route_char_spec(125u8));
                } else if name_start == start + 2 && k == (start + 1) as int {
                    assert(safe_route_char_spec(42u8));
                } else {
                    assert(is_route_param_byte_spec(bytes@[k]));
                }
            }
        }
        return true;
    }
    // Case B: `:param` or `:user-id` placeholder
    if bytes[start] == 58u8 {
        if len < 2 {
            return false;
        }
        let first = bytes[start + 1];
        if !((65u8 <= first && first <= 90u8) || (97u8 <= first && first <= 122u8) || first == 95u8)
        {
            return false;
        }
        let mut p: usize = start + 1;
        while p < end
            invariant
                start + 1 <= p <= end,
                end <= bytes.len(),
                bytes@[start as int] == 58u8,
                forall|k: int| (start + 1) <= k < p ==> is_route_param_byte_spec(#[trigger] bytes@[k]),
            decreases end - p,
        {
            let b = bytes[p];
            let ok_ch = (65u8 <= b && b <= 90u8)
                || (97u8 <= b && b <= 122u8)
                || (48u8 <= b && b <= 57u8)
                || b == 95u8
                || b == 45u8;
            if !ok_ch {
                proof {
                    assert(!is_route_param_byte_spec(bytes@[p as int]));
                }
                return false;
            }
            p = p + 1;
        }
        proof {
            assert forall|k: int| (start as int) <= k < (end as int) implies safe_route_char_spec(
                #[trigger] bytes@[k],
            ) by {
                if k == (start as int) {
                    assert(safe_route_char_spec(58u8));
                } else {
                    assert(is_route_param_byte_spec(bytes@[k]));
                }
            }
        }
        return true;
    }
    // Case C: literal route segment
    let mut p: usize = start;
    let mut has_alpha = false;
    let mut has_non_hex_or_dash = false;
    while p < end
        invariant
            start <= p <= end,
            end <= bytes.len(),
            bytes@[start as int] != 123u8,
            bytes@[start as int] != 58u8,
            forall|k: int| (start as int) <= k < p ==> is_literal_route_byte_spec(#[trigger] bytes@[k]),
            has_alpha == (exists|k: int| (start as int) <= k < p && is_ascii_alpha(#[trigger] bytes@[k])),
            has_non_hex_or_dash
                == (exists|k: int|
                    (start as int) <= k < p
                        && !(is_ascii_hex(#[trigger] bytes@[k]) || bytes@[k] == 45u8)),
        decreases end - p,
    {
        let b = bytes[p];
        let alpha = (65u8 <= b && b <= 90u8) || (97u8 <= b && b <= 122u8);
        let digit = 48u8 <= b && b <= 57u8;
        let allowed = alpha || digit || b == 95u8 || b == 45u8 || b == 46u8;
        if !allowed {
            proof {
                assert(!is_literal_route_byte_spec(bytes@[p as int]));
            }
            return false;
        }
        if alpha {
            has_alpha = true;
        }
        let hex_or_dash =
            digit || (65u8 <= b && b <= 70u8) || (97u8 <= b && b <= 102u8) || b == 45u8;
        if !hex_or_dash {
            has_non_hex_or_dash = true;
        }
        p = p + 1;
    }
    if !has_alpha {
        return false;
    }
    if len >= 16 && !has_non_hex_or_dash {
        proof {
            assert forall|k: int| (start as int) <= k < (end as int) implies (is_ascii_hex(
                #[trigger] bytes@[k],
            ) || bytes@[k] == 45u8) by {}
            assert(segment_all_hex_or_dash_spec(bytes@, start as int, end as int));
        }
        return false;
    }
    if len >= 4 && bytes[start] == 101u8 && bytes[start + 1] == 121u8 && bytes[start + 2] == 74u8 {
        return false;
    }
    let stripe_seg = len >= 4
        && (bytes[start] == 115u8 || bytes[start] == 112u8 || bytes[start] == 114u8)
        && bytes[start + 1] == 107u8
        && bytes[start + 2] == 95u8;
    let gh_seg = len >= 5
        && bytes[start] == 103u8
        && bytes[start + 1] == 104u8
        && (bytes[start + 2] == 112u8
            || bytes[start + 2] == 111u8
            || bytes[start + 2] == 115u8
            || bytes[start + 2] == 117u8
            || bytes[start + 2] == 114u8)
        && bytes[start + 3] == 95u8;
    if stripe_seg || gh_seg {
        return false;
    }
    proof {
        if len >= 16 {
            let w = choose|k: int|
                (start as int) <= k < (end as int)
                    && !(is_ascii_hex(#[trigger] bytes@[k]) || bytes@[k] == 45u8);
            assert(!(is_ascii_hex(bytes@[w]) || bytes@[w] == 45u8));
            assert(!segment_all_hex_or_dash_spec(bytes@, start as int, end as int));
        }
        assert forall|k: int| (start as int) <= k < (end as int) implies safe_route_char_spec(
            #[trigger] bytes@[k],
        ) by {
            assert(is_literal_route_byte_spec(bytes@[k]));
        }
    }
    true
}

/// Second-barrier pattern check for declared route templates: complete `ok == spec`
/// postcondition proving length bounds, leading `/`, no trailing `/`, and segment-level
/// placeholder / literal invariants (refusing numeric IDs, 16+ hex segments, JWTs and secret prefixes).
pub fn is_safe_route_template_bytes(bytes: &[u8]) -> (ok: bool)
    ensures
        ok == safe_route_template_bytes_spec(bytes@),
        ok ==> 1 <= bytes@.len() <= (MAX_ROUTE_LEN as int)
            && bytes@[0] == 47u8
            && (forall|i: int|
                0 <= i < bytes@.len() ==> safe_route_char_spec(#[trigger] bytes@[i])
                    && bytes@[i] != 63u8
                    && bytes@[i] != 35u8
                    && bytes@[i] != 64u8
                    && bytes@[i] != 32u8),
{
    if bytes.len() == 0 || bytes.len() > MAX_ROUTE_LEN {
        return false;
    }
    if bytes[0] != 47u8 {
        return false;
    }
    if bytes.len() == 1 {
        proof {
            assert(safe_route_char_spec(47u8));
        }
        return true;
    }
    if bytes[bytes.len() - 1] == 47u8 {
        return false;
    }
    let mut seg_start: usize = 1;
    let mut pos: usize = 1;
    while pos < bytes.len()
        invariant
            1 <= seg_start <= pos <= bytes.len(),
            2 <= bytes.len() <= MAX_ROUTE_LEN,
            bytes@[0] == 47u8,
            bytes@[bytes.len() - 1] != 47u8,
            bytes@[seg_start - 1] == 47u8,
            forall|k: int| (seg_start as int) <= k < (pos as int) ==> bytes@[k] != 47u8,
            forall|k: int| 0 <= k < (seg_start as int) ==> safe_route_char_spec(#[trigger] bytes@[k]),
            forall|a: int, b: int|
                #[trigger] is_route_segment_range(bytes@, a, b) && a < (seg_start as int)
                    ==> safe_route_segment_spec(bytes@, a, b),
        decreases bytes.len() - pos,
    {
        if bytes[pos] == 47u8 {
            if !check_route_segment(bytes, seg_start, pos) {
                proof {
                    assert(is_route_segment_range(bytes@, seg_start as int, pos as int));
                }
                return false;
            }
            let ghost prev_start = seg_start as int;
            let ghost cur_pos = pos as int;
            proof {
                assert(safe_route_char_spec(47u8));
                assert forall|a: int, b: int|
                    #[trigger] is_route_segment_range(bytes@, a, b) && a < cur_pos + 1
                    implies safe_route_segment_spec(bytes@, a, b) by
                {
                    if a < prev_start {
                    } else {
                        if a > prev_start {
                            assert(prev_start <= a - 1 && a - 1 < cur_pos);
                            assert(bytes@[a - 1] != 47u8);
                        }
                        assert(a == prev_start);
                        if b < cur_pos {
                            assert(prev_start <= b && b < cur_pos);
                            assert(bytes@[b] != 47u8);
                        }
                        if b > cur_pos {
                            assert(prev_start <= cur_pos && cur_pos < b);
                            assert(bytes@[cur_pos] != 47u8);
                        }
                        assert(b == cur_pos);
                    }
                }
            }
            seg_start = pos + 1;
        }
        pos = pos + 1;
    }
    if !check_route_segment(bytes, seg_start, bytes.len()) {
        proof {
            assert(is_route_segment_range(bytes@, seg_start as int, bytes.len() as int));
        }
        return false;
    }
    proof {
        assert forall|a: int, b: int|
            #[trigger] is_route_segment_range(bytes@, a, b)
            implies safe_route_segment_spec(bytes@, a, b) by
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
        assert forall|i: int| 0 <= i < bytes@.len() implies safe_route_char_spec(#[trigger] bytes@[i])
            && bytes@[i] != 63u8
            && bytes@[i] != 35u8
            && bytes@[i] != 64u8
            && bytes@[i] != 32u8 by
        {
            assert(safe_route_char_spec(bytes@[i]));
        }
    }
    true
}

pub fn is_safe_route_template(route: &str) -> (ok: bool)
    ensures
        ok == safe_route_template_bytes_spec(vstd::utf8::encode_utf8(route@)),
        ok ==> 1 <= vstd::utf8::encode_utf8(route@).len() <= (MAX_ROUTE_LEN as int)
            && vstd::utf8::encode_utf8(route@)[0] == 47u8
            && (forall|i: int|
                0 <= i < vstd::utf8::encode_utf8(route@).len() ==> {
                    let b = #[trigger] vstd::utf8::encode_utf8(route@)[i];
                    safe_route_char_spec(b) && b != 63u8 && b != 35u8 && b != 64u8 && b != 32u8
                }),
{
    is_safe_route_template_bytes(route.as_bytes())
}

pub open spec fn str_slice_contains_spec(list: Seq<&str>, candidate: Seq<char>) -> bool {
    exists|i: int| 0 <= i < list.len() && (#[trigger] list[i])@ == candidate
}

/// Validates a declared route allowlist before any remote log read: bounded in size
/// and every entry passes the second-barrier route-template pattern check.
pub fn is_valid_declared_route_list(declared_routes: &[&str]) -> (ok: bool)
    ensures
        ok
            == (declared_routes@.len() <= (MAX_DECLARED_ALLOWLIST as int)
                && (forall|i: int|
                    0 <= i < declared_routes@.len() ==> safe_route_template_bytes_spec(
                        vstd::utf8::encode_utf8((#[trigger] declared_routes@[i])@),
                    ))),
{
    if declared_routes.len() > MAX_DECLARED_ALLOWLIST {
        return false;
    }
    let mut i: usize = 0;
    while i < declared_routes.len()
        invariant
            0 <= i <= declared_routes.len(),
            declared_routes.len() <= MAX_DECLARED_ALLOWLIST,
            forall|j: int|
                0 <= j < i ==> safe_route_template_bytes_spec(
                    vstd::utf8::encode_utf8((#[trigger] declared_routes@[j])@),
                ),
        decreases declared_routes.len() - i,
    {
        if !is_safe_route_template(declared_routes[i]) {
            return false;
        }
        i = i + 1;
    }
    true
}

/// Validates a declared event allowlist before any remote log read: bounded in size
/// and every entry passes the second-barrier event pattern check.
pub fn is_valid_declared_event_list(declared_events: &[&str]) -> (ok: bool)
    ensures
        ok
            == (declared_events@.len() <= (MAX_DECLARED_ALLOWLIST as int)
                && (forall|i: int|
                    0 <= i < declared_events@.len() ==> safe_event_bytes_spec(
                        vstd::utf8::encode_utf8((#[trigger] declared_events@[i])@),
                    ))),
{
    if declared_events.len() > MAX_DECLARED_ALLOWLIST {
        return false;
    }
    let mut i: usize = 0;
    while i < declared_events.len()
        invariant
            0 <= i <= declared_events.len(),
            declared_events.len() <= MAX_DECLARED_ALLOWLIST,
            forall|j: int|
                0 <= j < i ==> safe_event_bytes_spec(
                    vstd::utf8::encode_utf8((#[trigger] declared_events@[j])@),
                ),
        decreases declared_events.len() - i,
    {
        if !is_safe_event(declared_events[i]) {
            return false;
        }
        i = i + 1;
    }
    true
}

/// Admits a `route` value for printing if and only if it equals an element of
/// `declared_routes` AND satisfies the second-barrier route-template pattern check.
/// When `declared_routes` is empty, no route is ever printed.
pub fn admit_declared_route(candidate: &str, declared_routes: &[&str]) -> (admitted: bool)
    ensures
        admitted
            == (str_slice_contains_spec(declared_routes@, candidate@)
                && safe_route_template_bytes_spec(vstd::utf8::encode_utf8(candidate@))),
{
    if !is_safe_route_template(candidate) {
        return false;
    }
    let mut i: usize = 0;
    while i < declared_routes.len()
        invariant
            0 <= i <= declared_routes.len(),
            safe_route_template_bytes_spec(vstd::utf8::encode_utf8(candidate@)),
            forall|j: int| 0 <= j < i ==> (#[trigger] declared_routes@[j])@ != candidate@,
        decreases declared_routes.len() - i,
    {
        if declared_routes[i] == candidate {
            proof {
                assert(declared_routes@[i as int]@ == candidate@);
            }
            return true;
        }
        i = i + 1;
    }
    false
}

/// Admits an `event` value for printing if and only if it equals an element of
/// `declared_events` AND satisfies the second-barrier event pattern check.
/// When `declared_events` is empty, no event is ever printed.
pub fn admit_declared_event(candidate: &str, declared_events: &[&str]) -> (admitted: bool)
    ensures
        admitted
            == (str_slice_contains_spec(declared_events@, candidate@)
                && safe_event_bytes_spec(vstd::utf8::encode_utf8(candidate@))),
{
    if !is_safe_event(candidate) {
        return false;
    }
    let mut i: usize = 0;
    while i < declared_events.len()
        invariant
            0 <= i <= declared_events.len(),
            safe_event_bytes_spec(vstd::utf8::encode_utf8(candidate@)),
            forall|j: int| 0 <= j < i ==> (#[trigger] declared_events@[j])@ != candidate@,
        decreases declared_events.len() - i,
    {
        if declared_events[i] == candidate {
            proof {
                assert(declared_events@[i as int]@ == candidate@);
            }
            return true;
        }
        i = i + 1;
    }
    false
}

pub open spec fn sum_counts_spec(counts: Seq<usize>) -> int
    decreases counts.len(),
{
    if counts.len() == 0 {
        0
    } else {
        sum_counts_spec(counts.drop_last()) + (counts.last() as int)
    }
}

/// Verify that at most `MAX_LOG_GROUPS` groups are emitted, every emitted group
/// has positive count, and printed + withheld records add up to `total_observed`.
pub fn verify_log_accounting(
    total_observed: usize,
    group_counts: &[usize],
    withheld_records: usize,
) -> (ok: bool)
    ensures
        ok == (group_counts@.len() <= (MAX_LOG_GROUPS as int)
            && (forall|i: int| 0 <= i < group_counts@.len() ==> (#[trigger] group_counts@[i]) > 0)
            && sum_counts_spec(group_counts@) + (withheld_records as int) == (total_observed as int)),
{
    if group_counts.len() > MAX_LOG_GROUPS {
        return false;
    }
    let mut sum: usize = 0;
    let mut i: usize = 0;
    while i < group_counts.len()
        invariant
            0 <= i <= group_counts.len(),
            group_counts.len() <= MAX_LOG_GROUPS,
            (sum as int) == sum_counts_spec(group_counts@.take(i as int)),
            forall|j: int| 0 <= j < i ==> (#[trigger] group_counts@[j]) > 0,
        decreases group_counts.len() - i,
    {
        let c = group_counts[i];
        if c == 0 {
            return false;
        }
        if c > usize::MAX - sum {
            proof {
                assert(group_counts@.take((i + 1) as int).drop_last() =~= group_counts@.take(i as int));
                assert(group_counts@.take((i + 1) as int).last() == group_counts@[i as int]);
                assert(sum_counts_spec(group_counts@.take((i + 1) as int)) == (sum as int) + (c as int));
                lemma_sum_counts_monotonic(group_counts@, i as int);
            }
            return false;
        }
        proof {
            assert(group_counts@.take((i + 1) as int).drop_last() =~= group_counts@.take(i as int));
            assert(group_counts@.take((i + 1) as int).last() == group_counts@[i as int]);
        }
        sum = sum + c;
        i = i + 1;
    }
    proof {
        assert(group_counts@.take(group_counts.len() as int) =~= group_counts@);
    }
    if withheld_records > usize::MAX - sum {
        return false;
    }
    sum + withheld_records == total_observed
}

proof fn lemma_sum_counts_monotonic(counts: Seq<usize>, k: int)
    requires
        0 <= k < counts.len(),
    ensures
        sum_counts_spec(counts) >= sum_counts_spec(counts.take(k + 1)),
    decreases counts.len() - k,
{
    if k + 1 == counts.len() {
        assert(counts.take(counts.len() as int) =~= counts);
    } else {
        lemma_sum_counts_monotonic(counts.drop_last(), k);
        assert(counts.drop_last().take(k + 1) =~= counts.take(k + 1));
    }
}

pub open spec fn is_lower_or_digit_spec(b: u8) -> bool {
    (97u8 <= b && b <= 122u8) || is_ascii_digit(b)
}

pub open spec fn dns_label_bytes_spec(s: Seq<u8>) -> bool {
    1 <= s.len()
        && s.len() <= 63
        && is_lower_or_digit_spec(s[0])
        && is_lower_or_digit_spec(s[s.len() - 1])
        && (forall|i: int|
            0 <= i < s.len() ==> (is_lower_or_digit_spec(#[trigger] s[i]) || s[i] == 45u8))
}

pub fn is_dns_label_bytes(bytes: &[u8]) -> (ok: bool)
    ensures
        ok == dns_label_bytes_spec(bytes@),
{
    if bytes.len() == 0 || bytes.len() > 63 {
        return false;
    }
    let first = bytes[0];
    let last = bytes[bytes.len() - 1];
    let first_ok = (97u8 <= first && first <= 122u8) || (48u8 <= first && first <= 57u8);
    let last_ok = (97u8 <= last && last <= 122u8) || (48u8 <= last && last <= 57u8);
    if !first_ok || !last_ok {
        return false;
    }
    let mut i: usize = 0;
    while i < bytes.len()
        invariant
            0 <= i <= bytes.len(),
            1 <= bytes.len() <= 63,
            is_lower_or_digit_spec(bytes@[0]),
            is_lower_or_digit_spec(bytes@[bytes.len() - 1]),
            forall|j: int|
                0 <= j < i ==> (is_lower_or_digit_spec(#[trigger] bytes@[j]) || bytes@[j] == 45u8),
        decreases bytes.len() - i,
    {
        let b = bytes[i];
        let ok_b = (97u8 <= b && b <= 122u8) || (48u8 <= b && b <= 57u8) || b == 45u8;
        if !ok_b {
            return false;
        }
        i = i + 1;
    }
    true
}

pub fn is_dns_label(name: &str) -> (ok: bool)
    ensures
        ok == dns_label_bytes_spec(vstd::utf8::encode_utf8(name@)),
{
    is_dns_label_bytes(name.as_bytes())
}

pub open spec fn nyxid_identifier_bytes_spec(s: Seq<u8>) -> bool {
    1 <= s.len()
        && s.len() <= 128
        && (is_ascii_alpha(s[0]) || is_ascii_digit(s[0]))
        && (forall|i: int|
            0 <= i < s.len() ==> (is_ident_byte_spec(#[trigger] s[i]) || s[i] == 45u8))
}

pub fn is_nyxid_identifier_bytes(bytes: &[u8]) -> (ok: bool)
    ensures
        ok == nyxid_identifier_bytes_spec(bytes@),
{
    if bytes.len() == 0 || bytes.len() > 128 {
        return false;
    }
    let b0 = bytes[0];
    let b0_ok =
        (65u8 <= b0 && b0 <= 90u8) || (97u8 <= b0 && b0 <= 122u8) || (48u8 <= b0 && b0 <= 57u8);
    if !b0_ok {
        return false;
    }
    let mut i: usize = 0;
    while i < bytes.len()
        invariant
            0 <= i <= bytes.len(),
            1 <= bytes.len() <= 128,
            is_ascii_alpha(bytes@[0]) || is_ascii_digit(bytes@[0]),
            forall|j: int|
                0 <= j < i ==> (is_ident_byte_spec(#[trigger] bytes@[j]) || bytes@[j] == 45u8),
        decreases bytes.len() - i,
    {
        let b = bytes[i];
        let ok_b = (65u8 <= b && b <= 90u8)
            || (97u8 <= b && b <= 122u8)
            || (48u8 <= b && b <= 57u8)
            || b == 95u8
            || b == 45u8;
        if !ok_b {
            return false;
        }
        i = i + 1;
    }
    true
}

pub fn is_nyxid_identifier(id: &str) -> (ok: bool)
    ensures
        ok == nyxid_identifier_bytes_spec(vstd::utf8::encode_utf8(id@)),
{
    is_nyxid_identifier_bytes(id.as_bytes())
}

pub open spec fn profile_name_bytes_spec(s: Seq<u8>) -> bool {
    1 <= s.len()
        && s.len() <= 64
        && is_ident_byte_spec(s[0])
        && (forall|i: int|
            0 <= i < s.len() ==> (is_ident_byte_spec(#[trigger] s[i]) || s[i] == 45u8))
}

pub fn is_nyxid_profile_bytes(bytes: &[u8]) -> (ok: bool)
    ensures
        ok == profile_name_bytes_spec(bytes@),
{
    if bytes.len() == 0 || bytes.len() > 64 {
        return false;
    }
    let b0 = bytes[0];
    let b0_ok = (65u8 <= b0 && b0 <= 90u8)
        || (97u8 <= b0 && b0 <= 122u8)
        || (48u8 <= b0 && b0 <= 57u8)
        || b0 == 95u8;
    if !b0_ok {
        return false;
    }
    let mut i: usize = 0;
    while i < bytes.len()
        invariant
            0 <= i <= bytes.len(),
            1 <= bytes.len() <= 64,
            is_ident_byte_spec(bytes@[0]),
            forall|j: int|
                0 <= j < i ==> (is_ident_byte_spec(#[trigger] bytes@[j]) || bytes@[j] == 45u8),
        decreases bytes.len() - i,
    {
        let b = bytes[i];
        let ok_b = (65u8 <= b && b <= 90u8)
            || (97u8 <= b && b <= 122u8)
            || (48u8 <= b && b <= 57u8)
            || b == 95u8
            || b == 45u8;
        if !ok_b {
            return false;
        }
        i = i + 1;
    }
    true
}

pub fn is_nyxid_profile_name(profile: &str) -> (ok: bool)
    ensures
        ok == profile_name_bytes_spec(vstd::utf8::encode_utf8(profile@)),
{
    is_nyxid_profile_bytes(profile.as_bytes())
}

pub fn is_projected_severity(level: &str) -> (ok: bool)
    ensures
        ok
            == (level@ == "TRACE"@
                || level@ == "DEBUG"@
                || level@ == "INFO"@
                || level@ == "WARN"@
                || level@ == "ERROR"@
                || level@ == "FATAL"@
                || level@ == "UNKNOWN"@),
{
    level == "TRACE"
        || level == "DEBUG"
        || level == "INFO"
        || level == "WARN"
        || level == "ERROR"
        || level == "FATAL"
        || level == "UNKNOWN"
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AmbientEnvFacts {
    pub any_non_utf8_nyxid_var: bool,
    pub url_matches_production: bool,
    pub has_access_token_override: bool,
    pub has_api_key_override: bool,
    pub env_profile_conflicts: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmbientEnvVerdict {
    Admitted,
    NonUtf8Var,
    OriginMismatch,
    CredentialOverride,
    ProfileConflict,
}

pub open spec fn decide_ambient_env_spec(f: AmbientEnvFacts) -> AmbientEnvVerdict {
    if f.any_non_utf8_nyxid_var {
        AmbientEnvVerdict::NonUtf8Var
    } else if !f.url_matches_production {
        AmbientEnvVerdict::OriginMismatch
    } else if f.has_access_token_override || f.has_api_key_override {
        AmbientEnvVerdict::CredentialOverride
    } else if f.env_profile_conflicts {
        AmbientEnvVerdict::ProfileConflict
    } else {
        AmbientEnvVerdict::Admitted
    }
}

pub fn decide_ambient_env(f: &AmbientEnvFacts) -> (v: AmbientEnvVerdict)
    ensures
        v == decide_ambient_env_spec(*f),
        (v == AmbientEnvVerdict::Admitted)
            == (!f.any_non_utf8_nyxid_var
                && f.url_matches_production
                && !f.has_access_token_override
                && !f.has_api_key_override
                && !f.env_profile_conflicts),
{
    if f.any_non_utf8_nyxid_var {
        AmbientEnvVerdict::NonUtf8Var
    } else if !f.url_matches_production {
        AmbientEnvVerdict::OriginMismatch
    } else if f.has_access_token_override || f.has_api_key_override {
        AmbientEnvVerdict::CredentialOverride
    } else if f.env_profile_conflicts {
        AmbientEnvVerdict::ProfileConflict
    } else {
        AmbientEnvVerdict::Admitted
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentIdentityFacts {
    pub matches_previous_snapshot: bool,
    pub subject_matches: bool,
    pub is_agent_key_credential: bool,
    pub agent_key_id_matches: bool,
    pub status_is_active: bool,
    pub has_grant_fields: bool,
    pub has_proxy_scope: bool,
    pub allow_all_services: bool,
    pub allowed_service_count: usize,
    pub all_service_ids_valid: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentIdentityVerdict {
    Admitted,
    ProfileChanged,
    SubjectMismatch,
    InvalidInventory,
    MissingProxyOrServiceGrant,
}

pub fn decide_agent_identity(f: &AgentIdentityFacts) -> (v: AgentIdentityVerdict)
    ensures
        (v == AgentIdentityVerdict::Admitted)
            == (f.matches_previous_snapshot
                && f.subject_matches
                && f.is_agent_key_credential
                && f.agent_key_id_matches
                && f.status_is_active
                && f.has_grant_fields
                && f.has_proxy_scope
                && f.all_service_ids_valid
                && (f.allow_all_services != (f.allowed_service_count > 0))),
{
    if !f.matches_previous_snapshot {
        AgentIdentityVerdict::ProfileChanged
    } else if !f.subject_matches {
        AgentIdentityVerdict::SubjectMismatch
    } else if !f.is_agent_key_credential || !f.agent_key_id_matches || !f.status_is_active {
        AgentIdentityVerdict::InvalidInventory
    } else if !f.has_grant_fields
        || !f.has_proxy_scope
        || !f.all_service_ids_valid
        || f.allow_all_services == (f.allowed_service_count > 0)
    {
        AgentIdentityVerdict::MissingProxyOrServiceGrant
    } else {
        AgentIdentityVerdict::Admitted
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectionFacts {
    pub matched_count: usize,
    pub id_valid: bool,
    pub key_authorized_for_agent: bool,
    pub is_http_service: bool,
    pub is_active_flag: bool,
    pub status_active: bool,
    pub credential_not_missing: bool,
    pub is_connected: bool,
    pub connection_status_ok: bool,
    pub execution_reason_empty: bool,
    pub has_credential_source: bool,
    pub source_allowed_default_true: bool,
    pub source_is_personal: bool,
    pub source_is_explicitly_allowed_org: bool,
    pub has_node_binding: bool,
    pub node_is_online: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionVerdict {
    Admitted,
    NoneVisible,
    MultipleVisible,
    UnverifiedGrantOrType,
    NotReady,
    AccessUnavailable,
    NodeUnavailable,
}

pub fn decide_service_connection(f: &ConnectionFacts) -> (v: ConnectionVerdict)
    ensures
        (v == ConnectionVerdict::Admitted)
            == (f.matched_count == 1
                && f.id_valid
                && f.key_authorized_for_agent
                && f.is_http_service
                && f.is_active_flag
                && f.status_active
                && f.credential_not_missing
                && f.is_connected
                && f.connection_status_ok
                && f.execution_reason_empty
                && f.has_credential_source
                && f.source_allowed_default_true
                && (f.source_is_personal || f.source_is_explicitly_allowed_org)
                && (!f.has_node_binding || f.node_is_online)),
{
    if f.matched_count == 0 {
        ConnectionVerdict::NoneVisible
    } else if f.matched_count > 1 {
        ConnectionVerdict::MultipleVisible
    } else if !f.id_valid || !f.key_authorized_for_agent || !f.is_http_service {
        ConnectionVerdict::UnverifiedGrantOrType
    } else if !f.is_active_flag
        || !f.status_active
        || !f.credential_not_missing
        || !f.is_connected
        || !f.connection_status_ok
        || !f.execution_reason_empty
    {
        ConnectionVerdict::NotReady
    } else if !f.has_credential_source
        || !f.source_allowed_default_true
        || !(f.source_is_personal || f.source_is_explicitly_allowed_org)
    {
        ConnectionVerdict::AccessUnavailable
    } else if f.has_node_binding && !f.node_is_online {
        ConnectionVerdict::NodeUnavailable
    } else {
        ConnectionVerdict::Admitted
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantRole {
    Viewer,
    Operator,
    Uploader,
    Editor,
    Deployer,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantExpiry {
    Absent,
    Timestamp { sec: i64, nanos: u32 },
    Malformed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PersonGrantFacts {
    pub is_object_with_target_app: bool,
    pub app_id_matches: bool,
    pub is_person_principal: bool,
    pub principal_matches_subject: bool,
    pub grant_id_valid: bool,
    pub version_positive: bool,
    pub schema_is_v2: bool,
    pub role: GrantRole,
    pub expired_flag_false: bool,
    pub expiry: GrantExpiry,
}

pub open spec fn grant_role_admitted_spec(role: GrantRole) -> bool {
    role == GrantRole::Viewer
        || role == GrantRole::Operator
        || role == GrantRole::Uploader
        || role == GrantRole::Editor
        || role == GrantRole::Deployer
}

pub open spec fn grant_expiry_future_spec(expiry: GrantExpiry, now_sec: i64, now_nanos: u32) -> bool {
    match expiry {
        GrantExpiry::Absent => true,
        GrantExpiry::Timestamp { sec, nanos } => {
            sec > now_sec || (sec == now_sec && nanos > now_nanos)
        }
        GrantExpiry::Malformed => false,
    }
}

pub fn admit_person_grant(f: &PersonGrantFacts, now_sec: i64, now_nanos: u32) -> (ok: bool)
    ensures
        ok
            == (f.is_object_with_target_app
                && f.app_id_matches
                && f.is_person_principal
                && f.principal_matches_subject
                && f.grant_id_valid
                && f.version_positive
                && f.schema_is_v2
                && grant_role_admitted_spec(f.role)
                && f.expired_flag_false
                && grant_expiry_future_spec(f.expiry, now_sec, now_nanos)),
{
    let role_ok = matches!(
        f.role,
        GrantRole::Viewer
            | GrantRole::Operator
            | GrantRole::Uploader
            | GrantRole::Editor
            | GrantRole::Deployer
    );
    let expiry_ok = match f.expiry {
        GrantExpiry::Absent => true,
        GrantExpiry::Timestamp { sec, nanos } => {
            sec > now_sec || (sec == now_sec && nanos > now_nanos)
        }
        GrantExpiry::Malformed => false,
    };
    f.is_object_with_target_app
        && f.app_id_matches
        && f.is_person_principal
        && f.principal_matches_subject
        && f.grant_id_valid
        && f.version_positive
        && f.schema_is_v2
        && role_ok
        && f.expired_flag_false
        && expiry_ok
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewerAccountFacts {
    pub exact_four_keys: bool,
    pub org_id_matches: bool,
    pub app_id_matches: bool,
    pub permissions_are_strings: bool,
    pub has_account_self_perm: bool,
    pub has_app_view_perm: bool,
    pub has_logs_read_perm: bool,
    pub grants_is_array: bool,
    pub all_grants_current_and_unique: bool,
    pub has_viewer_or_operator_role: bool,
}

pub fn admit_viewer_account(f: &ViewerAccountFacts) -> (ok: bool)
    ensures
        ok
            == (f.exact_four_keys
                && f.org_id_matches
                && f.app_id_matches
                && f.permissions_are_strings
                && f.has_account_self_perm
                && f.has_app_view_perm
                && f.has_logs_read_perm
                && f.grants_is_array
                && f.all_grants_current_and_unique
                && f.has_viewer_or_operator_role),
{
    f.exact_four_keys
        && f.org_id_matches
        && f.app_id_matches
        && f.permissions_are_strings
        && f.has_account_self_perm
        && f.has_app_view_perm
        && f.has_logs_read_perm
        && f.grants_is_array
        && f.all_grants_current_and_unique
        && f.has_viewer_or_operator_role
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppIdentityFacts {
    pub is_viewer: bool,
    pub app_id_valid: bool,
    pub app_id_matches_expected: bool,
    pub project_matches: bool,
    pub app_name_matches: bool,
    pub viewer_exact_six_keys: bool,
    pub viewer_generation_positive: bool,
    pub viewer_revision_positive: bool,
    pub viewer_services_valid_unique_with_target: bool,
    pub full_only_allowed_keys: bool,
    pub full_cluster_valid_or_absent: bool,
    pub full_owner_matches: bool,
    pub full_namespace_valid: bool,
    pub full_namespace_matches_access: bool,
    pub is_internal_scope: bool,
    pub internal_bound_namespace_matches: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppIdentityVerdict {
    Admitted,
    IdentityMismatch,
    InvalidViewerProjection,
    OwnerOrNamespaceMismatch,
}

pub fn decide_app_identity(f: &AppIdentityFacts) -> (v: AppIdentityVerdict)
    ensures
        (v == AppIdentityVerdict::Admitted)
            == (f.app_id_valid
                && f.app_id_matches_expected
                && f.project_matches
                && f.app_name_matches
                && if f.is_viewer {
                    f.viewer_exact_six_keys
                        && f.viewer_generation_positive
                        && f.viewer_revision_positive
                        && f.viewer_services_valid_unique_with_target
                } else {
                    f.full_only_allowed_keys
                        && f.full_cluster_valid_or_absent
                        && f.full_owner_matches
                        && f.full_namespace_valid
                        && f.full_namespace_matches_access
                        && (!f.is_internal_scope || f.internal_bound_namespace_matches)
                }),
{
    if !f.app_id_valid
        || !f.app_id_matches_expected
        || !f.project_matches
        || !f.app_name_matches
    {
        return AppIdentityVerdict::IdentityMismatch;
    }
    if f.is_viewer {
        if f.viewer_exact_six_keys
            && f.viewer_generation_positive
            && f.viewer_revision_positive
            && f.viewer_services_valid_unique_with_target
        {
            AppIdentityVerdict::Admitted
        } else {
            AppIdentityVerdict::InvalidViewerProjection
        }
    } else if f.full_only_allowed_keys
        && f.full_cluster_valid_or_absent
        && f.full_owner_matches
        && f.full_namespace_valid
        && f.full_namespace_matches_access
        && (!f.is_internal_scope || f.internal_bound_namespace_matches)
    {
        AppIdentityVerdict::Admitted
    } else {
        AppIdentityVerdict::OwnerOrNamespaceMismatch
    }
}

pub open spec fn env_ascii_lower_spec(b: u8) -> u8 {
    if 65u8 <= b && b <= 90u8 {
        (b + 32) as u8
    } else {
        b
    }
}

pub open spec fn is_wildcard_env_bytes_spec(b: Seq<u8>) -> bool {
    (b.len() == 3
        && env_ascii_lower_spec(b[0]) == 97u8
        && env_ascii_lower_spec(b[1]) == 110u8
        && env_ascii_lower_spec(b[2]) == 121u8)
        || (b.len() == 3
            && env_ascii_lower_spec(b[0]) == 97u8
            && env_ascii_lower_spec(b[1]) == 108u8
            && env_ascii_lower_spec(b[2]) == 108u8)
        || (b.len() == 6
            && env_ascii_lower_spec(b[0]) == 111u8
            && env_ascii_lower_spec(b[1]) == 110u8
            && env_ascii_lower_spec(b[2]) == 108u8
            && env_ascii_lower_spec(b[3]) == 105u8
            && env_ascii_lower_spec(b[4]) == 110u8
            && env_ascii_lower_spec(b[5]) == 101u8)
        || (b.len() == 7
            && env_ascii_lower_spec(b[0]) == 117u8
            && env_ascii_lower_spec(b[1]) == 110u8
            && env_ascii_lower_spec(b[2]) == 107u8
            && env_ascii_lower_spec(b[3]) == 110u8
            && env_ascii_lower_spec(b[4]) == 111u8
            && env_ascii_lower_spec(b[5]) == 119u8
            && env_ascii_lower_spec(b[6]) == 110u8)
}

pub open spec fn valid_env_selector_bytes_spec(b: Seq<u8>) -> bool {
    1 <= b.len()
        && b.len() <= 128
        && is_ident_byte_spec(b[0])
        && (forall|i: int|
            0 <= i < b.len() ==> (is_ident_byte_spec(#[trigger] b[i])
                || b[i] == 46u8
                || b[i] == 45u8))
        && !is_wildcard_env_bytes_spec(b)
}

fn env_ascii_lower_u8(b: u8) -> (r: u8)
    ensures
        r == env_ascii_lower_spec(b),
{
    if 65u8 <= b && b <= 90u8 {
        b + 32u8
    } else {
        b
    }
}

pub fn is_valid_environment_selector_bytes(b: &[u8]) -> (ok: bool)
    ensures
        ok == valid_env_selector_bytes_spec(b@),
{
    if b.len() == 0 || b.len() > 128 {
        return false;
    }
    let b0 = b[0];
    let b0_ok = (65u8 <= b0 && b0 <= 90u8)
        || (97u8 <= b0 && b0 <= 122u8)
        || (48u8 <= b0 && b0 <= 57u8)
        || b0 == 95u8;
    if !b0_ok {
        return false;
    }
    let mut i: usize = 0;
    while i < b.len()
        invariant
            0 <= i <= b.len(),
            1 <= b.len() <= 128,
            is_ident_byte_spec(b@[0]),
            forall|j: int|
                0 <= j < i ==> (is_ident_byte_spec(#[trigger] b@[j])
                    || b@[j] == 46u8
                    || b@[j] == 45u8),
        decreases b.len() - i,
    {
        let c = b[i];
        let ok_c = (65u8 <= c && c <= 90u8)
            || (97u8 <= c && c <= 122u8)
            || (48u8 <= c && c <= 57u8)
            || c == 95u8
            || c == 46u8
            || c == 45u8;
        if !ok_c {
            return false;
        }
        i = i + 1;
    }
    let is_any = b.len() == 3
        && env_ascii_lower_u8(b[0]) == 97u8
        && env_ascii_lower_u8(b[1]) == 110u8
        && env_ascii_lower_u8(b[2]) == 121u8;
    let is_all = b.len() == 3
        && env_ascii_lower_u8(b[0]) == 97u8
        && env_ascii_lower_u8(b[1]) == 108u8
        && env_ascii_lower_u8(b[2]) == 108u8;
    let is_online = b.len() == 6
        && env_ascii_lower_u8(b[0]) == 111u8
        && env_ascii_lower_u8(b[1]) == 110u8
        && env_ascii_lower_u8(b[2]) == 108u8
        && env_ascii_lower_u8(b[3]) == 105u8
        && env_ascii_lower_u8(b[4]) == 110u8
        && env_ascii_lower_u8(b[5]) == 101u8;
    let is_unknown = b.len() == 7
        && env_ascii_lower_u8(b[0]) == 117u8
        && env_ascii_lower_u8(b[1]) == 110u8
        && env_ascii_lower_u8(b[2]) == 107u8
        && env_ascii_lower_u8(b[3]) == 110u8
        && env_ascii_lower_u8(b[4]) == 111u8
        && env_ascii_lower_u8(b[5]) == 119u8
        && env_ascii_lower_u8(b[6]) == 110u8;
    !(is_any || is_all || is_online || is_unknown)
}

/// Validates an `--environment` selector and refuses wildcard labels (`any`, `all`, `online`, `unknown`).
pub fn is_valid_environment_selector(s: &str) -> (ok: bool)
    ensures
        ok == valid_env_selector_bytes_spec(vstd::utf8::encode_utf8(s@)),
{
    is_valid_environment_selector_bytes(s.as_bytes())
}

pub open spec fn valid_replica_pod_bytes_spec(n: Seq<u8>, st: Seq<u8>) -> bool {
    n.len() >= st.len() + 4
        && n.subrange(0, st.len() as int) == st
        && n[st.len() as int] == 45u8
        && (exists|d: int|
            (st.len() + 2) <= d <= (n.len() - 2)
                && n[d] == 45u8
                && (forall|k: int|
                    (st.len() + 1) <= k < n.len() && k != d ==> is_lower_or_digit_spec(
                        #[trigger] n[k],
                    )))
}

pub fn is_replica_pod_bytes(n: &[u8], st: &[u8]) -> (ok: bool)
    ensures
        ok == valid_replica_pod_bytes_spec(n@, st@),
{
    if n.len() < 4 || st.len() > n.len() - 4 {
        return false;
    }
    let mut p: usize = 0;
    while p < st.len()
        invariant
            0 <= p <= st.len(),
            n.len() >= st.len() + 4,
            forall|j: int| 0 <= j < p ==> n@[j] == st@[j],
        decreases st.len() - p,
    {
        if n[p] != st[p] {
            proof {
                if n@.subrange(0, st@.len() as int) == st@ {
                    assert(n@.subrange(0, st@.len() as int)[p as int] == n@[p as int]);
                }
            }
            return false;
        }
        p = p + 1;
    }
    proof {
        assert(n@.subrange(0, st@.len() as int) =~= st@);
    }
    if n[st.len()] != 45u8 {
        return false;
    }
    let rest_start: usize = st.len() + 1;
    let mut i: usize = rest_start;
    let mut dash_pos: Option<usize> = None;
    while i < n.len()
        invariant
            rest_start <= i <= n.len(),
            rest_start == st.len() + 1,
            n.len() >= st.len() + 4,
            n@.subrange(0, st@.len() as int) == st@,
            n@[st@.len() as int] == 45u8,
            match dash_pos {
                None => forall|k: int|
                    (rest_start as int) <= k < i ==> is_lower_or_digit_spec(#[trigger] n@[k]),
                Some(dp) => (rest_start + 1) <= dp
                    && dp < i
                    && dp <= (n.len() - 2)
                    && n@[dp as int] == 45u8
                    && (forall|k: int|
                        (rest_start as int) <= k < i && k != (dp as int)
                            ==> is_lower_or_digit_spec(#[trigger] n@[k])),
            },
        decreases n.len() - i,
    {
        let c = n[i];
        if c == 45u8 {
            if dash_pos.is_some() || i == rest_start || i == n.len() - 1 {
                proof {
                    assert(!is_lower_or_digit_spec(45u8));
                    if valid_replica_pod_bytes_spec(n@, st@) {
                        let d = choose|d: int|
                            (st@.len() + 2) <= d <= (n@.len() - 2)
                                && n@[d] == 45u8
                                && (forall|k: int|
                                    (st@.len() + 1) <= k < n@.len() && k != d
                                        ==> is_lower_or_digit_spec(#[trigger] n@[k]));
                        if let Some(dp) = dash_pos {
                            if d == (dp as int) {
                                assert(is_lower_or_digit_spec(n@[i as int]));
                            } else {
                                assert(is_lower_or_digit_spec(n@[dp as int]));
                            }
                        } else {
                            assert(is_lower_or_digit_spec(n@[i as int]));
                        }
                    }
                }
                return false;
            }
            dash_pos = Some(i);
        } else {
            let ok_c = (97u8 <= c && c <= 122u8) || (48u8 <= c && c <= 57u8);
            if !ok_c {
                proof {
                    assert(!is_lower_or_digit_spec(n@[i as int]));
                    if valid_replica_pod_bytes_spec(n@, st@) {
                        let d = choose|d: int|
                            (st@.len() + 2) <= d <= (n@.len() - 2)
                                && n@[d] == 45u8
                                && (forall|k: int|
                                    (st@.len() + 1) <= k < n@.len() && k != d
                                        ==> is_lower_or_digit_spec(#[trigger] n@[k]));
                        assert(d != (i as int));
                        assert(is_lower_or_digit_spec(n@[i as int]));
                    }
                }
                return false;
            }
        }
        i = i + 1;
    }
    match dash_pos {
        Some(_dp) => {
            proof {
                let d = _dp as int;
                assert((st@.len() + 2) <= d <= (n@.len() - 2));
                assert(n@[d] == 45u8);
                assert forall|k: int|
                    (st@.len() + 1) <= k < n@.len() && k != d
                    implies is_lower_or_digit_spec(#[trigger] n@[k]) by {}
            }
            true
        }
        None => {
            proof {
                if valid_replica_pod_bytes_spec(n@, st@) {
                    let d = choose|d: int|
                        (st@.len() + 2) <= d <= (n@.len() - 2)
                            && n@[d] == 45u8
                            && (forall|k: int|
                                (st@.len() + 1) <= k < n@.len() && k != d
                                    ==> is_lower_or_digit_spec(#[trigger] n@[k]));
                    assert(is_lower_or_digit_spec(n@[d]));
                }
            }
            false
        }
    }
}

/// Validates Kubernetes Deployment/CronJob replica pod names `<stem>-[a-z0-9]+-[a-z0-9]+`.
pub fn is_replica_pod_name(name: &str, stem: &str) -> (ok: bool)
    ensures
        ok
            == valid_replica_pod_bytes_spec(
                vstd::utf8::encode_utf8(name@),
                vstd::utf8::encode_utf8(stem@),
            ),
{
    is_replica_pod_bytes(name.as_bytes(), stem.as_bytes())
}

pub open spec fn is_unicode_whitespace_cp_spec(cp: u32) -> bool {
    (9u32 <= cp && cp <= 13u32)
        || cp == 32u32
        || cp == 133u32
        || cp == 160u32
        || cp == 5760u32
        || (8192u32 <= cp && cp <= 8202u32)
        || cp == 8232u32
        || cp == 8233u32
        || cp == 8239u32
        || cp == 8287u32
        || cp == 12288u32
}

pub open spec fn is_admitted_match_cp_spec(cp: u32) -> bool {
    cp == 32u32
        || (!(cp <= 31u32 || (127u32 <= cp && cp <= 159u32))
            && cp != 8232u32
            && cp != 8233u32
            && !(65529u32 <= cp && cp <= 65531u32))
}

pub open spec fn admitted_match_codepoints_spec(cps: Seq<u32>) -> bool {
    1 <= cps.len()
        && cps.len() <= 255
        && (exists|i: int| 0 <= i < cps.len() && !is_unicode_whitespace_cp_spec(#[trigger] cps[i]))
        && (forall|i: int| 0 <= i < cps.len() ==> is_admitted_match_cp_spec(#[trigger] cps[i]))
}

pub fn is_admitted_match_value_codepoints(cps: &[u32]) -> (ok: bool)
    ensures
        ok == admitted_match_codepoints_spec(cps@),
{
    if cps.len() == 0 || cps.len() > 255 {
        return false;
    }
    let mut i: usize = 0;
    let mut has_non_ws = false;
    while i < cps.len()
        invariant
            0 <= i <= cps.len(),
            1 <= cps.len() <= 255,
            has_non_ws
                == (exists|j: int|
                    0 <= j < i && !is_unicode_whitespace_cp_spec(#[trigger] cps@[j])),
            forall|j: int| 0 <= j < i ==> is_admitted_match_cp_spec(#[trigger] cps@[j]),
        decreases cps.len() - i,
    {
        let cp = cps[i];
        let allowed = cp == 32u32
            || (!(cp <= 31u32 || (127u32 <= cp && cp <= 159u32))
                && cp != 8232u32
                && cp != 8233u32
                && !(65529u32 <= cp && cp <= 65531u32));
        if !allowed {
            return false;
        }
        let ws = (9u32 <= cp && cp <= 13u32)
            || cp == 32u32
            || cp == 133u32
            || cp == 160u32
            || cp == 5760u32
            || (8192u32 <= cp && cp <= 8202u32)
            || cp == 8232u32
            || cp == 8233u32
            || cp == 8239u32
            || cp == 8287u32
            || cp == 12288u32;
        if !ws {
            has_non_ws = true;
        }
        i = i + 1;
    }
    has_non_ws
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogReadPlanFacts {
    pub is_history: bool,
    pub is_live: bool,
    pub has_nonempty_start: bool,
    pub has_nonempty_end: bool,
    pub has_any_start_or_end: bool,
    pub has_preset: bool,
    pub has_pod: bool,
    pub has_nonempty_pod: bool,
    pub pod_matches_service: bool,
    pub previous: bool,
    pub start_whole_seconds: bool,
    pub end_whole_seconds: bool,
    pub positive_window_at_most_31_days: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogReadPlanVerdict {
    Admitted,
    HistorySelectorError,
    HistoryWindowError,
    TimeOrPresetOnLiveCheck,
    PreviousRequiresPod,
    InvalidServicePod,
}

pub fn decide_log_read_plan(f: &LogReadPlanFacts) -> (v: LogReadPlanVerdict)
    ensures
        (v == LogReadPlanVerdict::Admitted)
            == if f.is_history {
                f.has_nonempty_start
                    && f.has_nonempty_end
                    && !f.has_pod
                    && !f.previous
                    && f.start_whole_seconds
                    && f.end_whole_seconds
                    && f.positive_window_at_most_31_days
            } else {
                !f.has_any_start_or_end
                    && !f.has_preset
                    && (!f.previous || f.has_nonempty_pod)
                    && (!f.has_pod || (f.is_live && f.pod_matches_service))
            },
{
    if f.is_history {
        if !f.has_nonempty_start || !f.has_nonempty_end || f.has_pod || f.previous {
            LogReadPlanVerdict::HistorySelectorError
        } else if !f.start_whole_seconds
            || !f.end_whole_seconds
            || !f.positive_window_at_most_31_days
        {
            LogReadPlanVerdict::HistoryWindowError
        } else {
            LogReadPlanVerdict::Admitted
        }
    } else if f.has_any_start_or_end || f.has_preset {
        LogReadPlanVerdict::TimeOrPresetOnLiveCheck
    } else if f.previous && !f.has_nonempty_pod {
        LogReadPlanVerdict::PreviousRequiresPod
    } else if f.has_pod && (!f.is_live || !f.pod_matches_service) {
        LogReadPlanVerdict::InvalidServicePod
    } else {
        LogReadPlanVerdict::Admitted
    }
}

pub fn admit_non_viewer_account(subject_matches: bool, owner_type_matches: bool) -> (ok: bool)
    ensures
        ok == (subject_matches && owner_type_matches),
{
    subject_matches && owner_type_matches
}

pub fn admit_app_recheck_unchanged(same_app: bool) -> (ok: bool)
    ensures
        ok == same_app,
{
    same_app
}

} // verus!
