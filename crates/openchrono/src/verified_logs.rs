//! Formal verification of log field allowlists, length caps, group caps, and record conservation.
#![allow(unexpected_cfgs)]
use vstd::prelude::*;

verus! {

pub const MAX_EVENT_LEN: usize = 64;
pub const MAX_METHOD_LEN: usize = 7;
pub const MAX_ROUTE_LEN: usize = 96;
pub const MAX_ROUTE_SEGMENT_LEN: usize = 32;
pub const MAX_LOG_GROUPS: usize = 32;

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

pub open spec fn safe_event_byte_spec(b: u8) -> bool {
    is_ascii_alpha(b) || is_ascii_digit(b) || b == 95u8 || b == 46u8 || b == 58u8 || b == 45u8
}

pub open spec fn jwt_prefix_spec(s: Seq<u8>) -> bool {
    s.len() >= 4 && s[0] == 101u8 && s[1] == 121u8 && s[2] == 74u8
}

pub open spec fn all_hex_or_dash_spec(s: Seq<u8>) -> bool {
    forall|i: int| 0 <= i < s.len() ==> (is_ascii_hex(#[trigger] s[i]) || s[i] == 45u8)
}

pub open spec fn safe_event_bytes_spec(s: Seq<u8>) -> bool {
    1 <= s.len()
        && s.len() <= (MAX_EVENT_LEN as int)
        && (is_ascii_alpha(s[0]) || is_ascii_digit(s[0]) || s[0] == 95u8)
        && !jwt_prefix_spec(s)
        && !(s.len() >= 32 && all_hex_or_dash_spec(s))
        && (forall|i: int| 0 <= i < s.len() ==> safe_event_byte_spec(#[trigger] s[i]))
}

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
    let b0_ok = (65u8 <= b0 && b0 <= 90u8)
        || (97u8 <= b0 && b0 <= 122u8)
        || (48u8 <= b0 && b0 <= 57u8)
        || b0 == 95u8;
    if !b0_ok {
        return false;
    }
    if bytes.len() >= 4 && bytes[0] == 101u8 && bytes[1] == 121u8 && bytes[2] == 74u8 {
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
                == (exists|j: int| 0 <= j < i && !(is_ascii_hex(#[trigger] bytes@[j]) || bytes@[j] == 45u8)),
        decreases bytes.len() - i,
    {
        let b = bytes[i];
        let alpha = (65u8 <= b && b <= 90u8) || (97u8 <= b && b <= 122u8);
        let digit = 48u8 <= b && b <= 57u8;
        let allowed = alpha || digit || b == 95u8 || b == 46u8 || b == 58u8 || b == 45u8;
        if !allowed {
            return false;
        }
        let hex_or_dash = digit
            || (65u8 <= b && b <= 70u8)
            || (97u8 <= b && b <= 102u8)
            || b == 45u8;
        if !hex_or_dash {
            has_non_hex_or_dash = true;
        }
        i = i + 1;
    }
    if bytes.len() >= 32 && !has_non_hex_or_dash {
        proof {
            assert forall|j: int| 0 <= j < bytes@.len() implies (is_ascii_hex(#[trigger] bytes@[j]) || bytes@[j] == 45u8) by {
            }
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
        assert forall|j: int| 0 <= j < bytes@.len() implies bytes@[j] != 47u8 && bytes@[j] != 63u8 && bytes@[j] != 64u8 && bytes@[j] != 32u8 by {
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
}

fn check_route_segment(bytes: &[u8], start: usize, end: usize) -> (ok: bool)
    requires
        start <= end,
        end <= bytes.len(),
        forall|k: int| (start as int) <= k < (end as int) ==> bytes@[k] != 47u8,
    ensures
        ok ==> 1 <= end - start <= MAX_ROUTE_SEGMENT_LEN
            && (forall|k: int| (start as int) <= k < (end as int) ==> safe_route_char_spec(#[trigger] bytes@[k])),
{
    let len = end - start;
    if len == 0 || len > MAX_ROUTE_SEGMENT_LEN {
        return false;
    }
    // Reject `.` and `..` segments
    if len == 1 && bytes[start] == 46u8 {
        return false;
    }
    if len == 2 && bytes[start] == 46u8 && bytes[start + 1] == 46u8 {
        return false;
    }
    // Case A: `{param}` placeholder
    if bytes[start] == 123u8 {
        if len < 3 || bytes[end - 1] != 125u8 {
            return false;
        }
        let first = bytes[start + 1];
        if !((65u8 <= first && first <= 90u8) || (97u8 <= first && first <= 122u8) || first == 95u8) {
            return false;
        }
        let mut p: usize = start + 1;
        while p < end - 1
            invariant
                start + 1 <= p <= end - 1,
                end <= bytes.len(),
                bytes@[start as int] == 123u8,
                bytes@[(end - 1) as int] == 125u8,
                forall|k: int| (start + 1) <= k < p ==> safe_route_char_spec(#[trigger] bytes@[k]),
            decreases (end - 1) - p,
        {
            let b = bytes[p];
            let ok_ch = (65u8 <= b && b <= 90u8)
                || (97u8 <= b && b <= 122u8)
                || (48u8 <= b && b <= 57u8)
                || b == 95u8;
            if !ok_ch {
                return false;
            }
            p = p + 1;
        }
        proof {
            assert forall|k: int| (start as int) <= k < (end as int) implies safe_route_char_spec(#[trigger] bytes@[k]) by {
                if k == (start as int) {
                    assert(safe_route_char_spec(123u8));
                } else if k == (end - 1) as int {
                    assert(safe_route_char_spec(125u8));
                }
            }
        }
        return true;
    }
    // Case B: `:param` placeholder
    if bytes[start] == 58u8 {
        if len < 2 {
            return false;
        }
        let first = bytes[start + 1];
        if !((65u8 <= first && first <= 90u8) || (97u8 <= first && first <= 122u8) || first == 95u8) {
            return false;
        }
        let mut p: usize = start + 1;
        while p < end
            invariant
                start + 1 <= p <= end,
                end <= bytes.len(),
                bytes@[start as int] == 58u8,
                forall|k: int| (start + 1) <= k < p ==> safe_route_char_spec(#[trigger] bytes@[k]),
            decreases end - p,
        {
            let b = bytes[p];
            let ok_ch = (65u8 <= b && b <= 90u8)
                || (97u8 <= b && b <= 122u8)
                || (48u8 <= b && b <= 57u8)
                || b == 95u8;
            if !ok_ch {
                return false;
            }
            p = p + 1;
        }
        proof {
            assert forall|k: int| (start as int) <= k < (end as int) implies safe_route_char_spec(#[trigger] bytes@[k]) by {
                if k == (start as int) {
                    assert(safe_route_char_spec(58u8));
                }
            }
        }
        return true;
    }
    // Case C: literal route segment `[A-Za-z0-9._-]+`, must contain >= 1 ASCII letter
    // (rejecting pure numeric IDs like `/12345`), and if len >= 16 must contain >= 1
    // non-hex character `[G-Zg-z_.]` (rejecting UUIDs and hex tokens).
    let mut p: usize = start;
    let mut has_alpha = false;
    let mut has_non_hex_or_dash = false;
    while p < end
        invariant
            start <= p <= end,
            end <= bytes.len(),
            forall|k: int| (start as int) <= k < p ==> safe_route_char_spec(#[trigger] bytes@[k]),
        decreases end - p,
    {
        let b = bytes[p];
        let alpha = (65u8 <= b && b <= 90u8) || (97u8 <= b && b <= 122u8);
        let digit = 48u8 <= b && b <= 57u8;
        let allowed = alpha || digit || b == 95u8 || b == 45u8 || b == 46u8;
        if !allowed {
            return false;
        }
        if alpha {
            has_alpha = true;
        }
        let hex_or_dash = digit
            || (65u8 <= b && b <= 70u8)
            || (97u8 <= b && b <= 102u8)
            || b == 45u8;
        if !hex_or_dash {
            has_non_hex_or_dash = true;
        }
        p = p + 1;
    }
    if !has_alpha {
        return false;
    }
    if len >= 16 && !has_non_hex_or_dash {
        return false;
    }
    if len >= 4 && bytes[start] == 101u8 && bytes[start + 1] == 121u8 && bytes[start + 2] == 74u8 {
        return false;
    }
    true
}

/// Accept only bounded route templates starting with `/` (never raw URLs, query strings,
/// fragments, emails, raw numeric IDs, UUIDs or opaque tokens).
pub fn is_safe_route_template_bytes(bytes: &[u8]) -> (ok: bool)
    ensures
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
            bytes.len() <= MAX_ROUTE_LEN,
            bytes@[0] == 47u8,
            bytes@[seg_start - 1] == 47u8,
            forall|k: int| (seg_start as int) <= k < (pos as int) ==> bytes@[k] != 47u8,
            forall|k: int| 0 <= k < (seg_start as int) ==> safe_route_char_spec(#[trigger] bytes@[k]),
        decreases bytes.len() - pos,
    {
        if bytes[pos] == 47u8 {
            if !check_route_segment(bytes, seg_start, pos) {
                return false;
            }
            proof {
                assert(safe_route_char_spec(47u8));
            }
            seg_start = pos + 1;
        }
        pos = pos + 1;
    }
    if !check_route_segment(bytes, seg_start, bytes.len()) {
        return false;
    }
    proof {
        assert forall|i: int| 0 <= i < bytes@.len() implies safe_route_char_spec(#[trigger] bytes@[i]) && bytes@[i] != 63u8 && bytes@[i] != 35u8 && bytes@[i] != 64u8 && bytes@[i] != 32u8 by {
            if i < (seg_start as int) {
                assert(safe_route_char_spec(bytes@[i]));
            } else {
                assert(safe_route_char_spec(bytes@[i]));
            }
        }
    }
    true
}

pub fn is_safe_route_template(route: &str) -> (ok: bool)
    ensures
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

} // verus!
